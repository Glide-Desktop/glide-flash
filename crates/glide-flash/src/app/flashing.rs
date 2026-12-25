use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use flash_core::{FlashEvent, FlashJob, FlashMode, FlashPhase, format_bytes};
use glide_sdk::{Dialog, Shell, Tone};
use iced::Task;
use iced::futures::channel::mpsc;

use super::{App, Message};
use crate::i18n::Key;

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

impl App {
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
            target_identity: Some(drive.identity()),
            mode: self.mode,
            verify: self.verify,
            custom_label,
        })
    }

    pub(super) fn open_confirm_dialog(&mut self, shell: &mut Shell<Message>) {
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

    pub(super) fn confirm_flash(&mut self) -> Task<Message> {
        if self.is_flashing() {
            return Task::none();
        }
        let Some(job) = self.pending_flash_job.take().or_else(|| self.build_flash_job()) else {
            return Task::none();
        };
        self.start_flash(job)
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

    pub(super) fn flash_finished(
        &mut self, result: Result<FlashEvent, String>, shell: &mut Shell<Message>,
    ) -> Task<Message> {
        self.flash_state = match result {
            Ok(event) => {
                if let Some(hash) = &event.sha256 {
                    self.sha256 = Some(hash.clone());
                }
                shell.toast(self.t(Key::FlashSuccessToast));
                FlashState::Completed { event }
            }
            Err(err) => {
                let cancelled =
                    matches!(&self.flash_state, FlashState::Running { cancel, .. } if cancel.load(Ordering::Relaxed));
                FlashState::Failed(if cancelled { self.t(Key::FlashCancelled).to_string() } else { err })
            }
        };
        self.spawn_refresh_drives()
    }

    pub(super) fn cancel_flash(&mut self) {
        if let FlashState::Running { cancel, cancelling, .. } = &mut self.flash_state {
            cancel.store(true, Ordering::Relaxed);
            *cancelling = true;
        }
    }
}
