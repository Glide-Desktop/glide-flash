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
