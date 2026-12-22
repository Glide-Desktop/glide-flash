use flash_core::DriveInfo;
use iced::Task;

use super::{App, FlashState, Message};
use crate::i18n::Key;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DriveBlockReason {
    System,
    ReadOnly,
    TooSmall,
}

impl App {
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

    pub(super) fn spawn_refresh_drives(&mut self) -> Task<Message> {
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

    pub(super) fn refresh_drives(&mut self) -> Task<Message> {
        if self.is_flashing() {
            return Task::none();
        }
        self.spawn_refresh_drives()
    }

    pub(super) fn show_all_drives(&mut self, show: bool) -> Task<Message> {
        if self.is_flashing() {
            return Task::none();
        }
        self.show_all_drives = show;
        self.spawn_refresh_drives()
    }

    pub(super) fn drives_loaded(&mut self, result: Result<Vec<DriveInfo>, String>) {
        self.drives_loading = false;
        match result {
            Ok(drives) => {
                self.drives_error = None;
                self.drives = drives;
                self.reconcile_drive_selection();
            }
            Err(err) => self.drives_error = Some(format!("{}: {err}", self.t(Key::DrivesLoadFailed))),
        }
    }

    pub(super) fn select_drive(&mut self, id: String) {
        if !self.is_flashing() && self.drives.iter().any(|drive| drive.id == id && !drive.is_system) {
            self.selected_drive = Some(id);
            self.flash_state = FlashState::Idle;
        }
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
}
