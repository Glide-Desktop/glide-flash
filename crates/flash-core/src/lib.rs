//! Cross-platform USB drive discovery, OS image inspection, `SHA-256` hashing,
//! and image flashing engine for Linux and Windows.

mod drives;
mod flash;
#[cfg(target_os = "linux")]
mod flash_linux;
#[cfg(target_os = "windows")]
mod flash_windows;
mod inspect;
mod types;

pub use drives::list_drives;
pub use flash::{execute_flash, run_worker_cli};
pub use inspect::{compute_sha256, inspect_image};
pub use types::{
    DetectedImageKind, DriveIdentity, DriveInfo, DrivePartition, FlashEvent, FlashJob, FlashMode, FlashPhase,
    ImageInfo, format_bytes,
};

#[cfg(test)]
mod tests {
    use std::fs::{self, File};
    use std::io::Write;
    use std::path::Path;
    use std::sync::atomic::{AtomicBool, Ordering};

    use sha2::{Digest, Sha256};
    use tempfile::tempdir;

    use super::*;
    use crate::flash::run_worker;

    fn create_synthetic_iso(
        path: &Path,
        label: &str,
        with_mbr: bool,
        extra_payload: &[u8],
    ) {
        let mut data = vec![0u8; 0x9000 + extra_payload.len()];
        if with_mbr {
            data[510] = 0x55;
            data[511] = 0xAA;
        }
        // Standard ISO9660 Primary Volume Descriptor at sector 16 (offset 0x8000)
        data[0x8000] = 0x01;
        data[0x8001..0x8006].copy_from_slice(b"CD001");
        data[0x8006] = 0x01;
        let label_bytes = label.as_bytes();
        let copy_len = label_bytes.len().min(32);
        data[0x8028..0x8028 + copy_len].copy_from_slice(&label_bytes[..copy_len]);
        for byte in &mut data[0x8028 + copy_len..0x8048] {
            *byte = b' ';
        }
        if !extra_payload.is_empty() {
            data[0x9000..0x9000 + extra_payload.len()].copy_from_slice(extra_payload);
        }
        fs::write(path, &data).expect("write synthetic iso");
    }

    #[test]
    fn inspect_detects_linux_hybrid_iso_and_label() {
        let dir = tempdir().expect("tempdir");
        let iso_path = dir.path().join("archlinux-2026.iso");
        create_synthetic_iso(&iso_path, "ARCH_202611", true, b"isolinux/vmlinuz");

        let info = inspect_image(&iso_path).expect("inspect linux hybrid iso");
        assert_eq!(info.file_name, "archlinux-2026.iso");
        assert_eq!(info.kind, DetectedImageKind::LinuxHybridIso);
        assert_eq!(info.label_hint.as_deref(), Some("ARCH_202611"));
        assert_eq!(info.effective_mode(FlashMode::Auto), FlashMode::LinuxRaw);
        assert_eq!(
            info.effective_mode(FlashMode::WindowsUefi),
            FlashMode::WindowsUefi
        );
    }

    #[test]
    fn inspect_detects_windows_installer_iso() {
        let dir = tempdir().expect("tempdir");
        let iso_path = dir.path().join("Win11_24H2_English_x64.iso");
        create_synthetic_iso(
            &iso_path,
            "CCCOMA_X64FRE_EN-US_DV9",
            false,
            b"\0\0sources/install.wim\0\0bootmgr.efi\0\0efi/boot/bootx64.efi\0",
        );

        let info = inspect_image(&iso_path).expect("inspect windows iso");
        assert_eq!(
            info.kind,
            DetectedImageKind::WindowsInstaller {
                has_large_wim: false
            }
        );
        assert_eq!(info.label_hint.as_deref(), Some("CCCOMA_X64FRE_EN-US_DV9"));
        assert_eq!(info.effective_mode(FlashMode::Auto), FlashMode::WindowsUefi);
        assert_eq!(
            info.effective_mode(FlashMode::LinuxRaw),
            FlashMode::LinuxRaw
        );
    }

    #[test]
    fn a_boot_loader_name_alone_does_not_make_an_iso_a_windows_installer() {
        let dir = tempdir().expect("tempdir");
        let iso_path = dir.path().join("rescue.iso");
        create_synthetic_iso(&iso_path, "RESCUE", true, b"\0chainloader /bootmgr.efi\0");
        let info = inspect_image(&iso_path).expect("inspect rescue iso");
        assert_eq!(info.kind, DetectedImageKind::LinuxHybridIso);

        let source = dir.path().join("grub.cfg");
        fs::write(&source, "bootmgr.efi boot.wim sources/install.wim").expect("write config");
        let listed = dir.path().join("listed.iso");
        let Ok(made) = std::process::Command::new("bsdtar")
            .args(["--format=iso9660", "-cf"])
            .arg(&listed)
            .arg("-C")
            .arg(dir.path())
            .arg("grub.cfg")
            .status()
        else {
            return;
        };
        assert!(made.success());
        let info = inspect_image(&listed).expect("inspect listed iso");
        assert_eq!(info.kind, DetectedImageKind::UnknownIso);
    }

    #[test]
    fn inspect_detects_unknown_iso_without_mbr_or_windows_markers() {
        let dir = tempdir().expect("tempdir");
        let iso_path = dir.path().join("data_archive.iso");
        create_synthetic_iso(&iso_path, "DATA_DISC", false, b"readme.txt");

        let info = inspect_image(&iso_path).expect("inspect unknown iso");
        assert_eq!(info.kind, DetectedImageKind::UnknownIso);
        assert_eq!(info.label_hint.as_deref(), Some("DATA_DISC"));
        assert_eq!(info.effective_mode(FlashMode::Auto), FlashMode::LinuxRaw);
    }

    #[test]
    fn inspect_detects_raw_disk_image() {
        let dir = tempdir().expect("tempdir");
        let img_path = dir.path().join("raspberry-pi.img");
        let mut data = vec![0u8; 4096];
        data[510] = 0x55;
        data[511] = 0xAA;
        data[512..520].copy_from_slice(b"EFI PART");
        fs::write(&img_path, &data).expect("write raw img");

        let info = inspect_image(&img_path).expect("inspect raw disk image");
        assert_eq!(info.kind, DetectedImageKind::RawDiskImage);
        assert_eq!(info.size_bytes, 4096);
        assert_eq!(info.effective_mode(FlashMode::Auto), FlashMode::LinuxRaw);
    }

    #[test]
    fn compute_sha256_matches_expected_and_supports_cancel() {
        let dir = tempdir().expect("tempdir");
        let file_path = dir.path().join("sample.bin");
        let payload = vec![0x5Au8; 64 * 1024];
        fs::write(&file_path, &payload).expect("write sample");

        let expected = crate::inspect::hex(Sha256::digest(&payload));
        let cancel = AtomicBool::new(false);
        let mut last_progress = (0u64, 0u64);
        let digest = compute_sha256(&file_path, &cancel, |done, total| {
            last_progress = (done, total);
        })
        .expect("compute sha256");

        assert_eq!(digest, expected);
        assert_eq!(last_progress, (payload.len() as u64, payload.len() as u64));

        cancel.store(true, Ordering::Relaxed);
        let err = compute_sha256(&file_path, &cancel, |_, _| {}).expect_err("must cancel");
        assert!(err.to_lowercase().contains("cancel"));
    }

    #[test]
    fn execute_flash_raw_writes_verifies_and_emits_events() {
        let dir = tempdir().expect("tempdir");
        let src_path = dir.path().join("os-image.img");
        let dst_path = dir.path().join("target-usb.img");

        // Build a 1.5 MiB test image with deterministic pattern and MBR signature.
        let mut payload = vec![0u8; 1_572_864];
        for (idx, b) in payload.iter_mut().enumerate() {
            *b = (idx.wrapping_mul(31) & 0xFF) as u8;
        }
        payload[510] = 0x55;
        payload[511] = 0xAA;
        fs::write(&src_path, &payload).expect("write source image");
        // Pre-create destination file with garbage to verify overwrite.
        fs::write(&dst_path, vec![0xFFu8; payload.len() + 4096]).expect("write target file");

        let expected_sha = crate::inspect::hex(Sha256::digest(&payload));
        let job = FlashJob {
            image_path: src_path,
            target_drive: dst_path.clone(),
            target_identity: None,
            mode: FlashMode::LinuxRaw,
            verify: true,
            custom_label: None,
        };
        let cancel = AtomicBool::new(false);
        let mut events = Vec::new();

        let final_event = execute_flash(&job, &cancel, |ev| events.push(ev))
            .expect("raw flash with verify should succeed");

        assert_eq!(final_event.phase, FlashPhase::Completed);
        assert_eq!(final_event.sha256.as_deref(), Some(expected_sha.as_str()));
        assert_eq!(final_event.bytes_processed, payload.len() as u64);
        assert_eq!(final_event.bytes_total, payload.len() as u64);
        assert!(events.iter().any(|e| e.phase == FlashPhase::Preparing));
        assert!(events.iter().any(|e| e.phase == FlashPhase::Writing));
        assert!(events.iter().any(|e| e.phase == FlashPhase::Syncing));
        assert!(events.iter().any(|e| e.phase == FlashPhase::Verifying));
        assert_eq!(
            events.last().map(|e| e.phase),
            Some(FlashPhase::Completed)
        );

        let written = fs::read(&dst_path).expect("read written target");
        assert_eq!(&written[..payload.len()], &payload[..]);
        let written_sha = crate::inspect::hex(Sha256::digest(&written[..payload.len()]));
        assert_eq!(written_sha, expected_sha);
    }

    #[test]
    fn a_write_without_verification_reports_no_verified_hash() {
        let dir = tempdir().expect("tempdir");
        let src_path = dir.path().join("os-image.img");
        fs::write(&src_path, vec![3u8; 4096]).expect("write source image");
        let job = FlashJob {
            image_path: src_path,
            target_drive: dir.path().join("target-usb.img"),
            target_identity: None,
            mode: FlashMode::LinuxRaw,
            verify: false,
            custom_label: None,
        };
        let done = execute_flash(&job, &AtomicBool::new(false), |_| {}).expect("raw flash");
        assert_eq!(done.sha256, None);
    }

    #[test]
    fn execute_flash_aborts_cleanly_when_cancelled() {
        let dir = tempdir().expect("tempdir");
        let src_path = dir.path().join("cancel-src.img");
        let dst_path = dir.path().join("cancel-dst.img");

        let mut f = File::create(&src_path).expect("create src");
        f.write_all(&vec![0xAAu8; 5 * 1024 * 1024])
            .expect("write 5 MiB");
        f.flush().expect("flush");

        let job = FlashJob {
            image_path: src_path,
            target_drive: dst_path,
            target_identity: None,
            mode: FlashMode::LinuxRaw,
            verify: true,
            custom_label: None,
        };
        let cancel = AtomicBool::new(true);
        let mut saw_failed = false;
        let err = execute_flash(&job, &cancel, |ev| {
            if ev.phase == FlashPhase::Failed {
                saw_failed = true;
            }
        })
        .expect_err("cancelled flash must return Err");

        assert!(err.to_lowercase().contains("cancel"));
        assert!(saw_failed);
    }

    #[test]
    fn safety_guard_rejects_system_and_special_paths() {
        let dir = tempdir().expect("tempdir");
        let src_path = dir.path().join("tiny.img");
        fs::write(&src_path, vec![0x42u8; 4096]).expect("write tiny img");

        let cancel = AtomicBool::new(false);
        for bad_target in ["/", "/boot", "/home", "/dev/null", "/dev/zero", ""] {
            let job = FlashJob {
                image_path: src_path.clone(),
                target_drive: bad_target.into(),
                target_identity: None,
                mode: FlashMode::LinuxRaw,
                verify: false,
                custom_label: None,
            };
            let res = execute_flash(&job, &cancel, |_| {});
            assert!(
                res.is_err(),
                "safety guard must reject target path '{bad_target}'"
            );
        }
    }

    #[test]
    fn drive_info_helpers_and_format_bytes() {
        let drive = DriveInfo {
            id: "sda".to_string(),
            path: "/dev/sda".into(),
            model: "SanDisk Ultra USB 3.0".to_string(),
            vendor: "SanDisk".to_string(),
            serial: Some("12345".to_string()),
            size_bytes: 32_000_000_000,
            transport: "usb".to_string(),
            removable: true,
            read_only: false,
            is_system: false,
            partitions: vec![DrivePartition {
                name: "sda1".to_string(),
                path: "/dev/sda1".into(),
                size_bytes: 31_999_000_000,
                fstype: Some("vfat".to_string()),
                label: Some("USB".to_string()),
                mountpoint: Some("/run/media/user/USB".to_string()),
            }],
        };

        assert_eq!(drive.display_name(), "SanDisk Ultra USB 3.0");
        assert!(drive.is_mounted());

        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(1024), "1.0 KiB");
        assert_eq!(format_bytes(4 * 1024 * 1024), "4.0 MiB");
        assert_eq!(format_bytes(2 * 1024 * 1024 * 1024), "2.00 GiB");
    }

    #[test]
    fn inspect_detects_udf_windows_iso_with_utf16_markers() {
        let dir = tempdir().expect("tempdir");
        let iso_path = dir.path().join("win10-udf.iso");
        let mut data = vec![0u8; 0xA000];
        // UDF recognition descriptors at 0x8000 and 0x8800
        data[0x8001..0x8006].copy_from_slice(b"BEA01");
        data[0x8801..0x8806].copy_from_slice(b"NSR02");
        // UTF-16LE encoded "install.wim"
        let utf16_marker: Vec<u8> = "install.wim"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        data[0x9200..0x9200 + utf16_marker.len()].copy_from_slice(&utf16_marker);
        fs::write(&iso_path, &data).expect("write udf iso");

        let info = inspect_image(&iso_path).expect("inspect udf windows iso");
        assert_eq!(
            info.kind,
            DetectedImageKind::WindowsInstaller {
                has_large_wim: false
            }
        );
        assert_eq!(info.effective_mode(FlashMode::Auto), FlashMode::WindowsUefi);
    }

    #[test]
    fn list_drives_returns_consistent_results_on_host() {
        let removable_only = list_drives(false).expect("list removable drives");
        for drive in &removable_only {
            assert!(
                !drive.is_system,
                "default drive list must never include system drives: {drive:?}"
            );
        }
        let all_drives = list_drives(true).expect("list all drives");
        assert!(all_drives.len() >= removable_only.len());
    }

    #[test]
    fn device_boundary_helper_avoids_prefix_collisions() {
        use crate::drives::is_same_or_partition_of;

        assert!(is_same_or_partition_of("/dev/sda", "/dev/sda"));
        assert!(is_same_or_partition_of("/dev/sda1", "/dev/sda"));
        assert!(is_same_or_partition_of("/dev/sda12", "/dev/sda"));
        assert!(!is_same_or_partition_of("/dev/sdaa", "/dev/sda"));
        assert!(!is_same_or_partition_of("/dev/sdaa1", "/dev/sda"));
        assert!(!is_same_or_partition_of("/dev/sdb1", "/dev/sda"));

        assert!(is_same_or_partition_of("/dev/nvme0n1", "/dev/nvme0n1"));
        assert!(is_same_or_partition_of("/dev/nvme0n1p1", "/dev/nvme0n1"));
        assert!(is_same_or_partition_of("/dev/nvme0n1p10", "/dev/nvme0n1"));
        assert!(!is_same_or_partition_of("/dev/nvme0n10", "/dev/nvme0n1"));
        assert!(!is_same_or_partition_of("/dev/nvme0n10p1", "/dev/nvme0n1"));
        assert!(!is_same_or_partition_of("/dev/nvme0n1p", "/dev/nvme0n1"));

        assert!(is_same_or_partition_of("/dev/mmcblk0p1", "/dev/mmcblk0"));
        assert!(!is_same_or_partition_of("/dev/mmcblk01", "/dev/mmcblk0"));
    }

    #[test]
    fn sector_alignment_and_unaligned_raw_tail_write_verify() {
        use crate::flash::{SECTOR_ALIGN_BYTES, align_up};

        assert_eq!(align_up(0, SECTOR_ALIGN_BYTES), 0);
        assert_eq!(align_up(1, SECTOR_ALIGN_BYTES), 4096);
        assert_eq!(align_up(512, SECTOR_ALIGN_BYTES), 4096);
        assert_eq!(align_up(4096, SECTOR_ALIGN_BYTES), 4096);
        assert_eq!(align_up(4097, SECTOR_ALIGN_BYTES), 8192);
        assert_eq!(align_up(5003, SECTOR_ALIGN_BYTES), 8192);

        // Flash an unaligned 5003-byte raw image and verify exact byte count + SHA-256.
        let dir = tempdir().expect("tempdir");
        let src_path = dir.path().join("unaligned-tail.img");
        let dst_path = dir.path().join("unaligned-dst.img");
        let payload: Vec<u8> = (0..5003u32).map(|i| ((i * 17 + 3) & 0xFF) as u8).collect();
        fs::write(&src_path, &payload).expect("write unaligned source");

        let expected_sha = crate::inspect::hex(Sha256::digest(&payload));
        let job = FlashJob {
            image_path: src_path,
            target_drive: dst_path.clone(),
            target_identity: None,
            mode: FlashMode::LinuxRaw,
            verify: true,
            custom_label: None,
        };
        let cancel = AtomicBool::new(false);
        let done = execute_flash(&job, &cancel, |_| {}).expect("flash unaligned image");

        assert_eq!(done.phase, FlashPhase::Completed);
        assert_eq!(done.bytes_processed, 5003);
        assert_eq!(done.bytes_total, 5003);
        assert_eq!(done.sha256.as_deref(), Some(expected_sha.as_str()));
        assert_eq!(fs::read(&dst_path).expect("read dst"), payload);
    }

    #[test]
    fn run_worker_cli_handles_valid_and_invalid_json() {
        assert_eq!(run_worker("{not valid json", &AtomicBool::new(false)), 1);

        let dir = tempdir().expect("tempdir");
        let src_path = dir.path().join("worker-src.img");
        let dst_path = dir.path().join("worker-dst.img");
        fs::write(&src_path, vec![0x33u8; 8192]).expect("write src");

        let job = FlashJob {
            image_path: src_path,
            target_drive: dst_path.clone(),
            target_identity: None,
            mode: FlashMode::LinuxRaw,
            verify: true,
            custom_label: None,
        };
        let json = serde_json::to_string(&job).expect("serialize job");
        assert_eq!(run_worker(&json, &AtomicBool::new(false)), 0);
        assert_eq!(fs::read(&dst_path).expect("read dst").len(), 8192);
    }
}
