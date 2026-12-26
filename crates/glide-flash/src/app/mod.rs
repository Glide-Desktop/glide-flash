mod drives;
mod flashing;
mod image;
#[cfg(test)]
mod tests;

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use flash_core::{DriveInfo, FlashEvent, FlashJob, FlashMode, ImageInfo};
use glide_sdk::chooser::Chosen;
use glide_sdk::window::{Action, Window};
use glide_sdk::{Dialog, Lang, Paint, Shell, Tone};
use iced::{Task, clipboard, keyboard};

pub use self::drives::DriveBlockReason;
pub use self::flashing::FlashState;
use crate::i18n::Key;

pub const DEFAULT_WINDOWS_LABEL: &str = "WINDOWS_USB";

#[derive(Debug, Clone)]
pub enum Message {
    Window(Action),
    OpenImageDialog,
    ImageChosen(Chosen),
    ToggleManualPath,
    ManualPathChanged(String),
    LoadManualPath,
    LoadImagePath(PathBuf),
    ImageInspected(u64, Result<ImageInfo, String>),
    ClearImage,
    SetMode(FlashMode),
    ToggleVerify(bool),
    CustomLabelChanged(String),
    ComputeSha256,
    CancelSha256,
    Sha256Progress(u64, u64, u64),
    Sha256Finished(u64, Result<String, String>),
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
    pub image_request: u64,
    pub image_error: Option<String>,
    pub manual_path_open: bool,
    pub manual_path: String,

    pub mode: FlashMode,
    pub verify: bool,
    pub custom_label: String,

    pub sha256: Option<String>,
    pub sha256_busy: bool,
    pub sha256_request: u64,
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
            image_request: 0,
            image_error: None,
            manual_path_open: false,
            manual_path: String::new(),

            mode: FlashMode::Auto,
            verify: true,
            custom_label: DEFAULT_WINDOWS_LABEL.to_string(),

            sha256: None,
            sha256_busy: false,
            sha256_request: 0,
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
    pub fn mode_label(&self, mode: FlashMode) -> &'static str {
        match mode {
            FlashMode::Auto => self.t(Key::ModeAuto),
            FlashMode::LinuxRaw => self.t(Key::ModeLinuxRaw),
            FlashMode::WindowsUefi => self.t(Key::ModeWindowsUefi),
        }
    }

    pub fn update(&mut self, message: Message, shell: &mut Shell<Message>) -> Task<Message> {
        match message {
            Message::Window(action) => shell.window_action(action),
            Message::OpenImageDialog => return self.open_image_chooser(),
            Message::ImageChosen(Chosen::Paths(paths)) => {
                if let Some(path) = paths.into_iter().next() {
                    return self.load_image(path);
                }
            }
            Message::ImageChosen(Chosen::Cancelled) => {}
            Message::ImageChosen(Chosen::Failed(err)) => {
                self.image_error = Some(err);
                self.manual_path_open = true;
            }
            Message::ToggleManualPath => self.manual_path_open = !self.manual_path_open,
            Message::ManualPathChanged(value) => self.manual_path = value,
            Message::LoadManualPath => return self.load_manual_path(),
            Message::LoadImagePath(path) => return self.load_image(path),
            Message::ImageInspected(request, _) if request != self.image_request => {}
            Message::ImageInspected(_, Ok(info)) => self.image_inspected(info),
            Message::ImageInspected(_, Err(err)) => {
                self.image_loading = false;
                self.image_error = Some(format!("{}: {err}", self.t(Key::ImageLoadFailed)));
            }
            Message::ClearImage => self.clear_image(),
            Message::ComputeSha256 => return self.compute_sha256(),
            Message::CancelSha256 => self.cancel_sha256_task(),
            Message::Sha256Progress(request, ..) | Message::Sha256Finished(request, _)
                if request != self.sha256_request => {}
            Message::Sha256Progress(_, done, total) => self.sha256_progress = Some((done, total)),
            Message::Sha256Finished(_, result) => self.sha256_finished(result, shell),
            Message::CopySha256(hash) => {
                shell.toast(self.t(Key::HashCopied));
                return clipboard::write(hash);
            }
            Message::RefreshDrives => return self.refresh_drives(),
            Message::DrivesLoaded(result) => self.drives_loaded(result),
            Message::SelectDrive(id) => self.select_drive(id),
            Message::ToggleShowAllDrives(show) => return self.show_all_drives(show),
            Message::RequestFlash => self.open_confirm_dialog(shell),
            Message::ConfirmFlash => return self.confirm_flash(),
            Message::FlashProgress(event) => {
                if let FlashState::Running { event: current, .. } = &mut self.flash_state {
                    *current = event;
                }
            }
            Message::FlashFinished(result) => return self.flash_finished(result, shell),
            Message::CancelFlash => self.cancel_flash(),
            Message::ForceQuit => {
                if let FlashState::Running { cancel, .. } = &self.flash_state {
                    cancel.store(true, Ordering::Relaxed);
                }
                self.cancel_sha256_task();
                shell.exit();
            }
            Message::Quit => return self.request_close(shell),
            Message::SetMode(_)
            | Message::ToggleVerify(_)
            | Message::CustomLabelChanged(_)
            | Message::DismissResult
                if self.is_flashing() => {}
            Message::SetMode(mode) => self.mode = mode,
            Message::ToggleVerify(on) => self.verify = on,
            Message::CustomLabelChanged(value) => self.custom_label = value.chars().take(32).collect(),
            Message::DismissResult => self.flash_state = FlashState::Idle,
        }
        Task::none()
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
