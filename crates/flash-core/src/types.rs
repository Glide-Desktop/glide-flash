use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FlashMode {
    Auto,
    LinuxRaw,
    WindowsUefi,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DetectedImageKind {
    WindowsInstaller { has_large_wim: bool },
    LinuxHybridIso,
    RawDiskImage,
    UnknownIso,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImageInfo {
    pub path: PathBuf,
    pub file_name: String,
    pub size_bytes: u64,
    pub kind: DetectedImageKind,
    pub label_hint: Option<String>,
}

impl ImageInfo {
    #[must_use]
    pub fn effective_mode(&self, requested: FlashMode) -> FlashMode {
        match requested {
            FlashMode::Auto => match self.kind {
                DetectedImageKind::WindowsInstaller { .. } => FlashMode::WindowsUefi,
                DetectedImageKind::LinuxHybridIso
                | DetectedImageKind::RawDiskImage
                | DetectedImageKind::UnknownIso => FlashMode::LinuxRaw,
            },
            other => other,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DrivePartition {
    pub name: String,
    pub path: PathBuf,
    pub size_bytes: u64,
    pub fstype: Option<String>,
    pub label: Option<String>,
    pub mountpoint: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DriveInfo {
    pub id: String,
    pub path: PathBuf,
    pub model: String,
    pub vendor: String,
    pub serial: Option<String>,
    pub size_bytes: u64,
    pub transport: String,
    pub removable: bool,
    pub read_only: bool,
    pub is_system: bool,
    pub partitions: Vec<DrivePartition>,
}

impl DriveInfo {
    #[must_use]
    pub fn display_name(&self) -> String {
        let vendor = self.vendor.trim();
        let model = self.model.trim();
        match (vendor.is_empty(), model.is_empty()) {
            (false, false) => {
                if model
                    .to_ascii_lowercase()
                    .starts_with(&vendor.to_ascii_lowercase())
                {
                    model.to_string()
                } else {
                    format!("{vendor} {model}")
                }
            }
            (true, false) => model.to_string(),
            (false, true) => vendor.to_string(),
            (true, true) => {
                if self.id.is_empty() {
                    self.path.display().to_string()
                } else {
                    self.id.clone()
                }
            }
        }
    }

    #[must_use]
    pub fn identity(&self) -> DriveIdentity {
        DriveIdentity { model: self.model.clone(), serial: self.serial.clone(), size_bytes: self.size_bytes }
    }

    #[must_use]
    pub fn is_mounted(&self) -> bool {
        self.partitions
            .iter()
            .any(|p| p.mountpoint.as_deref().is_some_and(|m| !m.is_empty()))
    }
}

/// What tells one physical drive from another that later takes the same `/dev/sdX` name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DriveIdentity {
    pub model: String,
    pub serial: Option<String>,
    pub size_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlashJob {
    pub image_path: PathBuf,
    pub target_drive: PathBuf,
    /// The drive the user confirmed; `None` only for a plain file target.
    pub target_identity: Option<DriveIdentity>,
    pub mode: FlashMode,
    pub verify: bool,
    pub custom_label: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FlashPhase {
    Preparing,
    Unmounting,
    Partitioning,
    Formatting,
    Writing,
    Syncing,
    Verifying,
    Completed,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FlashEvent {
    pub phase: FlashPhase,
    pub fraction: Option<f32>,
    pub bytes_processed: u64,
    pub bytes_total: u64,
    pub speed_bps: u64,
    pub message_en: String,
    pub message_uk: String,
    pub sha256: Option<String>,
}

impl FlashEvent {
    pub(crate) fn status(
        phase: FlashPhase,
        fraction: Option<f32>,
        bytes_processed: u64,
        bytes_total: u64,
        speed_bps: u64,
        message_en: impl Into<String>,
        message_uk: impl Into<String>,
    ) -> Self {
        Self {
            phase,
            fraction,
            bytes_processed,
            bytes_total,
            speed_bps,
            message_en: message_en.into(),
            message_uk: message_uk.into(),
            sha256: None,
        }
    }

    pub(crate) fn failed(message_en: impl Into<String>, message_uk: impl Into<String>) -> Self {
        Self {
            phase: FlashPhase::Failed,
            fraction: None,
            bytes_processed: 0,
            bytes_total: 0,
            speed_bps: 0,
            message_en: message_en.into(),
            message_uk: message_uk.into(),
            sha256: None,
        }
    }
}

/// Format a byte count into a human-readable binary unit string (`B`, `KiB`, `MiB`, `GiB`, `TiB`).
#[must_use]
pub fn format_bytes(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = KIB * 1024.0;
    const GIB: f64 = MIB * 1024.0;
    const TIB: f64 = GIB * 1024.0;

    let b = bytes as f64;
    if bytes < 1024 {
        format!("{bytes} B")
    } else if b < MIB {
        format!("{:.1} KiB", b / KIB)
    } else if b < GIB {
        format!("{:.1} MiB", b / MIB)
    } else if b < TIB {
        format!("{:.2} GiB", b / GIB)
    } else {
        format!("{:.2} TiB", b / TIB)
    }
}
