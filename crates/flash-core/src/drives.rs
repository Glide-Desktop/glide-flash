use std::path::Path;

use crate::types::DriveInfo;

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

#[cfg(target_os = "linux")]
mod linux {
    use std::collections::HashMap;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::process::Command;

    use serde::Deserialize;
    use serde_json::Value;

    use super::{DriveInfo, DrivePartition, is_system_mountpoint};

    #[derive(Debug, Deserialize)]
    struct LsblkOutput {
        #[serde(default)]
        blockdevices: Vec<LsblkDevice>,
    }

    #[derive(Debug, Deserialize)]
    struct LsblkDevice {
        #[serde(default)]
        name: String,
        path: Option<String>,
        #[serde(default, deserialize_with = "de_u64_flexible")]
        size: u64,
        #[serde(default, deserialize_with = "de_bool_flexible")]
        rm: bool,
        #[serde(default, deserialize_with = "de_bool_flexible")]
        hotplug: bool,
        model: Option<String>,
        vendor: Option<String>,
        serial: Option<String>,
        tran: Option<String>,
        #[serde(rename = "type", default)]
        dev_type: String,
        mountpoint: Option<String>,
        #[serde(default)]
        mountpoints: Vec<Option<String>>,
        fstype: Option<String>,
        label: Option<String>,
        #[serde(default, deserialize_with = "de_bool_flexible")]
        ro: bool,
        #[serde(default)]
        children: Vec<LsblkDevice>,
    }

    fn de_u64_flexible<'de, D>(deserializer: D) -> Result<u64, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let value = Option::<Value>::deserialize(deserializer)?;
        Ok(match value {
            Some(Value::Number(n)) => n.as_u64().unwrap_or(0),
            Some(Value::String(s)) => s.trim().parse::<u64>().unwrap_or(0),
            _ => 0,
        })
    }

    fn de_bool_flexible<'de, D>(deserializer: D) -> Result<bool, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let value = Option::<Value>::deserialize(deserializer)?;
        Ok(match value {
            Some(Value::Bool(b)) => b,
            Some(Value::Number(n)) => n.as_u64().unwrap_or(0) != 0,
            Some(Value::String(s)) => matches!(s.trim(), "1" | "true" | "TRUE" | "yes"),
            _ => false,
        })
    }

    pub(super) fn list_drives_linux(include_non_removable: bool) -> Result<Vec<DriveInfo>, String> {
        let drives = match query_lsblk() {
            Ok(list) => list,
            Err(_) => query_sys_block()?,
        };

        Ok(drives
            .into_iter()
            .filter(|d| {
                if include_non_removable {
                    true
                } else {
                    !d.is_system
                        && (d.removable
                            || matches!(d.transport.as_str(), "usb" | "mmc"))
                }
            })
            .collect())
    }

    pub(super) fn validate_linux_block_device(
        target: &Path,
        image_size: u64,
    ) -> Result<DriveInfo, String> {
        // Check /proc/mounts directly as defense-in-depth before touching any block device.
        let target_str = target.to_string_lossy();
        if let Ok(mounts) = fs::read_to_string("/proc/mounts") {
            for line in mounts.lines() {
                let mut fields = line.split_whitespace();
                let Some(src) = fields.next() else {
                    continue;
                };
                let Some(mp) = fields.next() else {
                    continue;
                };
                if super::is_same_or_partition_of(src, target_str.as_ref())
                    && is_system_mountpoint(mp)
                {
                    return Err(format!(
                        "Refusing to flash '{target_str}': partition '{src}' is mounted at system path '{mp}'"
                    ));
                }
            }
        }

        let drives = list_drives_linux(true)?;
        let Some(drive) = drives.into_iter().find(|d| d.path == target) else {
            return Err(format!(
                "Target block device '{}' was not found in active physical disks",
                target.display()
            ));
        };

        if drive.is_system {
            return Err(format!(
                "Refusing to flash system disk '{}' ({})",
                drive.path.display(),
                drive.display_name()
            ));
        }

        if drive.read_only {
            return Err(format!(
                "Target drive '{}' is read-only",
                drive.path.display()
            ));
        }

        for part in &drive.partitions {
            if let Some(mp) = &part.mountpoint
                && is_system_mountpoint(mp)
            {
                return Err(format!(
                    "Refusing to flash '{}': partition '{}' is mounted at system path '{mp}'",
                    drive.path.display(),
                    part.path.display()
                ));
            }
        }

        if drive.size_bytes > 0 && image_size > drive.size_bytes {
            return Err(format!(
                "Target drive '{}' ({}) is smaller than the image ({})",
                drive.path.display(),
                crate::types::format_bytes(drive.size_bytes),
                crate::types::format_bytes(image_size)
            ));
        }

        Ok(drive)
    }

    fn is_excluded_block_name(name: &str, dev_type: &str) -> bool {
        if dev_type == "rom" || (!dev_type.is_empty() && dev_type != "disk") {
            return true;
        }
        for prefix in ["loop", "zram", "ram", "sr", "fd", "dm-", "md", "nbd"] {
            if name.starts_with(prefix) {
                return true;
            }
        }
        false
    }

    fn query_lsblk() -> Result<Vec<DriveInfo>, String> {
        let cols_with_plural = "NAME,PATH,SIZE,RM,HOTPLUG,MODEL,VENDOR,SERIAL,TRAN,TYPE,MOUNTPOINT,MOUNTPOINTS,FSTYPE,LABEL,RO";
        let cols_legacy =
            "NAME,PATH,SIZE,RM,HOTPLUG,MODEL,VENDOR,SERIAL,TRAN,TYPE,MOUNTPOINT,FSTYPE,LABEL,RO";

        let output = Command::new("lsblk")
            .args(["-J", "-b", "-o", cols_with_plural])
            .output()
            .and_then(|out| {
                if out.status.success() {
                    Ok(out)
                } else {
                    Command::new("lsblk")
                        .args(["-J", "-b", "-o", cols_legacy])
                        .output()
                }
            })
            .map_err(|e| format!("Failed to execute lsblk: {e}"))?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(format!("lsblk exited with error: {}", stderr.trim()));
        }

        let parsed: LsblkOutput = serde_json::from_slice(&output.stdout)
            .map_err(|e| format!("Failed to parse lsblk JSON: {e}"))?;

        let root_disk = detect_root_block_device();
        let mut drives = Vec::new();

        for dev in parsed.blockdevices {
            if is_excluded_block_name(&dev.name, &dev.dev_type) || dev.size == 0 {
                continue;
            }
            let dev_path = dev
                .path
                .clone()
                .map_or_else(|| PathBuf::from(format!("/dev/{}", dev.name)), PathBuf::from);
            let transport = dev
                .tran
                .as_deref()
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            let removable = dev.rm || dev.hotplug || matches!(transport.as_str(), "usb" | "mmc");

            let mut partitions = Vec::new();
            let mut is_system =
                root_disk.as_deref() == Some(dev.name.as_str()) || device_has_system_mount(&dev);
            collect_descendant_partitions(&dev.children, &mut partitions, &mut is_system);

            drives.push(DriveInfo {
                id: dev.name,
                path: dev_path,
                model: dev.model.unwrap_or_default().trim().to_string(),
                vendor: dev.vendor.unwrap_or_default().trim().to_string(),
                serial: dev
                    .serial
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty()),
                size_bytes: dev.size,
                transport,
                removable,
                read_only: dev.ro,
                is_system,
                partitions,
            });
        }

        Ok(drives)
    }

    fn device_mountpoints(dev: &LsblkDevice) -> Vec<String> {
        let mut mps = Vec::new();
        if let Some(mp) = &dev.mountpoint
            && !mp.trim().is_empty()
        {
            mps.push(mp.trim().to_string());
        }
        for mp in dev.mountpoints.iter().flatten() {
            let trimmed = mp.trim();
            if !trimmed.is_empty() && !mps.iter().any(|existing| existing == trimmed) {
                mps.push(trimmed.to_string());
            }
        }
        mps
    }

    fn device_has_system_mount(dev: &LsblkDevice) -> bool {
        device_mountpoints(dev)
            .iter()
            .any(|mp| is_system_mountpoint(mp))
    }

    fn collect_descendant_partitions(
        children: &[LsblkDevice],
        out: &mut Vec<DrivePartition>,
        is_system: &mut bool,
    ) {
        for child in children {
            let mps = device_mountpoints(child);
            if mps.iter().any(|mp| is_system_mountpoint(mp)) {
                *is_system = true;
            }
            let part_path = child
                .path
                .clone()
                .map_or_else(|| PathBuf::from(format!("/dev/{}", child.name)), PathBuf::from);
            out.push(DrivePartition {
                name: child.name.clone(),
                path: part_path,
                size_bytes: child.size,
                fstype: child
                    .fstype
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned),
                label: child
                    .label
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned),
                mountpoint: mps.into_iter().next(),
            });
            collect_descendant_partitions(&child.children, out, is_system);
        }
    }

    fn detect_root_block_device() -> Option<String> {
        let mounts = fs::read_to_string("/proc/mounts").ok()?;
        let root_src = mounts.lines().find_map(|line| {
            let mut fields = line.split_whitespace();
            let src = fields.next()?;
            let mp = fields.next()?;
            (mp == "/").then(|| src.to_string())
        })?;
        let canonical = fs::canonicalize(&root_src).unwrap_or_else(|_| PathBuf::from(&root_src));
        let dev_name = canonical.file_name()?.to_string_lossy().into_owned();

        // Check /sys/class/block/<dev_name>/../ (parent disk for partitions)
        let sys_entry = PathBuf::from("/sys/class/block").join(&dev_name);
        if let Ok(resolved) = fs::canonicalize(&sys_entry)
            && let Some(parent) = resolved.parent()
            && let Some(parent_name) = parent.file_name().and_then(|n| n.to_str())
            && Path::new("/sys/block").join(parent_name).exists()
        {
            return Some(parent_name.to_string());
        }
        Some(dev_name)
    }

    fn query_sys_block() -> Result<Vec<DriveInfo>, String> {
        let mut mounts_by_dev: HashMap<String, (String, String)> = HashMap::new();
        if let Ok(content) = fs::read_to_string("/proc/mounts") {
            for line in content.lines() {
                let mut fields = line.split_whitespace();
                let (Some(src), Some(mp), Some(fstype)) =
                    (fields.next(), fields.next(), fields.next())
                else {
                    continue;
                };
                if src.starts_with("/dev/") {
                    mounts_by_dev.insert(src.to_string(), (mp.to_string(), fstype.to_string()));
                }
            }
        }

        let root_disk = detect_root_block_device();
        let entries = fs::read_dir("/sys/block")
            .map_err(|e| format!("Failed to read /sys/block: {e}"))?;
        let mut drives = Vec::new();

        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if is_excluded_block_name(&name, "disk") {
                continue;
            }
            let base = entry.path();
            let sectors = read_trimmed(&base.join("size"))
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(0);
            let size_bytes = sectors.saturating_mul(512);
            if size_bytes == 0 {
                continue;
            }

            let removable_flag = read_trimmed(&base.join("removable")).as_deref() == Some("1");
            let read_only = read_trimmed(&base.join("ro")).as_deref() == Some("1");
            let model = read_trimmed(&base.join("device/model")).unwrap_or_default();
            let vendor = read_trimmed(&base.join("device/vendor")).unwrap_or_default();
            let serial = read_trimmed(&base.join("device/serial")).filter(|s| !s.is_empty());

            let real_sys = fs::canonicalize(&base)
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default();
            let transport = if real_sys.contains("/usb") {
                "usb".to_string()
            } else if real_sys.contains("/mmc") {
                "mmc".to_string()
            } else if real_sys.contains("/nvme") {
                "nvme".to_string()
            } else {
                String::new()
            };

            let removable = removable_flag || matches!(transport.as_str(), "usb" | "mmc");
            let dev_path = PathBuf::from(format!("/dev/{name}"));
            let mut is_system = root_disk.as_deref() == Some(name.as_str());
            let mut partitions = Vec::new();

            if let Ok(sub_entries) = fs::read_dir(&base) {
                for sub in sub_entries.flatten() {
                    let sub_name = sub.file_name().to_string_lossy().into_owned();
                    if !sub_name.starts_with(&name) || !sub.path().join("partition").exists() {
                        continue;
                    }
                    let part_sectors = read_trimmed(&sub.path().join("size"))
                        .and_then(|s| s.parse::<u64>().ok())
                        .unwrap_or(0);
                    let part_path = format!("/dev/{sub_name}");
                    let (mountpoint, fstype) = mounts_by_dev
                        .get(&part_path)
                        .map_or((None, None), |(mp, fs)| {
                            if is_system_mountpoint(mp) {
                                is_system = true;
                            }
                            (Some(mp.clone()), Some(fs.clone()))
                        });
                    partitions.push(DrivePartition {
                        name: sub_name,
                        path: PathBuf::from(part_path),
                        size_bytes: part_sectors.saturating_mul(512),
                        fstype,
                        label: None,
                        mountpoint,
                    });
                }
            }

            drives.push(DriveInfo {
                id: name,
                path: dev_path,
                model,
                vendor,
                serial,
                size_bytes,
                transport,
                removable,
                read_only,
                is_system,
                partitions,
            });
        }

        Ok(drives)
    }

    fn read_trimmed(path: &Path) -> Option<String> {
        fs::read_to_string(path).ok().map(|s| s.trim().to_string())
    }
}

#[cfg(target_os = "windows")]
mod windows {
    use std::os::windows::process::CommandExt;
    use std::path::{Path, PathBuf};
    use std::process::Command;

    use serde::Deserialize;
    use serde_json::Value;

    use super::{DriveInfo, DrivePartition, is_system_mountpoint};

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    #[derive(Debug, Deserialize)]
    #[serde(rename_all = "PascalCase")]
    #[allow(clippy::struct_excessive_bools)]
    struct PsDisk {
        number: u32,
        #[serde(default)]
        friendly_name: Option<String>,
        #[serde(default)]
        manufacturer: Option<String>,
        #[serde(default)]
        serial_number: Option<String>,
        #[serde(default)]
        size: u64,
        #[serde(default)]
        bus_type: Option<String>,
        #[serde(default)]
        is_system: bool,
        #[serde(default)]
        is_boot: bool,
        #[serde(default)]
        is_read_only: bool,
        #[serde(default)]
        is_offline: bool,
        #[serde(default)]
        partitions: Value,
    }

    #[derive(Debug, Deserialize)]
    #[serde(rename_all = "PascalCase")]
    struct PsPartition {
        partition_number: u32,
        #[serde(default)]
        size: u64,
        #[serde(default)]
        drive_letter: Option<String>,
        #[serde(default)]
        file_system: Option<String>,
        #[serde(default)]
        label: Option<String>,
    }

    pub(super) fn list_drives_windows(include_non_removable: bool) -> Result<Vec<DriveInfo>, String> {
        let script = r#"
$ErrorActionPreference = 'SilentlyContinue'
$disks = Get-Disk | ForEach-Object {
    $d = $_
    $parts = @(Get-Partition -DiskNumber $d.Number | ForEach-Object {
        $vol = Get-Volume -Partition $_
        [PSCustomObject]@{
            PartitionNumber = [uint32]$_.PartitionNumber
            Size = [uint64]$_.Size
            DriveLetter = if ($_.DriveLetter) { "$($_.DriveLetter):" } else { $null }
            FileSystem = if ($vol -and $vol.FileSystem) { "$($vol.FileSystem)" } else { $null }
            Label = if ($vol -and $vol.FileSystemLabel) { "$($vol.FileSystemLabel)" } else { $null }
        }
    })
    [PSCustomObject]@{
        Number = [uint32]$d.Number
        FriendlyName = $d.FriendlyName
        Manufacturer = $d.Manufacturer
        SerialNumber = $d.SerialNumber
        Size = [uint64]$d.Size
        BusType = "$($d.BusType)"
        IsSystem = [bool]$d.IsSystem
        IsBoot = [bool]$d.IsBoot
        IsReadOnly = [bool]$d.IsReadOnly
        IsOffline = [bool]$d.IsOffline
        Partitions = $parts
    }
}
@($disks) | ConvertTo-Json -Depth 4 -Compress
"#;

        let output = Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command", script])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|e| format!("Failed to invoke PowerShell to enumerate drives: {e}"))?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(format!("PowerShell drive query failed: {}", stderr.trim()));
        }

        let stdout = String::from_utf8_lossy(&output.stdout);
        let trimmed = stdout.trim();
        if trimmed.is_empty() || trimmed == "null" {
            return Ok(Vec::new());
        }

        let raw_val: Value = serde_json::from_str(trimmed)
            .map_err(|e| format!("Failed to parse PowerShell disk JSON: {e}"))?;
        let disk_values = match raw_val {
            Value::Array(arr) => arr,
            Value::Object(_) => vec![raw_val],
            _ => Vec::new(),
        };

        let mut drives = Vec::new();
        for val in disk_values {
            let Ok(disk) = serde_json::from_value::<PsDisk>(val) else {
                continue;
            };
            if let Some(info) = ps_disk_to_drive_info(disk, include_non_removable) {
                drives.push(info);
            }
        }

        Ok(drives)
    }

    fn ps_disk_to_drive_info(disk: PsDisk, include_non_removable: bool) -> Option<DriveInfo> {
        if disk.size == 0 || disk.is_offline {
            return None;
        }
        let transport = disk
            .bus_type
            .as_deref()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        let removable = matches!(transport.as_str(), "usb" | "sd" | "mmc");

        let part_vals = match disk.partitions {
            Value::Array(arr) => arr,
            Value::Object(obj) => vec![Value::Object(obj)],
            _ => Vec::new(),
        };

        let mut is_system = disk.is_system || disk.is_boot;
        let mut partitions = Vec::new();
        for pv in part_vals {
            let Ok(part) = serde_json::from_value::<PsPartition>(pv) else {
                continue;
            };
            if let Some(letter) = &part.drive_letter
                && is_system_mountpoint(letter)
            {
                is_system = true;
            }
            let part_name = format!("Disk{}Part{}", disk.number, part.partition_number);
            let part_path = part.drive_letter.as_deref().map_or_else(
                || {
                    PathBuf::from(format!(
                        r"\\.\Harddisk{}Partition{}",
                        disk.number, part.partition_number
                    ))
                },
                |l| PathBuf::from(format!(r"{l}\")),
            );
            partitions.push(DrivePartition {
                name: part_name,
                path: part_path,
                size_bytes: part.size,
                fstype: part.file_system,
                label: part.label,
                mountpoint: part.drive_letter,
            });
        }

        if !include_non_removable && (is_system || !removable) {
            return None;
        }

        Some(DriveInfo {
            id: format!("PhysicalDrive{}", disk.number),
            path: PathBuf::from(format!(r"\\.\PhysicalDrive{}", disk.number)),
            model: disk.friendly_name.unwrap_or_default().trim().to_string(),
            vendor: disk.manufacturer.unwrap_or_default().trim().to_string(),
            serial: disk
                .serial_number
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
            size_bytes: disk.size,
            transport,
            removable,
            read_only: disk.is_read_only,
            is_system,
            partitions,
        })
    }

    pub(super) fn validate_windows_physical_drive(
        target: &Path,
        image_size: u64,
    ) -> Result<DriveInfo, String> {
        let target_lower = target.to_string_lossy().to_ascii_lowercase();
        let drives = list_drives_windows(true)?;
        let Some(drive) = drives
            .into_iter()
            .find(|d| d.path.to_string_lossy().to_ascii_lowercase() == target_lower)
        else {
            return Err(format!(
                "Target physical drive '{}' was not found",
                target.display()
            ));
        };

        if drive.is_system {
            return Err(format!(
                "Refusing to flash system/boot disk '{}' ({})",
                drive.path.display(),
                drive.display_name()
            ));
        }

        if drive.read_only {
            return Err(format!(
                "Target drive '{}' is read-only",
                drive.path.display()
            ));
        }

        if drive.size_bytes > 0 && image_size > drive.size_bytes {
            return Err(format!(
                "Target drive '{}' ({}) is smaller than the image ({})",
                drive.path.display(),
                crate::types::format_bytes(drive.size_bytes),
                crate::types::format_bytes(image_size)
            ));
        }

        Ok(drive)
    }
}
