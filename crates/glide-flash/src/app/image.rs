use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use flash_core::{DetectedImageKind, ImageInfo};
use glide_sdk::Shell;
use glide_sdk::chooser::{self, Ask, Chosen, Purpose};
use iced::Task;
use iced::futures::channel::mpsc;

use super::{App, DEFAULT_WINDOWS_LABEL, FlashState, Message};
use crate::i18n::Key;

impl App {
    pub(super) fn open_image_chooser(&self) -> Task<Message> {
        if self.is_flashing() {
            return Task::none();
        }
        let ask = Ask {
            purpose: Purpose::Open,
            title: self.t(Key::ChooserTitle).to_string(),
            accept: self.t(Key::ChooserAccept).to_string(),
            name: None,
            folder: glide_config::home(),
        };
        Task::perform(chooser::spawn(ask), |chosen| Message::ImageChosen(chosen.unwrap_or(Chosen::Cancelled)))
    }

    pub(super) fn spawn_inspect_image(&mut self, path: PathBuf) -> Task<Message> {
        self.cancel_sha256_task();
        self.image_loading = true;
        self.image_error = None;
        self.sha256 = None;
        self.manual_path = path.display().to_string();
        self.image_request += 1;
        let request = self.image_request;
        Task::perform(
            async move {
                tokio::task::spawn_blocking(move || flash_core::inspect_image(&path))
                    .await
                    .unwrap_or_else(|err| Err(err.to_string()))
            },
            move |result| Message::ImageInspected(request, result),
        )
    }

    pub(super) fn load_image(&mut self, path: PathBuf) -> Task<Message> {
        if self.is_flashing() {
            return Task::none();
        }
        self.spawn_inspect_image(path)
    }

    pub(super) fn load_manual_path(&mut self) -> Task<Message> {
        let trimmed = self.manual_path.trim();
        if trimmed.is_empty() {
            return Task::none();
        }
        let path = PathBuf::from(trimmed);
        self.load_image(path)
    }

    pub(super) fn image_inspected(&mut self, info: ImageInfo) {
        self.image_loading = false;
        self.image_error = None;
        self.sha256 = None;
        self.manual_path = info.path.display().to_string();
        if matches!(info.kind, DetectedImageKind::WindowsInstaller { .. }) {
            let hint = info.label_hint.as_deref().map(str::trim).filter(|label| !label.is_empty());
            self.custom_label = hint.unwrap_or(DEFAULT_WINDOWS_LABEL).chars().take(32).collect();
        }
        if !self.is_flashing() {
            self.flash_state = FlashState::Idle;
        }
        self.image = Some(info);
    }

    pub(super) fn clear_image(&mut self) {
        if self.is_flashing() {
            return;
        }
        self.cancel_sha256_task();
        self.image = None;
        self.image_error = None;
        self.sha256 = None;
        self.manual_path.clear();
        self.flash_state = FlashState::Idle;
    }

    pub(super) fn compute_sha256(&mut self) -> Task<Message> {
        if self.is_flashing() || self.sha256_busy {
            return Task::none();
        }
        let Some((path, total)) = self.image.as_ref().map(|img| (img.path.clone(), img.size_bytes)) else {
            return Task::none();
        };
        self.cancel_sha256_task();
        let request = self.sha256_request;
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
                    let _ = tx.unbounded_send(Message::Sha256Progress(request, done, size));
                }
            });
            let _ = tx.unbounded_send(Message::Sha256Finished(request, result));
        });
        Task::run(rx, std::convert::identity)
    }

    pub(super) fn cancel_sha256_task(&mut self) {
        if let Some(flag) = self.sha256_cancel.take() {
            flag.store(true, Ordering::Relaxed);
        }
        self.sha256_request += 1;
        self.sha256_busy = false;
        self.sha256_progress = None;
    }

    pub(super) fn sha256_finished(&mut self, result: Result<String, String>, shell: &mut Shell<Message>) {
        self.sha256_cancel = None;
        self.sha256_busy = false;
        self.sha256_progress = None;
        match result {
            Ok(hash) => self.sha256 = Some(hash),
            Err(err) => shell.toast(format!("{}: {err}", self.t(Key::HashFailed))),
        }
    }
}
