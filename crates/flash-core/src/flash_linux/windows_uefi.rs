use std::fs;
use std::io::Write;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::AtomicBool;
use std::thread;
use std::time::Duration;

use super::extract::{Extractor, extract_full_iso, extract_windows_boot_files, find_extractor};
use super::{command_available, reread_partitions_linux, unmount_drive_linux};
use crate::flash::{check_cancelled, sanitize_volume_label};
use crate::inspect::compute_sha256;
use crate::types::{DriveInfo, FlashEvent, FlashJob, FlashPhase, ImageInfo};

const EIGHT_GIB: u64 = 8 * 1024 * 1024 * 1024;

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
        fs::create_dir(&dir)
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
    // Under /run only root can create entries, so nobody can plant a symlink here first.
    let base_tmp = PathBuf::from(format!("/run/glide-flash-{}", std::process::id()));
    let boot_mnt = base_tmp.join("boot");
    let data_mnt = base_tmp.join("data");

    let mut guard = MountGuard::new();
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&base_tmp)
        .map_err(|e| format!("Failed creating mount directory '{}': {e}", base_tmp.display()))?;
    guard.dirs.push(base_tmp);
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
    guard.unmount_all()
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
