use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use crate::drives::is_same_or_partition_of;
use crate::flash::{check_cancelled, sanitize_volume_label};
use crate::inspect::{compute_sha256, list_archive_entries};
use crate::types::{DriveInfo, FlashEvent, FlashJob, FlashMode, FlashPhase, ImageInfo};

const EIGHT_GIB: u64 = 8 * 1024 * 1024 * 1024;
const BLKFLSBUF: libc::c_ulong = 0x1261;

/// Return true if executing the flash job requires elevating via `pkexec`.
pub(crate) fn needs_pkexec(target: &Path, effective_mode: FlashMode) -> bool {
    if !target.to_string_lossy().starts_with("/dev/") {
        return false;
    }
    let euid = unsafe { libc::geteuid() };
    if euid == 0 {
        return false;
    }
    if effective_mode == FlashMode::WindowsUefi {
        return true;
    }
    match OpenOptions::new().read(true).write(true).open(target) {
        Ok(_) => false,
        Err(err) => err.kind() == ErrorKind::PermissionDenied,
    }
}

/// Spawn `pkexec <current_exe> --flash-worker <job_json>` and forward JSON `FlashEvent` lines.
pub(crate) fn execute_via_pkexec(
    job: &FlashJob,
    cancel: &AtomicBool,
    mut on_event: impl FnMut(FlashEvent),
) -> Result<FlashEvent, String> {
    let exe = std::env::current_exe()
        .map_err(|e| format!("Failed to locate current executable for elevation: {e}"))?;
    let job_json = serde_json::to_string(job)
        .map_err(|e| format!("Failed to serialize flash job: {e}"))?;

    on_event(FlashEvent::status(
        FlashPhase::Preparing,
        None,
        0,
        0,
        0,
        "Requesting administrator privileges (pkexec)...",
        "Запит прав адміністратора (pkexec)...",
    ));

    let mut child = Command::new("pkexec")
        .arg(&exe)
        .arg("--flash-worker")
        .arg(&job_json)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Failed to launch pkexec: {e}"))?;

    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "Failed to capture worker stdout".to_string())?;
    let reader = BufReader::new(stdout);
    let mut last_event: Option<FlashEvent> = None;

    for line_res in reader.lines() {
        if cancel.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            let ev = FlashEvent::failed(
                "Flash operation cancelled by user",
                "Операцію запису скасовано користувачем",
            );
            on_event(ev.clone());
            return Err(ev.message_en);
        }
        let Ok(line) = line_res else {
            break;
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Ok(event) = serde_json::from_str::<FlashEvent>(trimmed) {
            on_event(event.clone());
            last_event = Some(event);
        }
    }

    let output = child
        .wait_with_output()
        .map_err(|e| format!("Failed waiting for elevated worker: {e}"))?;

    if output.status.success() {
        if let Some(ev) = last_event
            && ev.phase == FlashPhase::Completed
        {
            return Ok(ev);
        }
        let ev = FlashEvent::status(
            FlashPhase::Completed,
            Some(1.0),
            0,
            0,
            0,
            "Flash completed successfully",
            "Запис успішно завершено",
        );
        on_event(ev.clone());
        return Ok(ev);
    }

    if let Some(ev) = last_event
        && ev.phase == FlashPhase::Failed
    {
        return Err(ev.message_en);
    }

    let code = output.status.code().unwrap_or(-1);
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    let msg = if code == 126 || code == 127 {
        "Administrator authentication was cancelled or failed".to_string()
    } else if stderr.is_empty() {
        format!("Elevated flash worker exited with status {code}")
    } else {
        format!("Elevated flash worker failed: {stderr}")
    };
    on_event(FlashEvent::failed(
        msg.clone(),
        format!("Помилка привілейованого запису: {msg}"),
    ));
    Err(msg)
}

pub(crate) fn unmount_drive_linux(drive: &DriveInfo) -> Result<(), String> {
    let mut mounted_parts: Vec<PathBuf> = drive
        .partitions
        .iter()
        .filter(|p| p.mountpoint.as_deref().is_some_and(|m| !m.is_empty()))
        .map(|p| p.path.clone())
        .collect();

    // Also inspect /proc/mounts for any partitions not yet reflected in DriveInfo.
    let dev_prefix = drive.path.to_string_lossy().into_owned();
    if let Ok(mounts) = fs::read_to_string("/proc/mounts") {
        for line in mounts.lines() {
            let Some(src) = line.split_whitespace().next() else {
                continue;
            };
            if is_same_or_partition_of(src, &dev_prefix) {
                let p = PathBuf::from(src);
                if !mounted_parts.contains(&p) {
                    mounted_parts.push(p);
                }
            }
        }
    }

    for part in mounted_parts {
        let udisks_ok = Command::new("udisksctl")
            .args(["unmount", "--no-user-interaction", "-b"])
            .arg(&part)
            .output()
            .is_ok_and(|o| o.status.success());

        if udisks_ok {
            continue;
        }

        let umount_out = Command::new("umount")
            .arg(&part)
            .output()
            .map_err(|e| format!("Failed to invoke umount for '{}': {e}", part.display()))?;
        if !umount_out.status.success() {
            let stderr = String::from_utf8_lossy(&umount_out.stderr);
            if !stderr.contains("not mounted") {
                return Err(format!(
                    "Failed to unmount '{}': {}",
                    part.display(),
                    stderr.trim()
                ));
            }
        }
    }

    Ok(())
}

pub(crate) fn reread_partitions_linux(dev: &Path) {
    let _ = Command::new("blockdev").arg("--rereadpt").arg(dev).output();
    let _ = Command::new("udevadm").arg("settle").output();
}

/// Advise the Linux kernel to evict cached pages and flush block buffers so
/// readback verification reads from physical storage rather than RAM page cache.
pub(crate) fn drop_page_cache_linux(file: &File, is_block_device: bool) {
    let fd = file.as_raw_fd();
    unsafe {
        let _ = libc::posix_fadvise(fd, 0, 0, libc::POSIX_FADV_DONTNEED);
        if is_block_device {
            let _ = libc::ioctl(fd, BLKFLSBUF);
        }
    }
}

struct MountGuard {
    mounts: Vec<PathBuf>,
    dirs: Vec<PathBuf>,
}

impl MountGuard {
    fn new() -> Self {
        Self {
            mounts: Vec::new(),
            dirs: Vec::new(),
        }
    }

    fn mount(&mut self, device: &Path, dir: PathBuf) -> Result<(), String> {
        fs::create_dir_all(&dir)
            .map_err(|e| format!("Failed creating mount directory '{}': {e}", dir.display()))?;
        self.dirs.push(dir.clone());

        let out = Command::new("mount")
            .arg(device)
            .arg(&dir)
            .output()
            .map_err(|e| format!("Failed running mount on '{}': {e}", device.display()))?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr);
            return Err(format!(
                "Failed to mount '{}' at '{}': {}",
                device.display(),
                dir.display(),
                stderr.trim()
            ));
        }
        self.mounts.push(dir);
        Ok(())
    }

    fn unmount_all(&mut self) -> Result<(), String> {
        let mut first_err: Option<String> = None;
        while let Some(mp) = self.mounts.pop() {
            let out = Command::new("umount").arg(&mp).output();
            match out {
                Ok(o) if o.status.success() => {}
                Ok(o) => {
                    let stderr = String::from_utf8_lossy(&o.stderr).trim().to_string();
                    if first_err.is_none() {
                        first_err = Some(format!("Failed to unmount '{}': {stderr}", mp.display()));
                    }
                }
                Err(e) => {
                    if first_err.is_none() {
                        first_err = Some(format!("Failed invoking umount for '{}': {e}", mp.display()));
                    }
                }
            }
        }
        while let Some(dir) = self.dirs.pop() {
            let _ = fs::remove_dir(&dir);
        }
        match first_err {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }
}

impl Drop for MountGuard {
    fn drop(&mut self) {
        while let Some(mp) = self.mounts.pop() {
            let _ = Command::new("umount").arg(&mp).output();
        }
        while let Some(dir) = self.dirs.pop() {
            let _ = fs::remove_dir(&dir);
        }
    }
}

pub(crate) fn flash_windows_uefi_linux(
    job: &FlashJob,
    image: &ImageInfo,
    drive: &DriveInfo,
    has_large_wim: bool,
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
        "Preparing Windows UEFI USB layout...",
        "Підготовка структури завантажувального USB Windows UEFI...",
    ));

    let dual_partition = resolve_dual_partition(has_large_wim, drive.size_bytes)?;
    let extractor = find_extractor()?;
    ensure_windows_tools(dual_partition)?;

    on_event(FlashEvent::status(
        FlashPhase::Unmounting,
        None,
        0,
        total,
        0,
        format!("Unmounting partitions on {}...", drive.display_name()),
        format!("Відмонтування розділів на {}...", drive.display_name()),
    ));
    unmount_drive_linux(drive)?;
    check_cancelled(cancel)?;

    let (part1, part2) = partition_and_format_windows_usb(
        &drive.path,
        dual_partition,
        job.custom_label.as_deref(),
        total,
        cancel,
        on_event,
    )?;

    mount_and_extract_windows_usb(
        extractor,
        &job.image_path,
        &part1,
        part2.as_deref(),
        total,
        cancel,
        on_event,
    )?;

    let sha256 = if job.verify {
        Some(hash_source_for_windows_uefi(
            &job.image_path,
            total,
            cancel,
            on_event,
        )?)
    } else {
        None
    };

    let mut completed = FlashEvent::status(
        FlashPhase::Completed,
        Some(1.0),
        total,
        total,
        0,
        "Windows UEFI bootable USB created successfully",
        "Завантажувальний USB Windows UEFI успішно створено",
    );
    completed.sha256 = sha256;
    on_event(completed.clone());
    Ok(completed)
}

fn resolve_dual_partition(has_large_wim: bool, disk_size: u64) -> Result<bool, String> {
    if !has_large_wim {
        return Ok(false);
    }
    if disk_size < EIGHT_GIB {
        return Err(
            "Drive must be at least 8 GiB for Windows ISOs containing install.wim larger than 4 GiB"
                .to_string(),
        );
    }
    Ok(true)
}

fn ensure_windows_tools(dual_partition: bool) -> Result<(), String> {
    ensure_command_exists("sfdisk")?;
    ensure_command_exists("mkfs.vfat")?;
    if dual_partition {
        ensure_command_exists("mkfs.ntfs")?;
    }
    Ok(())
}

fn partition_and_format_windows_usb(
    dev_path: &Path,
    dual_partition: bool,
    custom_label: Option<&str>,
    total: u64,
    cancel: &AtomicBool,
    on_event: &mut impl FnMut(FlashEvent),
) -> Result<(PathBuf, Option<PathBuf>), String> {
    on_event(FlashEvent::status(
        FlashPhase::Partitioning,
        None,
        0,
        total,
        0,
        if dual_partition {
            "Creating GPT partition table (FAT32 UEFI boot + NTFS install)..."
        } else {
            "Creating GPT partition table (FAT32 UEFI)..."
        },
        if dual_partition {
            "Створення таблиці розділів GPT (FAT32 UEFI + NTFS)..."
        } else {
            "Створення таблиці розділів GPT (FAT32 UEFI)..."
        },
    ));

    let _ = Command::new("wipefs").args(["-a"]).arg(dev_path).output();
    create_gpt_partitions(dev_path, dual_partition)?;
    check_cancelled(cancel)?;

    let part1 = wait_for_partition(dev_path, 1)?;
    let part2 = if dual_partition {
        Some(wait_for_partition(dev_path, 2)?)
    } else {
        None
    };

    on_event(FlashEvent::status(
        FlashPhase::Formatting,
        None,
        0,
        total,
        0,
        if dual_partition {
            "Formatting FAT32 boot partition and NTFS installer partition..."
        } else {
            "Formatting FAT32 partition..."
        },
        if dual_partition {
            "Форматування розділів FAT32 (завантаження) та NTFS (дані)..."
        } else {
            "Форматування розділу FAT32..."
        },
    ));

    let fat_label = sanitize_volume_label(custom_label, 11, true);
    let ntfs_label = sanitize_volume_label(custom_label, 32, false);

    if let Some(ref p2) = part2 {
        run_checked("mkfs.vfat", &["-F", "32", "-n", "WBOOT"], &part1)?;
        run_checked("mkfs.ntfs", &["-f", "-L", &ntfs_label], p2)?;
    } else {
        run_checked("mkfs.vfat", &["-F", "32", "-n", &fat_label], &part1)?;
    }
    check_cancelled(cancel)?;

    Ok((part1, part2))
}

fn mount_and_extract_windows_usb(
    extractor: Extractor,
    image_path: &Path,
    part1: &Path,
    part2: Option<&Path>,
    total: u64,
    cancel: &AtomicBool,
    on_event: &mut impl FnMut(FlashEvent),
) -> Result<(), String> {
    let pid = std::process::id();
    let stamp = Instant::now().elapsed().as_nanos();
    let base_tmp = std::env::temp_dir().join(format!("glide-flash-{pid}-{stamp}"));
    let boot_mnt = base_tmp.join("boot");
    let data_mnt = base_tmp.join("data");

    let mut guard = MountGuard::new();
    guard.mount(part1, boot_mnt.clone())?;
    if let Some(p2) = part2 {
        guard.mount(p2, data_mnt.clone())?;
    }

    if part2.is_some() {
        on_event(FlashEvent::status(
            FlashPhase::Writing,
            Some(0.05),
            0,
            total,
            0,
            "Extracting UEFI boot files to FAT32 partition...",
            "Розпакування завантажувальних файлів UEFI на розділ FAT32...",
        ));
        extract_windows_boot_files(extractor, image_path, &boot_mnt, cancel)?;
        check_cancelled(cancel)?;

        on_event(FlashEvent::status(
            FlashPhase::Writing,
            Some(0.15),
            0,
            total,
            0,
            "Extracting Windows installer files to NTFS partition...",
            "Розпакування файлів інсталятора Windows на розділ NTFS...",
        ));
        extract_full_iso(
            extractor, image_path, &data_mnt, total, 0.15, 0.95, cancel, on_event,
        )?;
    } else {
        on_event(FlashEvent::status(
            FlashPhase::Writing,
            Some(0.05),
            0,
            total,
            0,
            "Extracting Windows installer files to FAT32 partition...",
            "Розпакування файлів інсталятора Windows на розділ FAT32...",
        ));
        extract_full_iso(
            extractor, image_path, &boot_mnt, total, 0.05, 0.95, cancel, on_event,
        )?;
    }

    on_event(FlashEvent::status(
        FlashPhase::Syncing,
        None,
        total,
        total,
        0,
        "Syncing filesystems and unmounting USB drive...",
        "Синхронізація файлових систем та безпечне відмонтування...",
    ));

    let _ = Command::new("sync").output();
    guard.unmount_all()?;
    let _ = fs::remove_dir(&base_tmp);
    Ok(())
}

fn hash_source_for_windows_uefi(
    image_path: &Path,
    total: u64,
    cancel: &AtomicBool,
    on_event: &mut impl FnMut(FlashEvent),
) -> Result<String, String> {
    on_event(FlashEvent::status(
        FlashPhase::Verifying,
        Some(0.0),
        0,
        total,
        0,
        "Computing source image SHA-256...",
        "Обчислення контрольної суми SHA-256 образу...",
    ));
    compute_sha256(image_path, cancel, |done, tot| {
        let frac = crate::flash::compute_fraction(done, tot);
        on_event(FlashEvent::status(
            FlashPhase::Verifying,
            Some(frac),
            done,
            tot,
            0,
            "Computing source image SHA-256...",
            "Обчислення контрольної суми SHA-256 образу...",
        ));
    })
}

#[derive(Clone, Copy)]
enum Extractor {
    SevenZip,
    BsdTar,
}

fn find_extractor() -> Result<Extractor, String> {
    if command_available("7z") {
        Ok(Extractor::SevenZip)
    } else if command_available("bsdtar") {
        Ok(Extractor::BsdTar)
    } else {
        Err("Neither '7z' nor 'bsdtar' was found in PATH; install p7zip or libarchive".to_string())
    }
}

fn command_available(cmd: &str) -> bool {
    Command::new("which")
        .arg(cmd)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

fn ensure_command_exists(cmd: &str) -> Result<(), String> {
    if command_available(cmd) {
        Ok(())
    } else {
        Err(format!("Required system tool '{cmd}' was not found in PATH"))
    }
}

fn create_gpt_partitions(dev: &Path, dual_partition: bool) -> Result<(), String> {
    let script = if dual_partition {
        "label: gpt\n\
         size=1024M, type=EBD0A0A2-B9E5-4433-87C0-68B6B72699C7, name=\"WBOOT\"\n\
         type=EBD0A0A2-B9E5-4433-87C0-68B6B72699C7, name=\"WINDOWS_USB\"\n"
    } else {
        "label: gpt\n\
         type=EBD0A0A2-B9E5-4433-87C0-68B6B72699C7, name=\"WINDOWS_USB\"\n"
    };

    let mut child = Command::new("sfdisk")
        .args(["--wipe", "always", "--wipe-partitions", "always"])
        .arg(dev)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Failed to spawn sfdisk: {e}"))?;

    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(script.as_bytes())
            .map_err(|e| format!("Failed sending partition table to sfdisk: {e}"))?;
    }

    let out = child
        .wait_with_output()
        .map_err(|e| format!("Failed waiting for sfdisk: {e}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(format!("sfdisk failed: {}", stderr.trim()));
    }

    let _ = Command::new("partprobe").arg(dev).output();
    reread_partitions_linux(dev);
    Ok(())
}

fn wait_for_partition(dev: &Path, index: u32) -> Result<PathBuf, String> {
    let dev_str = dev.to_string_lossy();
    let ends_with_digit = dev_str
        .chars()
        .last()
        .is_some_and(|c| c.is_ascii_digit());
    let primary = if ends_with_digit {
        PathBuf::from(format!("{dev_str}p{index}"))
    } else {
        PathBuf::from(format!("{dev_str}{index}"))
    };
    let secondary = if ends_with_digit {
        PathBuf::from(format!("{dev_str}{index}"))
    } else {
        PathBuf::from(format!("{dev_str}p{index}"))
    };

    for _ in 0..40 {
        if primary.exists() {
            return Ok(primary);
        }
        if secondary.exists() {
            return Ok(secondary);
        }
        let _ = Command::new("udevadm").arg("settle").output();
        thread::sleep(Duration::from_millis(250));
    }

    Err(format!(
        "Timed out waiting for partition device node '{}' to appear",
        primary.display()
    ))
}

fn run_checked(cmd: &str, args: &[&str], target: &Path) -> Result<(), String> {
    let out = Command::new(cmd)
        .args(args)
        .arg(target)
        .output()
        .map_err(|e| format!("Failed running {cmd}: {e}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(format!("{cmd} failed on '{}': {}", target.display(), stderr.trim()));
    }
    Ok(())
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

fn extract_windows_boot_files(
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
fn extract_full_iso(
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

    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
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
    cmd.stdout(Stdio::null()).stderr(Stdio::piped());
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
