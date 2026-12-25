#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "windows")]
mod windows;

use std::path::Path;

use crate::types::{DriveInfo, FlashJob};

#[cfg(any(target_os = "linux", target_os = "windows"))]
use crate::types::DrivePartition;

/// Enumerate connected storage drives.
///
/// By default (`include_non_removable == false`), only removable / USB / MMC drives
/// that are not system disks are returned. When `include_non_removable == true`,
/// non-removable physical disks are also included with `is_system` accurately flagged.
pub fn list_drives(include_non_removable: bool) -> Result<Vec<DriveInfo>, String> {
    #[cfg(target_os = "linux")]
    {
        linux::list_drives_linux(include_non_removable)
    }
    #[cfg(target_os = "windows")]
    {
        windows::list_drives_windows(include_non_removable)
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    {
        let _ = include_non_removable;
        Ok(Vec::new())
    }
}

/// Check whether `candidate` is the exact Linux block device `disk_dev` or one of its partitions.
///
/// Examples:
/// - `/dev/sda` matches `/dev/sda`, `/dev/sda1`, `/dev/sda12`, but NOT `/dev/sdaa` or `/dev/sdaa1`.
/// - `/dev/nvme0n1` matches `/dev/nvme0n1`, `/dev/nvme0n1p1`, but NOT `/dev/nvme0n10` or `/dev/nvme0n10p1`.
#[cfg(any(target_os = "linux", test))]
#[must_use]
pub(crate) fn is_same_or_partition_of(candidate: &str, disk_dev: &str) -> bool {
    if candidate == disk_dev {
        return true;
    }
    let Some(rest) = candidate.strip_prefix(disk_dev) else {
        return false;
    };
    if rest.is_empty() {
        return false;
    }
    let ends_with_digit = disk_dev
        .as_bytes()
        .last()
        .is_some_and(u8::is_ascii_digit);
    if ends_with_digit {
        rest.strip_prefix('p')
            .is_some_and(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
    } else {
        rest.bytes().all(|b| b.is_ascii_digit())
    }
}

/// Check whether a mountpoint belongs to the running operating system.
pub(crate) fn is_system_mountpoint(mp: &str) -> bool {
    let trimmed = mp.trim();
    if trimmed.is_empty() {
        return false;
    }

    if matches!(
        trimmed,
        "/" | "/boot"
            | "/boot/efi"
            | "/efi"
            | "/home"
            | "/usr"
            | "/var"
            | "/etc"
            | "/opt"
            | "/root"
            | "/srv"
            | "/nix"
            | "[SWAP]"
    ) {
        return true;
    }

    for prefix in ["/boot/", "/usr/", "/var/", "/etc/", "/nix/"] {
        if trimmed.starts_with(prefix) {
            return true;
        }
    }

    #[cfg(target_os = "windows")]
    {
        let upper = trimmed.to_ascii_uppercase();
        if upper == "C:" || upper == "C:\\" {
            return true;
        }
    }

    false
}

/// [`validate_target_safety`] plus the checks that need the whole job: the drive must still be the one the
/// user confirmed, and it must not hold the image itself.
pub(crate) fn validate_job_target(job: &FlashJob, image_size: u64) -> Result<Option<DriveInfo>, String> {
    let drive = validate_target_safety(&job.target_drive, image_size)?;
    if let Some(drive) = &drive {
        if job.target_identity.as_ref() != Some(&drive.identity()) {
            return Err(format!(
                "'{}' is no longer the drive you chose; refresh the list and select it again",
                drive.path.display()
            ));
        }
        #[cfg(target_os = "linux")]
        if linux::file_source(&job.image_path).is_some_and(|source| holds_device(drive, &source)) {
            return Err(format!(
                "The image is stored on '{}', which would be erased; copy it to another disk first",
                drive.path.display()
            ));
        }
    }
    Ok(drive)
}

#[cfg(target_os = "linux")]
fn holds_device(drive: &DriveInfo, source: &str) -> bool {
    is_same_or_partition_of(source, &drive.path.to_string_lossy())
        || drive.partitions.iter().any(|part| part.path == Path::new(source))
}

/// Validate that `target` is safe to write to and never points to a system disk or forbidden path.
pub(crate) fn validate_target_safety(target: &Path, image_size: u64) -> Result<Option<DriveInfo>, String> {
    let raw = target.to_string_lossy();
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Target drive path is empty".to_string());
    }

    // Hard-block root paths, OS directories, and special virtual devices on all platforms.
    let forbidden_exact = [
        "/",
        "/boot",
        "/boot/efi",
        "/home",
        "/usr",
        "/var",
        "/etc",
        "/proc",
        "/sys",
        "/dev",
        "/dev/null",
        "/dev/zero",
        "/dev/random",
        "/dev/urandom",
        "/dev/full",
        "/dev/tty",
        "C:",
        "C:\\",
        "c:",
        "c:\\",
    ];
    if forbidden_exact.contains(&trimmed) {
        return Err(format!(
            "Refusing to write to protected system path '{trimmed}'"
        ));
    }

    for protected_prefix in ["/proc/", "/sys/", "/boot/", "/etc/", "/usr/"] {
        if trimmed.starts_with(protected_prefix) {
            return Err(format!(
                "Refusing to write inside protected system directory '{trimmed}'"
            ));
        }
    }

    if target.is_dir() {
        return Err(format!(
            "Target path '{}' is a directory, not a drive or image file",
            target.display()
        ));
    }

    #[cfg(target_os = "linux")]
    {
        if trimmed.starts_with("/dev/") {
            return linux::validate_linux_block_device(target, image_size).map(Some);
        }
    }

    #[cfg(target_os = "windows")]
    {
        if trimmed
            .to_ascii_lowercase()
            .starts_with(r"\\.\physicaldrive")
        {
            return windows::validate_windows_physical_drive(target, image_size).map(Some);
        }
    }

    let _ = image_size;
    Ok(None)
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn an_image_on_the_target_drive_is_recognised() {
        let mut drive = DriveInfo {
            id: "sdb".into(),
            path: "/dev/sdb".into(),
            model: "Stick".into(),
            vendor: String::new(),
            serial: None,
            size_bytes: 1,
            transport: "usb".into(),
            removable: true,
            read_only: false,
            is_system: false,
            partitions: Vec::new(),
        };
        assert!(holds_device(&drive, "/dev/sdb1"));
        assert!(!holds_device(&drive, "/dev/sda1"));
        assert!(!holds_device(&drive, "/dev/mapper/luks-stick"));
        drive.partitions.push(DrivePartition {
            name: "luks-stick".into(),
            path: "/dev/mapper/luks-stick".into(),
            size_bytes: 1,
            fstype: None,
            label: None,
            mountpoint: None,
        });
        assert!(holds_device(&drive, "/dev/mapper/luks-stick"));
    }
}
