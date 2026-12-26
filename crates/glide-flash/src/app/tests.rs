use super::*;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use flash_core::{DetectedImageKind, DrivePartition, FlashPhase};
use glide_sdk::app::Event;
use glide_sdk::overlay::Answer;

fn harness() -> glide_sdk::Harness<App> {
    glide_sdk::Harness::<App>::new(crate::APP_ID, glide_sdk::Look::default(), iced::Size::new(1040.0, 660.0))
}

fn inspected(h: &mut glide_sdk::Harness<App>, image: ImageInfo) {
    let request = h.app().image_request;
    h.message(Message::ImageInspected(request, Ok(image)));
}

fn sample_usb(id: &str, size_gib: u64, read_only: bool, is_system: bool) -> DriveInfo {
    DriveInfo {
        id: id.to_string(),
        path: PathBuf::from(format!("/dev/{id}")),
        model: "Extreme Pro".to_string(),
        vendor: "SanDisk".to_string(),
        serial: Some("123456".to_string()),
        size_bytes: size_gib * 1024 * 1024 * 1024,
        transport: "usb".to_string(),
        removable: !is_system,
        read_only,
        is_system,
        partitions: vec![DrivePartition {
            name: format!("{id}1"),
            path: PathBuf::from(format!("/dev/{id}1")),
            size_bytes: size_gib * 1024 * 1024 * 1024,
            fstype: Some("vfat".to_string()),
            label: Some("USB".to_string()),
            mountpoint: None,
        }],
    }
}

fn sample_linux_image() -> ImageInfo {
    ImageInfo {
        path: PathBuf::from("/tmp/archlinux.iso"),
        file_name: "archlinux.iso".to_string(),
        size_bytes: 1_200_000_000,
        kind: DetectedImageKind::LinuxHybridIso,
        label_hint: Some("ARCH_2026".to_string()),
    }
}

fn sample_windows_image() -> ImageInfo {
    ImageInfo {
        path: PathBuf::from("/tmp/Win11_24H2.iso"),
        file_name: "Win11_24H2.iso".to_string(),
        size_bytes: 6_500_000_000,
        kind: DetectedImageKind::WindowsInstaller { has_large_wim: true },
        label_hint: Some("CCCOMA_X64FRE".to_string()),
    }
}

#[test]
fn inspecting_image_and_switching_modes_updates_effective_mode_and_label() {
    let mut h = harness();
    inspected(&mut h, sample_windows_image());
    assert_eq!(h.app().effective_mode(), FlashMode::WindowsUefi);
    assert_eq!(h.app().custom_label, "CCCOMA_X64FRE");

    h.message(Message::SetMode(FlashMode::LinuxRaw));
    assert_eq!(h.app().effective_mode(), FlashMode::LinuxRaw);

    h.message(Message::SetMode(FlashMode::Auto));
    inspected(&mut h, sample_linux_image());
    assert_eq!(h.app().effective_mode(), FlashMode::LinuxRaw);
}

#[test]
fn drive_validation_blocks_system_readonly_and_undersized_drives() {
    let mut h = harness();
    inspected(&mut h, sample_windows_image());
    h.message(Message::DrivesLoaded(Ok(vec![
        sample_usb("sda", 512, false, true),
        sample_usb("sdb", 4, false, false),
        sample_usb("sdc", 32, true, false),
        sample_usb("sdd", 32, false, false),
    ])));

    // System disk cannot be selected
    h.message(Message::SelectDrive("sda".to_string()));
    assert_ne!(h.app().selected_drive.as_deref(), Some("sda"));

    // Undersized USB is selectable for inspection, but flashing is blocked
    h.message(Message::SelectDrive("sdb".to_string()));
    assert_eq!(h.app().selected_drive.as_deref(), Some("sdb"));
    assert!(!h.app().can_flash());
    assert_eq!(h.app().drive_block_reason(&h.app().drives[1]), Some(DriveBlockReason::TooSmall));

    // Read-only USB blocks flashing
    h.message(Message::SelectDrive("sdc".to_string()));
    assert!(!h.app().can_flash());
    assert_eq!(h.app().drive_block_reason(&h.app().drives[2]), Some(DriveBlockReason::ReadOnly));

    // Valid 32 GiB USB allows flashing and builds a Windows UEFI job
    h.message(Message::SelectDrive("sdd".to_string()));
    assert!(h.app().can_flash());
    let job = h.app().build_flash_job().expect("valid job");
    assert_eq!(job.target_drive, PathBuf::from("/dev/sdd"));
    assert_eq!(job.custom_label.as_deref(), Some("CCCOMA_X64FRE"));
}

#[test]
fn request_flash_opens_confirmation_dialog_and_dismissal_stays_idle() {
    let mut h = harness();
    inspected(&mut h, sample_linux_image());
    h.message(Message::DrivesLoaded(Ok(vec![sample_usb("sdb", 16, false, false)])));
    assert_eq!(h.app().selected_drive.as_deref(), Some("sdb"), "single eligible drive auto-selects");

    h.message(Message::RequestFlash);
    assert!(h.shell().has_dialog());
    assert!(h.app().pending_flash_job.is_some());

    h.send(Event::Dialog(Answer::Dismiss));
    assert!(!h.shell().has_dialog());
    assert!(!h.app().is_flashing());
}

#[test]
fn flash_progress_cancellation_and_completion_transitions() {
    let mut h = harness();
    let cancel = Arc::new(AtomicBool::new(false));
    let job = FlashJob {
        image_path: PathBuf::from("/tmp/arch.iso"),
        target_drive: PathBuf::from("/dev/sdb"),
        target_identity: None,
        mode: FlashMode::LinuxRaw,
        verify: true,
        custom_label: None,
    };
    let init_event = FlashEvent {
        phase: FlashPhase::Preparing,
        fraction: None,
        bytes_processed: 0,
        bytes_total: 1000,
        speed_bps: 0,
        message_en: "Preparing".to_string(),
        message_uk: "Підготовка".to_string(),
        sha256: None,
    };
    h.app_mut().flash_state =
        FlashState::Running { job, event: init_event, cancel: Arc::clone(&cancel), cancelling: false };

    // Close request while flashing opens a confirmation dialog instead of exiting
    h.message(Message::Quit);
    assert!(h.shell().has_dialog());
    h.send(Event::Dialog(Answer::Dismiss));

    // Progress updates current event
    let writing = FlashEvent {
        phase: FlashPhase::Writing,
        fraction: Some(0.5),
        bytes_processed: 500,
        bytes_total: 1000,
        speed_bps: 40_000_000,
        message_en: "Writing…".to_string(),
        message_uk: "Запис…".to_string(),
        sha256: None,
    };
    h.message(Message::FlashProgress(writing));
    if let FlashState::Running { event, .. } = &h.app().flash_state {
        assert_eq!(event.phase, FlashPhase::Writing);
        assert_eq!(event.fraction, Some(0.5));
    } else {
        panic!("expected Running state");
    }

    // Cancel sets the atomic flag
    h.message(Message::CancelFlash);
    assert!(cancel.load(Ordering::Relaxed));
    if let FlashState::Running { cancelling, .. } = &h.app().flash_state {
        assert!(*cancelling);
    } else {
        panic!("expected Running state while cancelling");
    }

    // Completion updates sha256 and transitions to Completed
    let done = FlashEvent {
        phase: FlashPhase::Completed,
        fraction: Some(1.0),
        bytes_processed: 1000,
        bytes_total: 1000,
        speed_bps: 42_000_000,
        message_en: "Done".to_string(),
        message_uk: "Готово".to_string(),
        sha256: Some("abcdef123456".to_string()),
    };
    h.message(Message::FlashFinished(Ok(done)));
    assert!(matches!(h.app().flash_state, FlashState::Completed { .. }));
    assert_eq!(h.app().sha256.as_deref(), Some("abcdef123456"));
}

#[test]
fn flash_failure_reports_localized_cancel_or_error() {
    let mut h = harness();
    let cancel = Arc::new(AtomicBool::new(true));
    let job = FlashJob {
        image_path: PathBuf::from("/tmp/arch.iso"),
        target_drive: PathBuf::from("/dev/sdb"),
        target_identity: None,
        mode: FlashMode::LinuxRaw,
        verify: false,
        custom_label: None,
    };
    let init_event = FlashEvent {
        phase: FlashPhase::Writing,
        fraction: Some(0.2),
        bytes_processed: 200,
        bytes_total: 1000,
        speed_bps: 10_000_000,
        message_en: "Writing".to_string(),
        message_uk: "Запис".to_string(),
        sha256: None,
    };
    h.app_mut().flash_state = FlashState::Running { job, event: init_event, cancel, cancelling: true };
    h.message(Message::FlashFinished(Err("cancelled by user".to_string())));
    match &h.app().flash_state {
        FlashState::Failed(msg) => assert_eq!(msg, h.app().t(Key::FlashCancelled)),
        other => panic!("expected Failed, got {other:?}"),
    }

    h.message(Message::DismissResult);
    assert!(matches!(h.app().flash_state, FlashState::Idle));
}

#[test]
fn view_and_menus_render_across_all_states_and_quit_exits_when_idle() {
    let mut h = harness().chrome(glide_sdk::Chrome::Own);
    assert_eq!(h.menus().len(), 2);
    assert!(crate::view::is_two_column(h.app().window.size.width));
    let _ = h.view();

    // Image + drives ready state in wide 2-column layout
    inspected(&mut h, sample_windows_image());
    h.message(Message::DrivesLoaded(Ok(vec![
        sample_usb("sda", 512, false, true),
        sample_usb("sdb", 32, false, false),
    ])));
    let _ = h.view();

    // Narrow window switches to single-column fallback
    h.app_mut().window.size = iced::Size::new(760.0, 540.0);
    assert!(!crate::view::is_two_column(h.app().window.size.width));
    let _ = h.view();

    // Blocked drive banner/card renders cleanly
    h.app_mut().window.size = iced::Size::new(1040.0, 660.0);
    h.message(Message::DrivesLoaded(Ok(vec![sample_usb("sdb", 2, false, false)])));
    h.message(Message::SelectDrive("sdb".to_string()));
    let _ = h.view();

    assert!(!h.exiting());
    h.message(Message::Quit);
    assert!(h.exiting());
}

#[test]
fn late_results_of_a_cancelled_hash_or_an_older_image_are_ignored() {
    let mut h = harness();
    let _ = h.app_mut().spawn_inspect_image(PathBuf::from("/tmp/Win11_24H2.iso"));
    let older = h.app().image_request;
    let _ = h.app_mut().spawn_inspect_image(PathBuf::from("/tmp/archlinux.iso"));
    inspected(&mut h, sample_linux_image());
    h.message(Message::ImageInspected(older, Ok(sample_windows_image())));
    assert_eq!(h.app().image, Some(sample_linux_image()));

    let cancelled = h.app().sha256_request;
    h.app_mut().cancel_sha256_task();
    h.app_mut().sha256_busy = true;
    h.message(Message::Sha256Progress(cancelled, 1, 2));
    h.message(Message::Sha256Finished(cancelled, Ok("old".to_string())));
    assert!(h.app().sha256_busy);
    assert_eq!(h.app().sha256_progress, None);
    assert_eq!(h.app().sha256, None);

    let current = h.app().sha256_request;
    h.message(Message::Sha256Finished(current, Ok("new".to_string())));
    assert!(!h.app().sha256_busy);
    assert_eq!(h.app().sha256.as_deref(), Some("new"));
}
