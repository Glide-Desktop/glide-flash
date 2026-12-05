use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

use crate::drives::validate_target_safety;
use crate::inspect::inspect_image;
use crate::types::{
    DetectedImageKind, DriveInfo, FlashEvent, FlashJob, FlashMode, FlashPhase, ImageInfo,
    format_bytes,
};

/// Streaming read/write chunk size (4 MiB).
const STREAM_CHUNK_SIZE: usize = 4 * 1024 * 1024;

/// Sector alignment size (4 KiB) used for Windows raw `PhysicalDrive` I/O.
pub(crate) const SECTOR_ALIGN_BYTES: usize = 4096;

/// Minimum interval between progress notifications during streaming.
const PROGRESS_INTERVAL: Duration = Duration::from_millis(120);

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

    let drive_opt = validate_target_safety(&job.target_drive, image.size_bytes).inspect_err(|err| {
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

    let drive_opt = match validate_target_safety(&job.target_drive, image.size_bytes) {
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
    let cancel = AtomicBool::new(false);
    let mut emitted_failed = false;

    let res = execute_flash_direct(
        &job,
        &image,
        drive_opt.as_ref(),
        effective_mode,
        &cancel,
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

fn execute_linux_raw(
    job: &FlashJob,
    image: &ImageInfo,
    drive: Option<&DriveInfo>,
    cancel: &AtomicBool,
    on_event: &mut impl FnMut(FlashEvent),
) -> Result<FlashEvent, String> {
    check_cancelled(cancel)?;
    let total = image.size_bytes;

    on_event(FlashEvent::status(
        FlashPhase::Preparing,
        None,
        0,
        total,
        0,
        format!("Preparing to write {}...", image.file_name),
        format!("Підготовка до запису {}...", image.file_name),
    ));

    if let Some(d) = drive {
        on_event(FlashEvent::status(
            FlashPhase::Unmounting,
            None,
            0,
            total,
            0,
            format!("Unmounting partitions on {}...", d.display_name()),
            format!("Відмонтування розділів на {}...", d.display_name()),
        ));
        unmount_target_drive(d)?;
    }

    check_cancelled(cancel)?;
    let started = Instant::now();
    let (written, source_sha) = stream_image_to_target(
        &job.image_path,
        &job.target_drive,
        drive.is_some(),
        total,
        cancel,
        on_event,
    )?;

    if let Some(d) = drive {
        post_raw_sync_device(&d.path);
    }

    if job.verify {
        verify_raw_target(
            &job.target_drive,
            drive.is_some(),
            written,
            &source_sha,
            cancel,
            on_event,
        )?;
    }

    let mut completed = FlashEvent::status(
        FlashPhase::Completed,
        Some(1.0),
        written,
        total,
        compute_speed(written, started.elapsed()),
        if job.verify {
            "Flash and SHA-256 verification completed successfully"
        } else {
            "Flash completed successfully"
        },
        if job.verify {
            "Запис та перевірку SHA-256 успішно завершено"
        } else {
            "Запис успішно завершено"
        },
    );
    completed.sha256 = Some(source_sha);
    on_event(completed.clone());
    Ok(completed)
}

fn stream_image_to_target(
    image_path: &Path,
    target_path: &Path,
    is_block_device: bool,
    total: u64,
    cancel: &AtomicBool,
    on_event: &mut impl FnMut(FlashEvent),
) -> Result<(u64, String), String> {
    let mut source = File::open(image_path)
        .map_err(|e| format!("Failed to open image '{}': {e}", image_path.display()))?;
    let mut target = open_raw_target(target_path, is_block_device)?;

    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; STREAM_CHUNK_SIZE];
    let mut written = 0u64;
    let started = Instant::now();
    let mut last_emit = Instant::now()
        .checked_sub(PROGRESS_INTERVAL)
        .unwrap_or_else(Instant::now);

    loop {
        check_cancelled(cancel)?;
        let n = source
            .read(&mut buf)
            .map_err(|e| format!("Failed reading image: {e}"))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);

        let write_len = if is_block_device && cfg!(target_os = "windows") && n % SECTOR_ALIGN_BYTES != 0 {
            let padded = align_up(n, SECTOR_ALIGN_BYTES);
            buf[n..padded].fill(0);
            padded
        } else {
            n
        };
        target
            .write_all(&buf[..write_len])
            .map_err(|e| format!("Failed writing to '{}': {e}", target_path.display()))?;
        written = written.saturating_add(n as u64);

        if written == total || last_emit.elapsed() >= PROGRESS_INTERVAL {
            let speed = compute_speed(written, started.elapsed());
            let fraction = compute_fraction(written, total);
            on_event(FlashEvent::status(
                FlashPhase::Writing,
                Some(fraction),
                written,
                total,
                speed,
                format!(
                    "Writing image ({} / {})",
                    format_bytes(written),
                    format_bytes(total)
                ),
                format!(
                    "Запис образу ({} / {})",
                    format_bytes(written),
                    format_bytes(total)
                ),
            ));
            last_emit = Instant::now();
        }
    }

    on_event(FlashEvent::status(
        FlashPhase::Syncing,
        None,
        written,
        total,
        0,
        "Flushing buffers and syncing drive...",
        "Синхронізація буферів із носієм...",
    ));
    target
        .flush()
        .map_err(|e| format!("Failed flushing target: {e}"))?;
    target
        .sync_all()
        .map_err(|e| format!("Failed syncing target: {e}"))?;
    drop_target_page_cache(&target, is_block_device);

    Ok((written, format!("{:x}", hasher.finalize())))
}

fn verify_raw_target(
    target_path: &Path,
    is_block_device: bool,
    expected_len: u64,
    expected_sha: &str,
    cancel: &AtomicBool,
    on_event: &mut impl FnMut(FlashEvent),
) -> Result<(), String> {
    check_cancelled(cancel)?;
    on_event(FlashEvent::status(
        FlashPhase::Verifying,
        Some(0.0),
        0,
        expected_len,
        0,
        "Verifying written data (SHA-256)...",
        "Перевірка записаних даних (SHA-256)...",
    ));

    let mut file = File::open(target_path)
        .map_err(|e| format!("Failed to reopen '{}' for verification: {e}", target_path.display()))?;
    drop_target_page_cache(&file, is_block_device);
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; STREAM_CHUNK_SIZE];
    let mut verified = 0u64;
    let started = Instant::now();
    let mut last_emit = Instant::now()
        .checked_sub(PROGRESS_INTERVAL)
        .unwrap_or_else(Instant::now);

    while verified < expected_len {
        check_cancelled(cancel)?;
        let remaining = usize::try_from((expected_len - verified).min(buf.len() as u64)).unwrap_or(0);
        let read_req = if is_block_device && cfg!(target_os = "windows") {
            align_up(remaining, SECTOR_ALIGN_BYTES).min(buf.len())
        } else {
            remaining
        };
        let n = file
            .read(&mut buf[..read_req])
            .map_err(|e| format!("Failed reading back target for verification: {e}"))?;
        if n == 0 {
            return Err(format!(
                "Verification failed: unexpected EOF after {} of {}",
                format_bytes(verified),
                format_bytes(expected_len)
            ));
        }
        let useful = n.min(remaining);
        hasher.update(&buf[..useful]);
        verified = verified.saturating_add(useful as u64);

        if verified == expected_len || last_emit.elapsed() >= PROGRESS_INTERVAL {
            let speed = compute_speed(verified, started.elapsed());
            let fraction = compute_fraction(verified, expected_len);
            on_event(FlashEvent::status(
                FlashPhase::Verifying,
                Some(fraction),
                verified,
                expected_len,
                speed,
                format!(
                    "Verifying written data ({} / {})",
                    format_bytes(verified),
                    format_bytes(expected_len)
                ),
                format!(
                    "Перевірка записаних даних ({} / {})",
                    format_bytes(verified),
                    format_bytes(expected_len)
                ),
            ));
            last_emit = Instant::now();
        }
    }

    let actual_sha = format!("{:x}", hasher.finalize());
    if actual_sha != expected_sha {
        return Err(format!(
            "SHA-256 verification mismatch! Expected {expected_sha}, got {actual_sha}"
        ));
    }

    Ok(())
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

fn open_raw_target(path: &Path, is_block_device: bool) -> Result<File, String> {
    let mut opts = OpenOptions::new();
    opts.read(true).write(true);
    if !is_block_device {
        opts.create(true).truncate(true);
    }
    opts.open(path)
        .map_err(|e| format!("Failed to open target '{}' for writing: {e}", path.display()))
}

fn unmount_target_drive(drive: &DriveInfo) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    {
        crate::flash_linux::unmount_drive_linux(drive)
    }
    #[cfg(target_os = "windows")]
    {
        crate::flash_windows::dismount_drive_windows(drive)
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    {
        let _ = drive;
        Ok(())
    }
}

fn post_raw_sync_device(path: &Path) {
    #[cfg(target_os = "linux")]
    {
        crate::flash_linux::reread_partitions_linux(path);
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = path;
    }
}

fn drop_target_page_cache(file: &File, is_block_device: bool) {
    #[cfg(target_os = "linux")]
    {
        crate::flash_linux::drop_page_cache_linux(file, is_block_device);
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (file, is_block_device);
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
