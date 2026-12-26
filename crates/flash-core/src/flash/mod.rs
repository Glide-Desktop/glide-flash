mod raw;

use std::io::{Read, Write};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use self::raw::execute_linux_raw;
use crate::drives::validate_job_target;
use crate::inspect::inspect_image;
use crate::types::{
    DetectedImageKind, DriveInfo, FlashEvent, FlashJob, FlashMode, FlashPhase, ImageInfo, format_bytes,
};

/// Sector alignment size (4 KiB) used for Windows raw `PhysicalDrive` I/O.
pub(crate) const SECTOR_ALIGN_BYTES: usize = 4096;

/// Execute a flash job, emitting bilingual [`FlashEvent`] updates via `on_event`.
///
/// On Linux, when targeting a `/dev/*` block device without sufficient write privileges,
/// this automatically escalates via `pkexec <current_exe> --flash-worker <job_json>`
/// and streams JSON events back into `on_event`.
pub fn execute_flash(
    job: &FlashJob,
    cancel: &AtomicBool,
    mut on_event: impl FnMut(FlashEvent),
) -> Result<FlashEvent, String> {
    if cancel.load(Ordering::Relaxed) {
        let ev = FlashEvent::failed(
            "Flash operation cancelled before starting",
            "Операцію запису скасовано до початку",
        );
        on_event(ev.clone());
        return Err(ev.message_en);
    }

    let image = inspect_image(&job.image_path).inspect_err(|err| {
        on_event(FlashEvent::failed(
            err.clone(),
            format!("Помилка читання образу: {err}"),
        ));
    })?;

    let drive_opt = validate_job_target(job, image.size_bytes).inspect_err(|err| {
        on_event(FlashEvent::failed(
            err.clone(),
            format!("Помилка перевірки безпеки носія: {err}"),
        ));
    })?;

    let effective_mode = image.effective_mode(job.mode);

    #[cfg(target_os = "linux")]
    if crate::flash_linux::needs_pkexec(&job.target_drive, effective_mode) {
        return crate::flash_linux::execute_via_pkexec(job, cancel, on_event);
    }

    execute_flash_direct(job, &image, drive_opt.as_ref(), effective_mode, cancel, on_event)
}

/// Entry point for the elevated worker helper (`--flash-worker <job_json>`).
///
/// Parses `job_json`, executes the flash job directly in-process, emits each [`FlashEvent`]
/// as a single JSON line on stdout, and returns `0` on success or `1` on error.
#[must_use]
pub fn run_worker_cli(job_json: &str) -> i32 {
    let cancel = Arc::new(AtomicBool::new(false));
    std::thread::spawn({
        let cancel = Arc::clone(&cancel);
        move || cancel_on_eof(std::io::stdin().lock(), &cancel)
    });
    run_worker(job_json, &cancel)
}

pub(crate) fn run_worker(job_json: &str, cancel: &AtomicBool) -> i32 {
    let job: FlashJob = match serde_json::from_str(job_json) {
        Ok(parsed) => parsed,
        Err(err) => {
            emit_json_stdout(&FlashEvent::failed(
                format!("Invalid worker job JSON: {err}"),
                format!("Некоректні параметри завдання запису: {err}"),
            ));
            return 1;
        }
    };

    let image = match inspect_image(&job.image_path) {
        Ok(info) => info,
        Err(err) => {
            emit_json_stdout(&FlashEvent::failed(
                err.clone(),
                format!("Помилка читання образу: {err}"),
            ));
            return 1;
        }
    };

    let drive_opt = match validate_job_target(&job, image.size_bytes) {
        Ok(d) => d,
        Err(err) => {
            emit_json_stdout(&FlashEvent::failed(
                err.clone(),
                format!("Помилка перевірки безпеки носія: {err}"),
            ));
            return 1;
        }
    };

    let effective_mode = image.effective_mode(job.mode);
    let mut emitted_failed = false;

    let res = execute_flash_direct(
        &job,
        &image,
        drive_opt.as_ref(),
        effective_mode,
        cancel,
        |ev| {
            if ev.phase == FlashPhase::Failed {
                emitted_failed = true;
            }
            emit_json_stdout(&ev);
        },
    );

    match res {
        Ok(_) => 0,
        Err(err) => {
            if !emitted_failed {
                emit_json_stdout(&FlashEvent::failed(
                    err.clone(),
                    format!("Помилка запису: {err}"),
                ));
            }
            1
        }
    }
}

/// The app cannot signal a root worker, so it holds the worker's stdin open and closes it to cancel.
/// The pipe also closes when the app dies, which must stop the write too.
fn cancel_on_eof(mut input: impl Read, cancel: &AtomicBool) {
    let _ = std::io::copy(&mut input, &mut std::io::sink());
    cancel.store(true, Ordering::Relaxed);
}

fn emit_json_stdout(event: &FlashEvent) {
    if let Ok(line) = serde_json::to_string(event) {
        let mut out = std::io::stdout().lock();
        let _ = writeln!(out, "{line}");
        let _ = out.flush();
    }
}

fn execute_flash_direct(
    job: &FlashJob,
    image: &ImageInfo,
    drive: Option<&DriveInfo>,
    effective_mode: FlashMode,
    cancel: &AtomicBool,
    mut on_event: impl FnMut(FlashEvent),
) -> Result<FlashEvent, String> {
    let result = match effective_mode {
        FlashMode::LinuxRaw | FlashMode::Auto => {
            execute_linux_raw(job, image, drive, cancel, &mut on_event)
        }
        FlashMode::WindowsUefi => execute_windows_uefi(job, image, drive, cancel, &mut on_event),
    };

    if let Err(ref err) = result {
        on_event(FlashEvent::failed(
            err.clone(),
            format!("Помилка запису: {err}"),
        ));
    }
    result
}

fn execute_windows_uefi(
    job: &FlashJob,
    image: &ImageInfo,
    drive: Option<&DriveInfo>,
    cancel: &AtomicBool,
    on_event: &mut impl FnMut(FlashEvent),
) -> Result<FlashEvent, String> {
    let Some(drive_info) = drive else {
        return Err(
            "Windows UEFI flashing requires a physical USB block device, not a regular file"
                .to_string(),
        );
    };

    let has_large_wim = matches!(
        image.kind,
        DetectedImageKind::WindowsInstaller {
            has_large_wim: true
        }
    ) || archive_has_large_file(&job.image_path);

    #[cfg(target_os = "linux")]
    {
        crate::flash_linux::flash_windows_uefi_linux(
            job,
            image,
            drive_info,
            has_large_wim,
            cancel,
            on_event,
        )
    }
    #[cfg(target_os = "windows")]
    {
        crate::flash_windows::flash_windows_uefi_windows(
            job,
            image,
            drive_info,
            has_large_wim,
            cancel,
            on_event,
        )
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    {
        let _ = (job, image, drive_info, has_large_wim, cancel, on_event);
        Err("Windows UEFI USB flashing is only supported on Linux and Windows".to_string())
    }
}

/// Round `len` up to the next multiple of `align` (a power of two).
#[must_use]
pub(crate) fn align_up(len: usize, align: usize) -> usize {
    if align == 0 || len == 0 {
        return len;
    }
    let rem = len % align;
    if rem == 0 { len } else { len + (align - rem) }
}

fn archive_has_large_file(path: &Path) -> bool {
    crate::inspect::list_archive_entries(path)
        .is_some_and(|entries| entries.iter().any(|e| e.size > crate::inspect::FAT32_MAX_FILE_SIZE))
}

pub(crate) fn check_cancelled(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Relaxed) {
        Err("Flash operation cancelled by user".to_string())
    } else {
        Ok(())
    }
}

pub(crate) fn compute_speed(bytes: u64, elapsed: Duration) -> u64 {
    let secs = elapsed.as_secs_f64();
    if secs <= 0.001 {
        0
    } else {
        (bytes as f64 / secs) as u64
    }
}

pub(crate) fn compute_fraction(done: u64, total: u64) -> f32 {
    if total == 0 {
        1.0
    } else {
        ((done as f64 / total as f64).clamp(0.0, 1.0)) as f32
    }
}

#[cfg(any(target_os = "linux", target_os = "windows"))]
pub(crate) fn check_split_layout_fits(image_bytes: u64, disk_bytes: u64) -> Result<(), String> {
    const BOOT_PARTITION_BYTES: u64 = 1024 * 1024 * 1024;
    const FILESYSTEM_RESERVE_BYTES: u64 = 256 * 1024 * 1024;
    let required = image_bytes.saturating_add(BOOT_PARTITION_BYTES + FILESYSTEM_RESERVE_BYTES);
    if disk_bytes < required {
        return Err(format!(
            "Drive must be at least {} for this Windows image, it has {}",
            format_bytes(required),
            format_bytes(disk_bytes)
        ));
    }
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "windows"))]
pub(crate) fn sanitize_volume_label(raw: Option<&str>, max_len: usize, uppercase: bool) -> String {
    let source = raw.unwrap_or("WINDOWS_USB").trim();
    let cleaned: String = source
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .take(max_len)
        .collect();
    let base = if cleaned.is_empty() {
        "WINDOWS_USB".to_string()
    } else {
        cleaned
    };
    if uppercase {
        base.to_ascii_uppercase()
    } else {
        base
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_retail_8_gb_drive_fits_a_large_windows_image() {
        let retail_8_gb = 7_800_000_000;
        assert!(check_split_layout_fits(5_500_000_000, retail_8_gb).is_ok());
        assert!(check_split_layout_fits(7_000_000_000, retail_8_gb).is_err());
    }

    #[test]
    fn a_closed_stdin_cancels_the_worker() {
        let cancel = AtomicBool::new(false);
        cancel_on_eof(std::io::empty(), &cancel);
        assert!(cancel.load(Ordering::Relaxed));
    }
}
