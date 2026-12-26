use std::fs::{self, File};
use std::io::Read;
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};

use sha2::{Digest, Sha256};

use crate::types::{DetectedImageKind, ImageInfo};

/// Maximum file size supported by `FAT32` (`2^32 - 1` bytes).
pub(crate) const FAT32_MAX_FILE_SIZE: u64 = 4_294_967_295;

/// Heuristic ISO size threshold (4.2 GiB) used when `install.wim` is detected via binary scan.
const LARGE_WIN_ISO_THRESHOLD: u64 = 4_509_715_660;

/// Maximum bytes scanned by the pure-Rust fallback signature scanner (16 MiB).
const FALLBACK_SCAN_LIMIT: u64 = 16 * 1024 * 1024;

/// Streaming chunk size (4 MiB) for hashing.
const HASH_CHUNK_SIZE: usize = 4 * 1024 * 1024;

#[derive(Debug, Default)]
pub(crate) struct ArchiveEntry {
    pub path: String,
    pub size: u64,
}

#[derive(Debug, Default)]
struct WindowsScanResult {
    is_windows: bool,
    has_install_wim: bool,
    max_file_size: u64,
    install_wim_size: Option<u64>,
}

/// Inspect an ISO or raw disk image to determine its type, size, and optional volume label.
pub fn inspect_image(path: &Path) -> Result<ImageInfo, String> {
    let meta = fs::metadata(path)
        .map_err(|e| format!("Failed to read image metadata '{}': {e}", path.display()))?;
    if !meta.is_file() {
        return Err(format!("Path '{}' is not a regular file", path.display()));
    }
    let size_bytes = meta.len();
    if size_bytes == 0 {
        return Err(format!("Image file '{}' is empty", path.display()));
    }

    let file_name = path
        .file_name()
        .map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned());

    let mut file = File::open(path)
        .map_err(|e| format!("Failed to open image '{}': {e}", path.display()))?;
    let header_len = usize::try_from(size_bytes.min(0x10000)).unwrap_or(0x10000);
    let mut header = vec![0u8; header_len];
    let n = read_up_to(&mut file, &mut header)
        .map_err(|e| format!("Failed to read image header '{}': {e}", path.display()))?;
    header.truncate(n);

    let has_mbr = header.len() >= 512 && header[510] == 0x55 && header[511] == 0xAA;
    let has_gpt = header.len() >= 520 && &header[512..520] == b"EFI PART";

    let (is_iso9660, is_udf, label_hint) = parse_iso_and_udf_descriptors(&header);
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();

    let is_iso_candidate = is_iso9660 || is_udf || ext == "iso";
    let win_scan = if is_iso_candidate {
        scan_windows_markers(path, size_bytes, is_udf)
    } else {
        WindowsScanResult::default()
    };

    let kind = if win_scan.is_windows {
        let has_large_wim = win_scan.install_wim_size.is_some_and(|s| s > FAT32_MAX_FILE_SIZE)
            || win_scan.max_file_size > FAT32_MAX_FILE_SIZE
            || (win_scan.has_install_wim
                && win_scan.install_wim_size.is_none()
                && size_bytes > LARGE_WIN_ISO_THRESHOLD);
        DetectedImageKind::WindowsInstaller { has_large_wim }
    } else if is_iso9660 && has_mbr {
        DetectedImageKind::LinuxHybridIso
    } else if is_iso9660 || is_udf {
        DetectedImageKind::UnknownIso
    } else if matches!(ext.as_str(), "img" | "raw" | "bin" | "dd") || has_mbr || has_gpt {
        DetectedImageKind::RawDiskImage
    } else if ext == "iso" {
        DetectedImageKind::UnknownIso
    } else {
        DetectedImageKind::RawDiskImage
    };

    Ok(ImageInfo {
        path: path.to_path_buf(),
        file_name,
        size_bytes,
        kind,
        label_hint,
    })
}

pub(crate) fn hex(digest: impl AsRef<[u8]>) -> String {
    use std::fmt::Write;
    digest.as_ref().iter().fold(String::new(), |mut out, byte| {
        let _ = write!(out, "{byte:02x}");
        out
    })
}

/// Compute the lowercase hex `SHA-256` digest of a file with progress callbacks and cancellation.
pub fn compute_sha256(
    path: &Path,
    cancel: &AtomicBool,
    mut on_progress: impl FnMut(u64, u64),
) -> Result<String, String> {
    let meta = fs::metadata(path)
        .map_err(|e| format!("Failed to read metadata for '{}': {e}", path.display()))?;
    let total = meta.len();

    let mut file = File::open(path)
        .map_err(|e| format!("Failed to open '{}' for hashing: {e}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; HASH_CHUNK_SIZE];
    let mut processed = 0u64;

    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err("SHA-256 calculation cancelled".to_string());
        }
        let n = file
            .read(&mut buf)
            .map_err(|e| format!("Failed reading '{}': {e}", path.display()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        processed = processed.saturating_add(n as u64);
        on_progress(processed, total);
    }

    if processed == 0 {
        on_progress(0, total);
    }

    Ok(hex(hasher.finalize()))
}

/// List archive entries via `7z l -slt` or `bsdtar -tvf` when available.
pub(crate) fn list_archive_entries(path: &Path) -> Option<Vec<ArchiveEntry>> {
    if let Some(entries) = list_with_7z(path)
        && !entries.is_empty()
    {
        return Some(entries);
    }
    if let Some(entries) = list_with_bsdtar(path)
        && !entries.is_empty()
    {
        return Some(entries);
    }
    None
}

fn read_up_to(file: &mut File, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut total = 0;
    while total < buf.len() {
        let n = file.read(&mut buf[total..])?;
        if n == 0 {
            break;
        }
        total += n;
    }
    Ok(total)
}

fn parse_iso_and_udf_descriptors(header: &[u8]) -> (bool, bool, Option<String>) {
    let mut is_iso9660 = false;
    let mut is_udf = false;
    let mut label_hint = None;

    let mut offset = 0x8000usize;
    while offset + 2048 <= header.len() {
        let sector = &header[offset..offset + 2048];
        let is_standard_cd001 = &sector[1..6] == b"CD001";
        let is_direct_cd001 = &sector[0..5] == b"CD001";

        if is_standard_cd001 || is_direct_cd001 {
            is_iso9660 = true;
            if (sector[0] == 0x01 || is_direct_cd001) && label_hint.is_none() {
                label_hint = extract_volume_label(&sector[0x28..0x48]);
            }
        }

        let tag1 = &sector[1..6];
        let tag0 = &sector[0..5];
        if matches!(tag1, b"BEA01" | b"NSR02" | b"NSR03")
            || matches!(tag0, b"BEA01" | b"NSR02" | b"NSR03")
        {
            is_udf = true;
        }

        offset += 2048;
    }

    (is_iso9660, is_udf, label_hint)
}

fn extract_volume_label(slice: &[u8]) -> Option<String> {
    let raw: String = slice
        .iter()
        .take_while(|&&b| b != 0)
        .filter(|&&b| (0x20..=0x7E).contains(&b))
        .map(|&b| b as char)
        .collect();
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn scan_windows_markers(path: &Path, size_bytes: u64, is_udf: bool) -> WindowsScanResult {
    if let Some(entries) = list_with_7z(path).filter(|entries| !entries.is_empty()) {
        return analyze_archive_entries(&entries);
    }
    if let Some(entries) = list_with_bsdtar(path).filter(|entries| !entries.is_empty()) {
        let res = analyze_archive_entries(&entries);
        if res.is_windows || !is_udf {
            return res;
        }
    }

    scan_binary_fallback(path, size_bytes)
}

fn analyze_archive_entries(entries: &[ArchiveEntry]) -> WindowsScanResult {
    let mut result = WindowsScanResult::default();
    let mut has_install_esd_or_swm = false;
    let mut has_bootmgr_efi = false;
    let mut has_boot_wim = false;

    for entry in entries {
        result.max_file_size = result.max_file_size.max(entry.size);
        let norm = entry
            .path
            .replace('\\', "/")
            .trim_start_matches("./")
            .trim_start_matches('/')
            .to_ascii_lowercase();

        if norm == "sources/install.wim" || norm.ends_with("/sources/install.wim") {
            result.has_install_wim = true;
            result.install_wim_size = Some(
                result
                    .install_wim_size
                    .map_or(entry.size, |prev| prev.max(entry.size)),
            );
        } else if norm == "sources/install.esd"
            || norm == "sources/install.swm"
            || norm.ends_with("/sources/install.esd")
            || norm.ends_with("/sources/install.swm")
        {
            has_install_esd_or_swm = true;
        } else if norm == "bootmgr.efi" {
            has_bootmgr_efi = true;
        } else if norm == "sources/boot.wim" || norm.ends_with("/sources/boot.wim") {
            has_boot_wim = true;
        }
    }

    result.is_windows =
        result.has_install_wim || has_install_esd_or_swm || (has_bootmgr_efi && has_boot_wim);
    result
}

fn scan_binary_fallback(path: &Path, size_bytes: u64) -> WindowsScanResult {
    let mut result = WindowsScanResult::default();
    let Ok(mut file) = File::open(path) else {
        return result;
    };

    let limit = size_bytes.min(FALLBACK_SCAN_LIMIT);
    let mut scanned = 0u64;
    let mut overlap = Vec::new();
    let mut chunk = vec![0u8; 1024 * 1024];

    let mut has_install_esd = false;
    let mut has_bootmgr_efi = false;
    let mut has_boot_wim = false;

    while scanned < limit {
        let to_read = usize::try_from((limit - scanned).min(chunk.len() as u64)).unwrap_or(0);
        if to_read == 0 {
            break;
        }
        let Ok(n) = file.read(&mut chunk[..to_read]) else {
            break;
        };
        if n == 0 {
            break;
        }
        scanned += n as u64;

        let mut window = Vec::with_capacity(overlap.len() + n);
        window.extend_from_slice(&overlap);
        window.extend_from_slice(&chunk[..n]);

        if contains_marker(&window, b"sources/install.wim")
            || contains_marker(&window, b"sources\\install.wim")
            || contains_marker(&window, b"install.wim")
        {
            result.has_install_wim = true;
        }
        if contains_marker(&window, b"sources/install.esd")
            || contains_marker(&window, b"sources\\install.esd")
            || contains_marker(&window, b"install.esd")
        {
            has_install_esd = true;
        }
        if contains_marker(&window, b"bootmgr.efi") {
            has_bootmgr_efi = true;
        }
        if contains_marker(&window, b"boot.wim") {
            has_boot_wim = true;
        }

        if result.has_install_wim || (has_install_esd && has_bootmgr_efi) {
            break;
        }

        let keep = window.len().min(64);
        overlap.clear();
        overlap.extend_from_slice(&window[window.len() - keep..]);
    }

    result.is_windows = result.has_install_wim || has_install_esd || (has_bootmgr_efi && has_boot_wim);
    result
}

/// Check for case-insensitive ASCII and UTF-16LE/UTF-16BE occurrences of an ASCII needle.
fn contains_marker(haystack: &[u8], needle_lower_ascii: &[u8]) -> bool {
    if haystack.len() < needle_lower_ascii.len() || needle_lower_ascii.is_empty() {
        return false;
    }

    // ASCII case-insensitive scan
    let first = needle_lower_ascii[0];
    let max_ascii = haystack.len() - needle_lower_ascii.len();
    for i in 0..=max_ascii {
        if haystack[i].to_ascii_lowercase() == first
            && haystack[i..i + needle_lower_ascii.len()]
                .iter()
                .zip(needle_lower_ascii)
                .all(|(h, n)| h.to_ascii_lowercase() == *n)
        {
            return true;
        }
    }

    // UTF-16LE / UTF-16BE scan (used in UDF and Joliet directory entries)
    let utf16_len = needle_lower_ascii.len() * 2;
    if haystack.len() < utf16_len {
        return false;
    }
    let max_u16 = haystack.len() - utf16_len;
    for i in 0..=max_u16 {
        let le_match = haystack[i].to_ascii_lowercase() == first
            && haystack[i + 1] == 0
            && needle_lower_ascii.iter().enumerate().all(|(k, n)| {
                haystack[i + k * 2].to_ascii_lowercase() == *n && haystack[i + k * 2 + 1] == 0
            });
        if le_match {
            return true;
        }
        let be_match = haystack[i] == 0
            && haystack[i + 1].to_ascii_lowercase() == first
            && needle_lower_ascii.iter().enumerate().all(|(k, n)| {
                haystack[i + k * 2] == 0 && haystack[i + k * 2 + 1].to_ascii_lowercase() == *n
            });
        if be_match {
            return true;
        }
    }

    false
}

fn list_with_7z(path: &Path) -> Option<Vec<ArchiveEntry>> {
    let mut cmd = Command::new("7z");
    cmd.args(["l", "-slt"]).arg(path);
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let output = cmd.output().ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let mut entries = Vec::new();
    let mut in_entries = false;
    let mut cur_path: Option<String> = None;
    let mut cur_size = 0u64;

    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed == "----------" {
            in_entries = true;
            continue;
        }
        if !in_entries {
            continue;
        }
        if trimmed.is_empty() {
            if let Some(p) = cur_path.take() {
                entries.push(ArchiveEntry {
                    path: p,
                    size: cur_size,
                });
            }
            cur_size = 0;
            continue;
        }
        if let Some(val) = trimmed.strip_prefix("Path = ") {
            cur_path = Some(val.to_string());
        } else if let Some(val) = trimmed.strip_prefix("Size = ") {
            cur_size = val.trim().parse::<u64>().unwrap_or(0);
        }
    }
    if let Some(p) = cur_path {
        entries.push(ArchiveEntry {
            path: p,
            size: cur_size,
        });
    }

    Some(entries)
}

fn list_with_bsdtar(path: &Path) -> Option<Vec<ArchiveEntry>> {
    let mut cmd = Command::new("bsdtar");
    cmd.args(["-tvf"]).arg(path);
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let output = cmd.output().ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let mut entries = Vec::new();

    for line in text.lines() {
        // Format: -r--r--r--  1 0 0 4912345678 Oct 10  2024 sources/install.wim
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() < 9 {
            continue;
        }
        let size = parts[4].parse::<u64>().unwrap_or(0);
        let entry_path = parts[8..].join(" ");
        entries.push(ArchiveEntry {
            path: entry_path,
            size,
        });
    }

    Some(entries)
}
