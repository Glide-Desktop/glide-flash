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

/// The block device behind the filesystem `path` is on, without a btrfs subvolume suffix.
pub(super) fn file_source(path: &Path) -> Option<String> {
    let out = Command::new("findmnt").args(["-n", "-v", "-o", "SOURCE", "-T"]).arg(path).output().ok()?;
    let source = String::from_utf8_lossy(&out.stdout).lines().next()?.trim().to_string();
    (out.status.success() && !source.is_empty()).then_some(source)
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
