use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use flash_core::{DetectedImageKind, DriveInfo, FlashEvent, FlashJob, FlashMode, FlashPhase, ImageInfo, format_bytes};
use glide_sdk::chooser::{self, Ask, Chosen, Purpose};
use glide_sdk::window::{Action, Window};
use glide_sdk::{Dialog, Lang, Paint, Shell, Tone};
use iced::futures::channel::mpsc;
use iced::{Task, clipboard, keyboard};

use crate::i18n::Key;

pub const DEFAULT_WINDOWS_LABEL: &str = "WINDOWS_USB";

#[derive(Debug, Clone)]
pub enum FlashState {
    Idle,
    Running { job: FlashJob, event: FlashEvent, cancel: Arc<AtomicBool>, cancelling: bool },
    Completed { event: FlashEvent },
    Failed(String),
}

impl FlashState {
    #[must_use]
    pub const fn is_running(&self) -> bool {
        matches!(self, Self::Running { .. })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DriveBlockReason {
    System,
    ReadOnly,
    TooSmall,
}

#[derive(Debug, Clone)]
pub enum Message {
    Window(Action),
    OpenImageDialog,
    ImageChosen(Chosen),
    ToggleManualPath,
    ManualPathChanged(String),
    LoadManualPath,
    LoadImagePath(PathBuf),
    ImageInspected(Result<ImageInfo, String>),
    ClearImage,
    SetMode(FlashMode),
    ToggleVerify(bool),
    CustomLabelChanged(String),
    ComputeSha256,
    CancelSha256,
    Sha256Progress(u64, u64),
    Sha256Finished(Result<String, String>),
    CopySha256(String),
    RefreshDrives,
    DrivesLoaded(Result<Vec<DriveInfo>, String>),
    SelectDrive(String),
    ToggleShowAllDrives(bool),
    RequestFlash,
    ConfirmFlash,
    FlashProgress(FlashEvent),
    FlashFinished(Result<FlashEvent, String>),
    CancelFlash,
    DismissResult,
    ForceQuit,
    Quit,
}

#[allow(clippy::struct_excessive_bools)] // Independent pieces of window state driven by distinct UI controls
pub struct App {
    pub lang: Lang,
    pub paint: Paint,
    pub window: Window,

    pub image: Option<ImageInfo>,
    pub image_loading: bool,
    pub image_error: Option<String>,
    pub manual_path_open: bool,
    pub manual_path: String,

    pub mode: FlashMode,
    pub verify: bool,
    pub custom_label: String,

    pub sha256: Option<String>,
    pub sha256_busy: bool,
    pub sha256_progress: Option<(u64, u64)>,
    pub sha256_cancel: Option<Arc<AtomicBool>>,

    pub drives: Vec<DriveInfo>,
    pub drives_loading: bool,
    pub drives_error: Option<String>,
    pub selected_drive: Option<String>,
    pub show_all_drives: bool,

    pub flash_state: FlashState,
    pub pending_flash_job: Option<FlashJob>,
}

impl App {
    #[must_use]
    pub fn new(shell: &Shell<Message>) -> Self {
        Self {
            lang: shell.lang(),
            paint: *shell.paint(),
            window: *shell.window(),

            image: None,
            image_loading: false,
            image_error: None,
            manual_path_open: false,
            manual_path: String::new(),

            mode: FlashMode::Auto,
            verify: true,
            custom_label: DEFAULT_WINDOWS_LABEL.to_string(),

            sha256: None,
            sha256_busy: false,
            sha256_progress: None,
            sha256_cancel: None,

            drives: Vec::new(),
            drives_loading: false,
            drives_error: None,
            selected_drive: None,
            show_all_drives: false,

            flash_state: FlashState::Idle,
            pending_flash_job: None,
        }
    }

    #[must_use]
    pub const fn t(&self, key: Key) -> &'static str {
        key.text(self.lang)
    }

    #[must_use]
    pub fn is_flashing(&self) -> bool {
        self.flash_state.is_running()
    }

    #[must_use]
    pub fn effective_mode(&self) -> FlashMode {
        match &self.image {
            Some(info) => info.effective_mode(self.mode),
            None => self.mode,
        }
    }

    #[must_use]
    pub fn selected_drive_info(&self) -> Option<&DriveInfo> {
        let id = self.selected_drive.as_deref()?;
        self.drives.iter().find(|drive| drive.id == id)
    }

    #[must_use]
    pub fn drive_block_reason(&self, drive: &DriveInfo) -> Option<DriveBlockReason> {
        if drive.is_system {
            return Some(DriveBlockReason::System);
        }
        if drive.read_only {
            return Some(DriveBlockReason::ReadOnly);
        }
        if let Some(image) = &self.image
            && drive.size_bytes > 0
            && drive.size_bytes < image.size_bytes
        {
            return Some(DriveBlockReason::TooSmall);
        }
        None
    }

    #[must_use]
    pub fn can_flash(&self) -> bool {
        if self.is_flashing() || self.image_loading {
            return false;
        }
        if self.image.is_none() {
            return false;
        }
        let Some(drive) = self.selected_drive_info() else {
            return false;
        };
        self.drive_block_reason(drive).is_none()
    }

    #[must_use]
    pub fn build_flash_job(&self) -> Option<FlashJob> {
        if !self.can_flash() {
            return None;
        }
        let image = self.image.as_ref()?;
        let drive = self.selected_drive_info()?;
        let effective = image.effective_mode(self.mode);
        let custom_label = if effective == FlashMode::WindowsUefi {
            let trimmed = self.custom_label.trim();
            if trimmed.is_empty() { None } else { Some(trimmed.to_string()) }
        } else {
            None
        };
        Some(FlashJob {
            image_path: image.path.clone(),
            target_drive: drive.path.clone(),
            mode: self.mode,
            verify: self.verify,
            custom_label,
        })
    }

    #[must_use]
    pub fn mode_label(&self, mode: FlashMode) -> &'static str {
        match mode {
            FlashMode::Auto => self.t(Key::ModeAuto),
            FlashMode::LinuxRaw => self.t(Key::ModeLinuxRaw),
            FlashMode::WindowsUefi => self.t(Key::ModeWindowsUefi),
        }
    }

    fn cancel_sha256_task(&mut self) {
        if let Some(flag) = self.sha256_cancel.take() {
            flag.store(true, Ordering::Relaxed);
        }
        self.sha256_busy = false;
        self.sha256_progress = None;
    }

    fn spawn_inspect_image(&mut self, path: PathBuf) -> Task<Message> {
        self.cancel_sha256_task();
        self.image_loading = true;
        self.image_error = None;
        self.sha256 = None;
        self.manual_path = path.display().to_string();
        Task::perform(
            async move {
                tokio::task::spawn_blocking(move || flash_core::inspect_image(&path))
                    .await
                    .unwrap_or_else(|err| Err(err.to_string()))
            },
            Message::ImageInspected,
        )
    }

    fn spawn_refresh_drives(&mut self) -> Task<Message> {
        let include_all = self.show_all_drives;
        self.drives_loading = true;
        self.drives_error = None;
        Task::perform(
            async move {
                tokio::task::spawn_blocking(move || flash_core::list_drives(include_all))
                    .await
                    .unwrap_or_else(|err| Err(err.to_string()))
            },
            Message::DrivesLoaded,
        )
    }

    fn open_image_chooser(&self) -> Task<Message> {
        let ask = Ask {
            purpose: Purpose::Open,
            title: self.t(Key::ChooserTitle).to_string(),
            accept: self.t(Key::ChooserAccept).to_string(),
            name: None,
            folder: glide_config::home(),
        };
        Task::perform(chooser::spawn(ask), |chosen| Message::ImageChosen(chosen.unwrap_or(Chosen::Cancelled)))
    }

    fn spawn_compute_sha256(&mut self) -> Task<Message> {
        let Some((path, total)) = self.image.as_ref().map(|img| (img.path.clone(), img.size_bytes)) else {
            return Task::none();
        };
        self.cancel_sha256_task();
        let cancel = Arc::new(AtomicBool::new(false));
        self.sha256_cancel = Some(Arc::clone(&cancel));
        self.sha256_busy = true;
        self.sha256_progress = Some((0, total));
        self.sha256 = None;

        let (tx, rx) = mpsc::unbounded::<Message>();
        tokio::task::spawn_blocking(move || {
            let mut last_sent: u64 = 0;
            let step = (total / 100).max(8 * 1024 * 1024);
            let result = flash_core::compute_sha256(&path, &cancel, |done, size| {
                if done.saturating_sub(last_sent) >= step || done >= size {
                    last_sent = done;
                    let _ = tx.unbounded_send(Message::Sha256Progress(done, size));
                }
            });
            let _ = tx.unbounded_send(Message::Sha256Finished(result));
        });
        Task::run(rx, std::convert::identity)
    }

    fn start_flash(&mut self, job: FlashJob) -> Task<Message> {
        self.cancel_sha256_task();
        let cancel = Arc::new(AtomicBool::new(false));
        let initial = FlashEvent {
            phase: FlashPhase::Preparing,
            fraction: None,
            bytes_processed: 0,
            bytes_total: self.image.as_ref().map_or(0, |img| img.size_bytes),
            speed_bps: 0,
            message_en: "Preparing flash job…".to_string(),
            message_uk: "Підготовка до запису…".to_string(),
            sha256: None,
        };
        self.flash_state =
            FlashState::Running { job: job.clone(), event: initial, cancel: Arc::clone(&cancel), cancelling: false };

        let (tx, rx) = mpsc::unbounded::<Message>();
        tokio::task::spawn_blocking(move || {
            let result = flash_core::execute_flash(&job, &cancel, |event| {
                let _ = tx.unbounded_send(Message::FlashProgress(event));
            });
            let _ = tx.unbounded_send(Message::FlashFinished(result));
        });
        Task::run(rx, std::convert::identity)
    }

    fn open_confirm_dialog(&mut self, shell: &mut Shell<Message>) {
        let Some(job) = self.build_flash_job() else {
            return;
        };
        let Some(image) = &self.image else {
            return;
        };
        let Some(drive) = self.selected_drive_info() else {
            return;
        };
        let effective = image.effective_mode(job.mode);
        let body = self
            .t(Key::ConfirmBody)
            .replace("{drive}", &drive.display_name())
            .replace("{path}", &drive.path.display().to_string())
            .replace("{size}", &format_bytes(drive.size_bytes))
            .replace("{image}", &image.file_name)
            .replace("{image_size}", &format_bytes(image.size_bytes))
            .replace("{mode}", self.mode_label(effective));

        self.pending_flash_job = Some(job);
        shell.dialog(
            Dialog::new(self.t(Key::ConfirmTitle), body)
                .choice(self.t(Key::ConfirmEraseButton), Tone::Danger, Message::ConfirmFlash)
                .cancel(self.t(Key::Cancel))
                .width(460.0),
        );
    }

    fn reconcile_drive_selection(&mut self) {
        if let Some(selected) = self.selected_drive.as_deref() {
            let still_valid = self.drives.iter().any(|drive| drive.id == selected && !drive.is_system);
            if !still_valid {
                self.selected_drive = None;
            }
        }
        if self.selected_drive.is_none() {
            let candidates: Vec<&DriveInfo> =
                self.drives.iter().filter(|drive| !drive.is_system && !drive.read_only).collect();
            if candidates.len() == 1 {
                self.selected_drive = Some(candidates[0].id.clone());
            }
        }
    }

    #[allow(clippy::too_many_lines)] // Central message dispatcher covering every app event
    pub fn update(&mut self, message: Message, shell: &mut Shell<Message>) -> Task<Message> {
        match message {
            Message::Window(action) => {
                shell.window_action(action);
                Task::none()
            }
            Message::OpenImageDialog => {
                if self.is_flashing() {
                    return Task::none();
                }
                self.open_image_chooser()
            }
            Message::ImageChosen(Chosen::Paths(paths)) => {
                if self.is_flashing() {
                    return Task::none();
                }
                if let Some(path) = paths.into_iter().next() {
                    return self.spawn_inspect_image(path);
                }
                Task::none()
            }
            Message::ImageChosen(Chosen::Cancelled) => Task::none(),
            Message::ImageChosen(Chosen::Failed(err)) => {
                self.image_error = Some(err);
                self.manual_path_open = true;
                Task::none()
            }
            Message::ToggleManualPath => {
                self.manual_path_open = !self.manual_path_open;
                Task::none()
            }
            Message::ManualPathChanged(value) => {
                self.manual_path = value;
                Task::none()
            }
            Message::LoadManualPath => {
                if self.is_flashing() {
                    return Task::none();
                }
                let trimmed = self.manual_path.trim();
                if trimmed.is_empty() {
                    return Task::none();
                }
                let path = PathBuf::from(trimmed);
                self.spawn_inspect_image(path)
            }
            Message::LoadImagePath(path) => {
                if self.is_flashing() {
                    return Task::none();
                }
                self.spawn_inspect_image(path)
            }
            Message::ImageInspected(Ok(info)) => {
                self.image_loading = false;
                self.image_error = None;
                self.sha256 = None;
                self.manual_path = info.path.display().to_string();
                if let Some(hint) = info.label_hint.as_deref().map(str::trim).filter(|label| !label.is_empty())
                    && matches!(info.kind, DetectedImageKind::WindowsInstaller { .. })
                {
                    self.custom_label = hint.chars().take(32).collect();
                } else if matches!(info.kind, DetectedImageKind::WindowsInstaller { .. }) {
                    self.custom_label = DEFAULT_WINDOWS_LABEL.to_string();
                }
                if !matches!(self.flash_state, FlashState::Running { .. }) {
                    self.flash_state = FlashState::Idle;
                }
                self.image = Some(info);
                Task::none()
            }
            Message::ImageInspected(Err(err)) => {
                self.image_loading = false;
                self.image_error = Some(format!("{}: {err}", self.t(Key::ImageLoadFailed)));
                Task::none()
            }
            Message::ClearImage => {
                if self.is_flashing() {
                    return Task::none();
                }
                self.cancel_sha256_task();
                self.image = None;
                self.image_error = None;
                self.sha256 = None;
                self.manual_path.clear();
                self.flash_state = FlashState::Idle;
                Task::none()
            }
            Message::SetMode(mode) => {
                if !self.is_flashing() {
                    self.mode = mode;
                }
                Task::none()
            }
            Message::ToggleVerify(on) => {
                if !self.is_flashing() {
                    self.verify = on;
                }
                Task::none()
            }
            Message::CustomLabelChanged(value) => {
                if !self.is_flashing() {
                    self.custom_label = value.chars().take(32).collect();
                }
                Task::none()
            }
            Message::ComputeSha256 => {
                if self.is_flashing() || self.sha256_busy || self.image.is_none() {
                    return Task::none();
                }
                self.spawn_compute_sha256()
            }
            Message::CancelSha256 => {
                self.cancel_sha256_task();
                Task::none()
            }
            Message::Sha256Progress(done, total) => {
                if self.sha256_busy {
                    self.sha256_progress = Some((done, total));
                }
                Task::none()
            }
            Message::Sha256Finished(Ok(hash)) => {
                self.sha256_busy = false;
                self.sha256_progress = None;
                self.sha256_cancel = None;
                self.sha256 = Some(hash);
                Task::none()
            }
            Message::Sha256Finished(Err(err)) => {
                let was_cancelled = self.sha256_cancel.as_ref().is_some_and(|flag| flag.load(Ordering::Relaxed));
                self.sha256_busy = false;
                self.sha256_progress = None;
                self.sha256_cancel = None;
                if !was_cancelled {
                    shell.toast(format!("{}: {err}", self.t(Key::HashFailed)));
                }
                Task::none()
            }
            Message::CopySha256(hash) => {
                shell.toast(self.t(Key::HashCopied));
                clipboard::write(hash)
            }
            Message::RefreshDrives => {
                if self.is_flashing() {
                    return Task::none();
                }
                self.spawn_refresh_drives()
            }
            Message::DrivesLoaded(Ok(drives)) => {
                self.drives_loading = false;
                self.drives_error = None;
                self.drives = drives;
                self.reconcile_drive_selection();
                Task::none()
            }
            Message::DrivesLoaded(Err(err)) => {
                self.drives_loading = false;
                self.drives_error = Some(format!("{}: {err}", self.t(Key::DrivesLoadFailed)));
                Task::none()
            }
            Message::SelectDrive(id) => {
                if self.is_flashing() {
                    return Task::none();
                }
                if let Some(drive) = self.drives.iter().find(|drive| drive.id == id)
                    && !drive.is_system
                {
                    self.selected_drive = Some(id);
                    if !matches!(self.flash_state, FlashState::Running { .. }) {
                        self.flash_state = FlashState::Idle;
                    }
                }
                Task::none()
            }
            Message::ToggleShowAllDrives(show) => {
                if self.is_flashing() {
                    return Task::none();
                }
                self.show_all_drives = show;
                self.spawn_refresh_drives()
            }
            Message::RequestFlash => {
                self.open_confirm_dialog(shell);
                Task::none()
            }
            Message::ConfirmFlash => {
                if self.is_flashing() {
                    return Task::none();
                }
                let Some(job) = self.pending_flash_job.take().or_else(|| self.build_flash_job()) else {
                    return Task::none();
                };
                self.start_flash(job)
            }
            Message::FlashProgress(event) => {
                if let FlashState::Running { event: current, .. } = &mut self.flash_state {
                    *current = event;
                }
                Task::none()
            }
            Message::FlashFinished(Ok(event)) => {
                if let Some(hash) = &event.sha256 {
                    self.sha256 = Some(hash.clone());
                }
                self.flash_state = FlashState::Completed { event };
                shell.toast(self.t(Key::FlashSuccessToast));
                self.spawn_refresh_drives()
            }
            Message::FlashFinished(Err(err)) => {
                let cancelled =
                    matches!(&self.flash_state, FlashState::Running { cancel, .. } if cancel.load(Ordering::Relaxed));
                let message = if cancelled { self.t(Key::FlashCancelled).to_string() } else { err };
                self.flash_state = FlashState::Failed(message);
                self.spawn_refresh_drives()
            }
            Message::CancelFlash => {
                if let FlashState::Running { cancel, cancelling, .. } = &mut self.flash_state {
                    cancel.store(true, Ordering::Relaxed);
                    *cancelling = true;
                }
                Task::none()
            }
            Message::DismissResult => {
                if !self.is_flashing() {
                    self.flash_state = FlashState::Idle;
                }
                Task::none()
            }
            Message::ForceQuit => {
                if let FlashState::Running { cancel, .. } = &self.flash_state {
                    cancel.store(true, Ordering::Relaxed);
                }
                self.cancel_sha256_task();
                shell.exit();
                Task::none()
            }
            Message::Quit => self.request_close(shell),
        }
    }

    pub fn request_close(&mut self, shell: &mut Shell<Message>) -> Task<Message> {
        if self.is_flashing() {
            shell.dialog(
                Dialog::new(self.t(Key::CloseWhileFlashingTitle), self.t(Key::CloseWhileFlashingBody))
                    .choice(self.t(Key::StopAndQuit), Tone::Danger, Message::ForceQuit)
                    .cancel(self.t(Key::KeepFlashing))
                    .width(440.0),
            );
            return Task::none();
        }
        self.cancel_sha256_task();
        shell.exit();
        Task::none()
    }

    pub fn handle_key(&mut self, event: &keyboard::Event, captured: bool, shell: &mut Shell<Message>) -> Task<Message> {
        if captured || shell.has_dialog() {
            return Task::none();
        }
        let keyboard::Event::KeyPressed { key, physical_key, modifiers, .. } = event else {
            return Task::none();
        };
        let is_letter =
            |code: keyboard::key::Code| matches!(physical_key, keyboard::key::Physical::Code(c) if *c == code);
        if modifiers.control() && !modifiers.alt() && !modifiers.shift() {
            if is_letter(keyboard::key::Code::KeyO) {
                return self.update(Message::OpenImageDialog, shell);
            }
            if is_letter(keyboard::key::Code::KeyR) {
                return self.update(Message::RefreshDrives, shell);
            }
            if is_letter(keyboard::key::Code::KeyQ) {
                return self.request_close(shell);
            }
        }
        if *key == keyboard::Key::Named(keyboard::key::Named::F5) && modifiers.is_empty() {
            return self.update(Message::RefreshDrives, shell);
        }
        Task::none()
    }
}

impl glide_sdk::App for App {
    type Message = Message;

    fn new(shell: &mut Shell<Message>) -> (Self, Task<Message>) {
        let mut app = Self::new(shell);
        let mut tasks = vec![app.spawn_refresh_drives()];
        if let Some(path) = crate::parse_image_arg(std::env::args().skip(1)) {
            tasks.push(app.spawn_inspect_image(path));
        }
        (app, Task::batch(tasks))
    }

    fn title(&self, _: &Shell<Message>) -> String {
        self.t(Key::AppTitle).to_string()
    }

    fn update(&mut self, message: Message, shell: &mut Shell<Message>) -> Task<Message> {
        Self::update(self, message, shell)
    }

    fn view<'a>(&'a self, _: &'a Shell<Message>) -> iced::Element<'a, Message> {
        crate::view::view(self)
    }

    fn menus(&self, _: &Shell<Message>) -> Vec<glide_sdk::Menu<Message>> {
        crate::view::menus(self)
    }

    fn toolbar<'a>(&'a self, _: &'a Shell<Message>) -> Vec<iced::Element<'a, Message>> {
        crate::view::toolbar(self)
    }

    fn close_requested(&mut self, shell: &mut Shell<Message>) -> Task<Message> {
        self.request_close(shell)
    }

    fn paint(&self, _: &Shell<Message>) -> Paint {
        self.paint
    }

    fn look_changed(&mut self, shell: &mut Shell<Message>) -> Task<Message> {
        self.lang = shell.lang();
        self.paint = *shell.paint();
        Task::none()
    }

    fn window_changed(&mut self, shell: &mut Shell<Message>) -> Task<Message> {
        self.window = *shell.window();
        Task::none()
    }

    fn key(&mut self, event: &keyboard::Event, captured: bool, shell: &mut Shell<Message>) -> Task<Message> {
        self.handle_key(event, captured, shell)
    }

    fn reopened(&mut self, args: Vec<String>, shell: &mut Shell<Message>) -> Task<Message> {
        shell.window_action(Action::Activate);
        if self.is_flashing() {
            return Task::none();
        }
        if let Some(path) = crate::parse_image_arg(args) {
            return self.spawn_inspect_image(path);
        }
        Task::none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flash_core::DrivePartition;
    use glide_sdk::app::Event;
    use glide_sdk::overlay::Answer;

    fn harness() -> glide_sdk::Harness<App> {
        glide_sdk::Harness::<App>::new(crate::APP_ID, glide_sdk::Look::default(), iced::Size::new(1040.0, 660.0))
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
        h.message(Message::ImageInspected(Ok(sample_windows_image())));
        assert_eq!(h.app().effective_mode(), FlashMode::WindowsUefi);
        assert_eq!(h.app().custom_label, "CCCOMA_X64FRE");

        h.message(Message::SetMode(FlashMode::LinuxRaw));
        assert_eq!(h.app().effective_mode(), FlashMode::LinuxRaw);

        h.message(Message::SetMode(FlashMode::Auto));
        h.message(Message::ImageInspected(Ok(sample_linux_image())));
        assert_eq!(h.app().effective_mode(), FlashMode::LinuxRaw);
    }

    #[test]
    fn drive_validation_blocks_system_readonly_and_undersized_drives() {
        let mut h = harness();
        h.message(Message::ImageInspected(Ok(sample_windows_image())));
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
        h.message(Message::ImageInspected(Ok(sample_linux_image())));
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
        h.message(Message::ImageInspected(Ok(sample_windows_image())));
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
}
