use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

use super::{SECTOR_ALIGN_BYTES, align_up, check_cancelled, compute_fraction, compute_speed};
use crate::inspect::hex;
use crate::types::{DriveInfo, FlashEvent, FlashJob, FlashPhase, ImageInfo, format_bytes};

/// Streaming read/write chunk size (4 MiB).
const STREAM_CHUNK_SIZE: usize = 4 * 1024 * 1024;

/// Minimum interval between progress notifications during streaming.
const PROGRESS_INTERVAL: Duration = Duration::from_millis(120);

const SYNC_INTERVAL_BYTES: u64 = 32 * 1024 * 1024;

pub(super) fn execute_linux_raw(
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
    let (mut target, written, source_sha) = stream_image_to_target(
        &job.image_path,
        &job.target_drive,
        drive.is_some(),
        total,
        cancel,
        on_event,
    )?;

    let verified = if job.verify {
        verify_raw_target(
            &mut target,
            drive.is_some(),
            written,
            &source_sha,
            cancel,
            on_event,
        )
    } else {
        Ok(())
    };
    drop(target);
    if let Some(d) = drive {
        post_raw_sync_device(&d.path);
    }
    verified?;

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
    completed.sha256 = job.verify.then_some(source_sha);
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
) -> Result<(File, u64, String), String> {
    let mut source = File::open(image_path)
        .map_err(|e| format!("Failed to open image '{}': {e}", image_path.display()))?;
    let mut target = open_raw_target(target_path, is_block_device)?;

    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; STREAM_CHUNK_SIZE];
    let mut written = 0u64;
    let mut unsynced = 0u64;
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
        unsynced += write_len as u64;
        if is_block_device && unsynced >= SYNC_INTERVAL_BYTES {
            target
                .sync_data()
                .map_err(|e| format!("Failed syncing '{}': {e}", target_path.display()))?;
            unsynced = 0;
        }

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

    Ok((target, written, hex(hasher.finalize())))
}

fn verify_raw_target(
    target: &mut File,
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

    target
        .seek(SeekFrom::Start(0))
        .map_err(|e| format!("Failed to rewind target for verification: {e}"))?;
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
        let n = target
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

    let actual_sha = hex(hasher.finalize());
    if actual_sha != expected_sha {
        return Err(format!(
            "SHA-256 verification mismatch! Expected {expected_sha}, got {actual_sha}"
        ));
    }

    Ok(())
}

fn open_raw_target(path: &Path, is_block_device: bool) -> Result<File, String> {
    let mut opts = OpenOptions::new();
    opts.read(true).write(true);
    if !is_block_device {
        opts.create(true).truncate(true);
    }
    // Refuses a disk the kernel still uses, such as a second btrfs or RAID member that shows no mountpoint.
    #[cfg(target_os = "linux")]
    if is_block_device {
        std::os::unix::fs::OpenOptionsExt::custom_flags(&mut opts, libc::O_EXCL);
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
