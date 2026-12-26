use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::Duration;

use super::command_available;
use crate::inspect::list_archive_entries;
use crate::types::{FlashEvent, FlashPhase};

const CHECKSUM_ARG: &str = "-scrcCRC32";

#[derive(Clone, Copy, PartialEq, Eq)]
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
    checksum: bool,
    cancel: &AtomicBool,
) -> Result<Option<String>, String> {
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
            if checksum {
                c.arg(CHECKSUM_ARG);
            }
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

    let output = run_cancellable_command(&mut cmd, cancel, "extracting UEFI boot files", |_| {})?;
    Ok(parse_data_checksum(&output))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn extract_full_iso(
    extractor: Extractor,
    iso: &Path,
    dest: &Path,
    total_bytes: u64,
    start_frac: f32,
    end_frac: f32,
    checksum: bool,
    cancel: &AtomicBool,
    on_event: &mut impl FnMut(FlashEvent),
) -> Result<Option<String>, String> {
    let mut cmd = match extractor {
        Extractor::SevenZip => {
            let mut c = Command::new("7z");
            c.args(["x", "-y", "-bsp1"])
                .arg(format!("-o{}", dest.display()))
                .arg(iso);
            if checksum {
                c.arg(CHECKSUM_ARG);
            }
            c
        }
        Extractor::BsdTar => {
            let mut c = Command::new("bsdtar");
            c.arg("-xf").arg(iso).arg("-C").arg(dest);
            c
        }
    };

    let span = (end_frac - start_frac).max(0.0);
    let output = run_cancellable_command(&mut cmd, cancel, "extracting Windows installer files", |pct| {
        let frac = start_frac + span * (pct as f32 / 100.0);
        let approx_bytes = ((total_bytes as f64) * (f64::from(pct) / 100.0)) as u64;
        on_event(FlashEvent::status(
            FlashPhase::Writing,
            Some(frac.clamp(0.0, 1.0)),
            approx_bytes,
            total_bytes,
            0,
            format!("Extracting Windows installer files ({pct}%)..."),
            format!("Розпакування файлів Windows ({pct}%)..."),
        ));
    })?;
    Ok(parse_data_checksum(&output))
}

pub(super) fn checksum_written_files(
    dir: &Path,
    cancel: &AtomicBool,
    on_percent: impl FnMut(u32),
) -> Result<Option<String>, String> {
    let mut cmd = Command::new("7z");
    cmd.args(["h", "-bsp1", CHECKSUM_ARG, "."]).current_dir(dir);
    let output = run_cancellable_command(&mut cmd, cancel, "reading back the written files", on_percent)?;
    Ok(parse_data_checksum(&output))
}

fn run_cancellable_command(
    cmd: &mut Command,
    cancel: &AtomicBool,
    label: &str,
    mut on_percent: impl FnMut(u32),
) -> Result<String, String> {
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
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

    let (sender, chunks) = mpsc::channel();
    if let Some(mut out_pipe) = child.stdout.take() {
        thread::spawn(move || {
            let mut buf = [0u8; 4096];
            while let Ok(n @ 1..) = out_pipe.read(&mut buf) {
                if sender.send(String::from_utf8_lossy(&buf[..n]).into_owned()).is_err() {
                    break;
                }
            }
        });
    }

    let mut output = String::new();
    let mut unparsed = String::new();
    let mut last_percent = None;
    loop {
        if cancel.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            if let Some(h) = stderr_handle {
                let _ = h.join();
            }
            return Err("Flash operation cancelled by user".to_string());
        }
        match chunks.recv_timeout(Duration::from_millis(150)) {
            Ok(chunk) => {
                output.push_str(&chunk);
                unparsed.push_str(&chunk);
            }
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => break,
        }
        if let Some(percent) = parse_latest_percent(&unparsed) {
            if last_percent != Some(percent) {
                last_percent = Some(percent);
                on_percent(percent);
            }
            unparsed.clear();
        } else if unparsed.len() > 512 {
            unparsed.clear();
        }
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
    Ok(output)
}

fn parse_data_checksum(output: &str) -> Option<String> {
    let (_, tail) = output.rsplit_once(" for data:")?;
    tail.split_whitespace().next().map(str::to_string)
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

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[test]
    fn the_checksum_of_an_extraction_tells_a_damaged_copy() {
        if !command_available("7z") || !command_available("bsdtar") {
            return;
        }
        let dir = tempfile::tempdir().expect("tempdir");
        let source = dir.path().join("source");
        fs::create_dir_all(source.join("sources")).expect("source directory");
        fs::write(source.join("bootmgr.efi"), b"boot").expect("boot file");
        fs::write(source.join("sources/boot.wim"), vec![7u8; 300_000]).expect("installer file");
        let iso = dir.path().join("windows.iso");
        let made = Command::new("bsdtar")
            .args(["--format=iso9660", "-cf"])
            .arg(&iso)
            .arg("-C")
            .arg(&source)
            .arg(".")
            .status()
            .expect("bsdtar runs");
        assert!(made.success());

        let cancel = AtomicBool::new(false);
        let copy = dir.path().join("copy");
        let mut percents = 0;
        let written = extract_full_iso(
            Extractor::SevenZip, &iso, &copy, 300_004, 0.0, 1.0, true, &cancel, &mut |_| percents += 1,
        )
        .expect("extraction");
        assert!(written.is_some());
        assert!(percents > 0);
        assert_eq!(checksum_written_files(&copy, &cancel, |_| {}).expect("read back"), written);

        let mut damaged = vec![7u8; 300_000];
        damaged[150_000] = 8;
        fs::write(copy.join("sources/boot.wim"), damaged).expect("damage the copy");
        assert_ne!(checksum_written_files(&copy, &cancel, |_| {}).expect("read back"), written);

        cancel.store(true, Ordering::Relaxed);
        assert!(checksum_written_files(&copy, &cancel, |_| {}).is_err());
    }
}
