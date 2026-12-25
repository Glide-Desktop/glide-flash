use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use super::command_available;
use crate::inspect::list_archive_entries;
use crate::types::{FlashEvent, FlashPhase};

#[derive(Clone, Copy)]
pub(super) enum Extractor {
    SevenZip,
    BsdTar,
}

pub(super) fn find_extractor() -> Result<Extractor, String> {
    if command_available("7z") {
        Ok(Extractor::SevenZip)
    } else if command_available("bsdtar") {
        Ok(Extractor::BsdTar)
    } else {
        Err("Neither '7z' nor 'bsdtar' was found in PATH; install p7zip or libarchive".to_string())
    }
}

fn is_windows_boot_path(entry_path: &str) -> bool {
    let norm = entry_path
        .replace('\\', "/")
        .trim_start_matches("./")
        .trim_start_matches('/')
        .to_ascii_lowercase();
    norm == "efi"
        || norm.starts_with("efi/")
        || norm == "boot"
        || norm.starts_with("boot/")
        || norm == "bootmgr"
        || norm == "bootmgr.efi"
        || norm == "sources/boot.wim"
}

pub(super) fn extract_windows_boot_files(
    extractor: Extractor,
    iso: &Path,
    dest: &Path,
    cancel: &AtomicBool,
) -> Result<(), String> {
    let exact_paths: Vec<String> = list_archive_entries(iso)
        .unwrap_or_default()
        .into_iter()
        .map(|e| e.path)
        .filter(|p| is_windows_boot_path(p))
        .collect();

    let mut cmd = match extractor {
        Extractor::SevenZip => {
            let mut c = Command::new("7z");
            c.arg("x").arg("-y").arg(format!("-o{}", dest.display())).arg(iso);
            if exact_paths.is_empty() {
                c.args(["efi", "boot", "bootmgr", "bootmgr.efi", "sources/boot.wim"]);
            } else {
                for p in &exact_paths {
                    c.arg(p);
                }
            }
            c
        }
        Extractor::BsdTar => {
            let mut c = Command::new("bsdtar");
            c.arg("-xf").arg(iso).arg("-C").arg(dest);
            if exact_paths.is_empty() {
                c.args(["efi", "boot", "bootmgr", "bootmgr.efi", "sources/boot.wim"]);
            } else {
                for p in &exact_paths {
                    c.arg(p);
                }
            }
            c
        }
    };

    run_cancellable_command(&mut cmd, cancel, "extracting UEFI boot files")
}

#[allow(clippy::too_many_arguments)]
pub(super) fn extract_full_iso(
    extractor: Extractor,
    iso: &Path,
    dest: &Path,
    total_bytes: u64,
    start_frac: f32,
    end_frac: f32,
    cancel: &AtomicBool,
    on_event: &mut impl FnMut(FlashEvent),
) -> Result<(), String> {
    let mut cmd = match extractor {
        Extractor::SevenZip => {
            let mut c = Command::new("7z");
            c.args(["x", "-y", "-bsp1"])
                .arg(format!("-o{}", dest.display()))
                .arg(iso);
            c
        }
        Extractor::BsdTar => {
            let mut c = Command::new("bsdtar");
            c.arg("-xf").arg(iso).arg("-C").arg(dest);
            c
        }
    };

    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Failed starting archive extraction: {e}"))?;

    // Drain stderr concurrently on a helper thread so large warning output cannot fill
    // the OS pipe buffer and deadlock the extractor while stdout is being streamed.
    let stderr_handle = child.stderr.take().map(|mut err_pipe| {
        thread::spawn(move || {
            let mut text = String::new();
            let _ = err_pipe.read_to_string(&mut text);
            text
        })
    });

    let mut last_percent: Option<u32> = None;
    let span = (end_frac - start_frac).max(0.0);

    if matches!(extractor, Extractor::SevenZip)
        && let Some(mut reader) = child.stdout.take()
    {
        let mut buf = [0u8; 256];
        let mut accum = String::new();
        loop {
            if cancel.load(Ordering::Relaxed) {
                let _ = child.kill();
                let _ = child.wait();
                if let Some(h) = stderr_handle {
                    let _ = h.join();
                }
                return Err("Flash operation cancelled by user".to_string());
            }
            let Ok(n) = reader.read(&mut buf) else {
                break;
            };
            if n == 0 {
                break;
            }
            accum.push_str(&String::from_utf8_lossy(&buf[..n]));
            if let Some(pct) = parse_latest_percent(&accum) {
                if last_percent != Some(pct) {
                    last_percent = Some(pct);
                    let frac = start_frac + span * (pct as f32 / 100.0);
                    let approx_bytes = ((total_bytes as f64) * (pct as f64 / 100.0)) as u64;
                    on_event(FlashEvent::status(
                        FlashPhase::Writing,
                        Some(frac.clamp(0.0, 1.0)),
                        approx_bytes,
                        total_bytes,
                        0,
                        format!("Extracting Windows installer files ({pct}%)..."),
                        format!("Розпакування файлів Windows ({pct}%)..."),
                    ));
                }
                accum.clear();
            } else if accum.len() > 512 {
                accum.clear();
            }
        }
    } else {
        loop {
            if cancel.load(Ordering::Relaxed) {
                let _ = child.kill();
                let _ = child.wait();
                if let Some(h) = stderr_handle {
                    let _ = h.join();
                }
                return Err("Flash operation cancelled by user".to_string());
            }
            if child
                .try_wait()
                .map_err(|e| format!("Failed polling extraction process: {e}"))?
                .is_some()
            {
                break;
            }
            thread::sleep(Duration::from_millis(200));
        }
    }

    let status = child
        .wait()
        .map_err(|e| format!("Failed waiting for archive extraction: {e}"))?;
    let stderr = stderr_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();
    if !status.success() {
        return Err(format!("ISO extraction failed: {}", stderr.trim()));
    }
    Ok(())
}

fn run_cancellable_command(
    cmd: &mut Command,
    cancel: &AtomicBool,
    label: &str,
) -> Result<(), String> {
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped());
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Failed starting process while {label}: {e}"))?;

    let stderr_handle = child.stderr.take().map(|mut err_pipe| {
        thread::spawn(move || {
            let mut text = String::new();
            let _ = err_pipe.read_to_string(&mut text);
            text
        })
    });

    loop {
        if cancel.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            if let Some(h) = stderr_handle {
                let _ = h.join();
            }
            return Err("Flash operation cancelled by user".to_string());
        }
        if child
            .try_wait()
            .map_err(|e| format!("Failed polling process while {label}: {e}"))?
            .is_some()
        {
            break;
        }
        thread::sleep(Duration::from_millis(150));
    }

    let status = child
        .wait()
        .map_err(|e| format!("Failed waiting for process while {label}: {e}"))?;
    let stderr = stderr_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();
    if !status.success() {
        return Err(format!("Error while {label}: {}", stderr.trim()));
    }
    Ok(())
}

fn parse_latest_percent(text: &str) -> Option<u32> {
    let mut latest = None;
    for token in text.split(|c: char| !c.is_ascii_digit() && c != '%') {
        if let Some(num) = token.strip_suffix('%')
            && let Ok(val) = num.parse::<u32>()
            && val <= 100
        {
            latest = Some(val);
        }
    }
    latest
}
