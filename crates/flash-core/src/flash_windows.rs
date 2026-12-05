use std::fs;
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::Command;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

use crate::flash::{check_cancelled, compute_fraction, sanitize_volume_label};
use crate::inspect::compute_sha256;
use crate::types::{DriveInfo, FlashEvent, FlashJob, FlashPhase, ImageInfo};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const EIGHT_GIB: u64 = 8 * 1024 * 1024 * 1024;

pub(crate) fn dismount_drive_windows(drive: &DriveInfo) -> Result<(), String> {
    let disk_num = parse_disk_number(&drive.path)?;
    let script = format!("select disk {disk_num}\nclean\n");
    run_diskpart_script(&script)
}

pub(crate) fn flash_windows_uefi_windows(
    job: &FlashJob,
    image: &ImageInfo,
    drive: &DriveInfo,
    has_large_wim: bool,
    cancel: &AtomicBool,
    on_event: &mut impl FnMut(FlashEvent),
) -> Result<FlashEvent, String> {
    check_cancelled(cancel)?;
    let total = image.size_bytes;
    let disk_num = parse_disk_number(&drive.path)?;

    let dual_partition = if has_large_wim {
        if drive.size_bytes < EIGHT_GIB {
            return Err(
                "Drive must be at least 8 GiB for Windows ISOs containing install.wim larger than 4 GiB"
                    .to_string(),
            );
        }
        true
    } else {
        false
    };

    on_event(FlashEvent::status(
        FlashPhase::Preparing,
        None,
        0,
        total,
        0,
        "Preparing Windows UEFI USB layout...",
        "Підготовка структури завантажувального USB Windows UEFI...",
    ));

    on_event(FlashEvent::status(
        FlashPhase::Partitioning,
        None,
        0,
        total,
        0,
        if dual_partition {
            "Partitioning GPT disk (FAT32 boot + NTFS install)..."
        } else {
            "Partitioning GPT disk (FAT32 UEFI)..."
        },
        if dual_partition {
            "Розмітка диска GPT (FAT32 завантаження + NTFS дані)..."
        } else {
            "Розмітка диска GPT (FAT32 UEFI)..."
        },
    ));

    let diskpart_script =
        build_windows_diskpart_script(disk_num, dual_partition, job.custom_label.as_deref());

    on_event(FlashEvent::status(
        FlashPhase::Formatting,
        None,
        0,
        total,
        0,
        "Formatting target partitions...",
        "Форматування розділів носія...",
    ));
    run_diskpart_script(&diskpart_script)?;
    check_cancelled(cancel)?;

    on_event(FlashEvent::status(
        FlashPhase::Writing,
        Some(0.1),
        0,
        total,
        0,
        "Mounting ISO and copying Windows installer files...",
        "Монтування ISO та копіювання файлів інсталятора Windows...",
    ));
    copy_windows_iso_files(&job.image_path, disk_num, dual_partition)?;

    check_cancelled(cancel)?;
    on_event(FlashEvent::status(
        FlashPhase::Syncing,
        None,
        total,
        total,
        0,
        "Flushing filesystem buffers...",
        "Синхронізація файлових систем...",
    ));

    let sha256 = if job.verify {
        Some(hash_source_windows(&job.image_path, cancel, on_event)?)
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

fn hash_source_windows(
    image_path: &Path,
    cancel: &AtomicBool,
    on_event: &mut impl FnMut(FlashEvent),
) -> Result<String, String> {
    compute_sha256(image_path, cancel, |done, tot| {
        on_event(FlashEvent::status(
            FlashPhase::Verifying,
            Some(compute_fraction(done, tot)),
            done,
            tot,
            0,
            "Computing source image SHA-256...",
            "Обчислення контрольної суми SHA-256 образу...",
        ));
    })
}

fn build_windows_diskpart_script(
    disk_num: u32,
    dual_partition: bool,
    custom_label: Option<&str>,
) -> String {
    let fat_label = sanitize_volume_label(custom_label, 11, true);
    let ntfs_label = sanitize_volume_label(custom_label, 32, false);

    if dual_partition {
        format!(
            "select disk {disk_num}\n\
             clean\n\
             convert gpt\n\
             create partition primary size=1024\n\
             format fs=fat32 quick label=\"WBOOT\"\n\
             assign\n\
             create partition primary\n\
             format fs=ntfs quick label=\"{ntfs_label}\"\n\
             assign\n"
        )
    } else {
        format!(
            "select disk {disk_num}\n\
             clean\n\
             convert gpt\n\
             create partition primary\n\
             format fs=fat32 quick label=\"{fat_label}\"\n\
             assign\n"
        )
    }
}

fn copy_windows_iso_files(
    image_path: &Path,
    disk_num: u32,
    dual_partition: bool,
) -> Result<(), String> {
    let iso_escaped = image_path.to_string_lossy().replace('\'', "''");
    let copy_script = if dual_partition {
        format!(
            r#"
$ErrorActionPreference = 'Stop'
$img = Mount-DiskImage -ImagePath '{iso_escaped}' -PassThru
try {{
    $srcVol = $img | Get-Volume | Where-Object {{ $_.DriveLetter }} | Select-Object -First 1
    if (-not $srcVol) {{ throw 'Failed to resolve mounted ISO drive letter' }}
    $src = "$($srcVol.DriveLetter):"
    $parts = Get-Partition -DiskNumber {disk_num} | Where-Object {{ $_.DriveLetter }} | Sort-Object PartitionNumber
    if ($parts.Count -lt 2) {{ throw 'Expected 2 assigned partitions on target USB disk' }}
    $bootDst = "$($parts[0].DriveLetter):"
    $dataDst = "$($parts[1].DriveLetter):"

    foreach ($dir in @('efi', 'boot')) {{
        if (Test-Path "$src\$dir") {{
            & robocopy "$src\$dir" "$bootDst\$dir" /E /NFL /NDL /NJH /NJS | Out-Null
        }}
    }}
    foreach ($file in @('bootmgr', 'bootmgr.efi')) {{
        if (Test-Path "$src\$file") {{
            Copy-Item "$src\$file" "$bootDst\$file" -Force
        }}
    }}
    if (Test-Path "$src\sources\boot.wim") {{
        New-Item -ItemType Directory -Path "$bootDst\sources" -Force | Out-Null
        Copy-Item "$src\sources\boot.wim" "$bootDst\sources\boot.wim" -Force
    }}

    & robocopy "$src" "$dataDst" /E /NFL /NDL /NJH /NJS | Out-Null
    if ($LASTEXITCODE -ge 8) {{ throw "robocopy failed with exit code $LASTEXITCODE" }}
}} finally {{
    Dismount-DiskImage -ImagePath '{iso_escaped}' -ErrorAction SilentlyContinue | Out-Null
}}
"#
        )
    } else {
        format!(
            r#"
$ErrorActionPreference = 'Stop'
$img = Mount-DiskImage -ImagePath '{iso_escaped}' -PassThru
try {{
    $srcVol = $img | Get-Volume | Where-Object {{ $_.DriveLetter }} | Select-Object -First 1
    if (-not $srcVol) {{ throw 'Failed to resolve mounted ISO drive letter' }}
    $src = "$($srcVol.DriveLetter):"
    $part = Get-Partition -DiskNumber {disk_num} | Where-Object {{ $_.DriveLetter }} | Select-Object -First 1
    if (-not $part) {{ throw 'No assigned partition found on target USB disk' }}
    $dst = "$($part.DriveLetter):"

    & robocopy "$src" "$dst" /E /NFL /NDL /NJH /NJS | Out-Null
    if ($LASTEXITCODE -ge 8) {{ throw "robocopy failed with exit code $LASTEXITCODE" }}
}} finally {{
    Dismount-DiskImage -ImagePath '{iso_escaped}' -ErrorAction SilentlyContinue | Out-Null
}}
"#
        )
    };

    let out = Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", &copy_script])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("Failed invoking PowerShell copy script: {e}"))?;

    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(format!("Windows ISO copy failed: {}", stderr.trim()));
    }
    Ok(())
}

fn parse_disk_number(path: &Path) -> Result<u32, String> {
    let text = path.to_string_lossy();
    let lower = text.to_ascii_lowercase();
    let suffix = lower
        .strip_prefix(r"\\.\physicaldrive")
        .ok_or_else(|| format!("Invalid Windows physical drive path '{}'", path.display()))?;
    suffix
        .parse::<u32>()
        .map_err(|e| format!("Invalid Windows disk number in '{}': {e}", path.display()))
}

fn run_diskpart_script(script: &str) -> Result<(), String> {
    let script_path = std::env::temp_dir().join(format!(
        "glide-flash-diskpart-{}-{}.txt",
        std::process::id(),
        Instant::now().elapsed().as_nanos()
    ));
    fs::write(&script_path, script)
        .map_err(|e| format!("Failed to write temporary diskpart script: {e}"))?;

    let out = Command::new("diskpart.exe")
        .arg("/s")
        .arg(&script_path)
        .creation_flags(CREATE_NO_WINDOW)
        .output();
    let _ = fs::remove_file(&script_path);

    let out = out.map_err(|e| format!("Failed to invoke diskpart.exe: {e}"))?;
    if !out.status.success() {
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(format!(
            "diskpart failed: {} {}",
            stderr.trim(),
            stdout.trim()
        ));
    }
    Ok(())
}
