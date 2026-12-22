use flash_core::{DriveInfo, format_bytes};
use glide_sdk::theme::{R2, SP1, SP2, SP3, TextStyle};
use glide_sdk::widget::{self as ui, Severity, Size, SwitchSize, Tone, Wrapping};
use iced::widget::{Column, Row, Space, column, container, mouse_area, row};
use iced::{Alignment, Background, Border, Element, Fill, Padding, mouse};

use super::{box_style, icon_well, step_badge};
use crate::app::{App, DriveBlockReason, Message};
use crate::i18n::{Key, plural};
use crate::icons::Icon;

pub(super) fn target_drive_card(app: &App) -> Element<'_, Message> {
    let paint = app.paint;
    let busy = app.is_flashing();
    let eligible_count = app.drives.iter().filter(|drive| !drive.is_system).count();
    let count_label =
        plural(app.lang, eligible_count as u64, [Key::DrivesCountOne, Key::DrivesCountFew, Key::DrivesCountMany]);

    let head = row![
        step_badge(&paint, "2", app.selected_drive_info().is_some()),
        ui::text(app.t(Key::TargetDriveTitle), TextStyle::HEAD),
        ui::badge(
            &paint,
            count_label,
            if app.selected_drive_info().is_some() { Severity::Accent } else { Severity::Neutral },
        ),
        Space::new().width(Fill),
        ui::icon_button(
            &paint,
            Icon::Refresh,
            app.t(Key::RefreshDrives),
            (!busy && !app.drives_loading).then_some(Message::RefreshDrives),
            false,
        ),
    ]
    .spacing(SP2)
    .align_y(Alignment::Center);

    let mut content = column![head].spacing(SP2 + 2.0);

    if let Some(err) = &app.drives_error {
        content = content.push(ui::noted_banner(&paint, Severity::Danger, Icon::Warning, "", err, Vec::new()));
    }

    if app.drives_loading && app.drives.is_empty() {
        content = content.push(
            container(ui::busy_label(&paint, app.t(Key::ScanningDrives)))
                .padding(Padding::from([SP3, SP2]))
                .center_x(Fill),
        );
    } else if app.drives.is_empty() {
        content = content.push(empty_drives_prompt(app));
    } else {
        let mut list = Column::new().spacing(SP2);
        for drive in &app.drives {
            list = list.push(drive_row(app, drive));
        }
        content = content.push(list);
    }

    let show_all_footer =
        row![
            ui::sized_switch(
                &paint,
                app.show_all_drives,
                SwitchSize::Bar,
                (!busy).then_some(Message::ToggleShowAllDrives),
            ),
            ui::text(app.t(Key::ShowAllDrives), TextStyle::CAP).color(paint.fg_2()),
        ]
        .spacing(SP2)
        .align_y(Alignment::Center);

    content = content.push(ui::separator(&paint));
    content = content.push(show_all_footer);

    if app.show_all_drives {
        content = content.push(
            row![
                ui::icon(Icon::Lock, 13.0, paint.fg_3()),
                ui::text(app.t(Key::SystemDisksLockedNote), TextStyle::CAP).color(paint.fg_3()),
            ]
            .spacing(SP1 + 2.0)
            .align_y(Alignment::Center),
        );
    }

    ui::card(&paint, content)
}

fn empty_drives_prompt(app: &App) -> Element<'_, Message> {
    let paint = app.paint;
    let busy = app.is_flashing();
    let well = icon_well(Icon::UsbDrive, 22.0, paint.fg_2(), 42.0, paint.fill_2());
    let text_col = column![
        ui::text(app.t(Key::NoDrivesTitle), TextStyle { weight: 600, ..TextStyle::BODY }),
        ui::text(app.t(Key::NoDrivesBody), TextStyle::CAP).color(paint.fg_2()),
    ]
    .spacing(3)
    .width(Fill);

    let cta_row = row![
        Space::new().width(Fill),
        ui::glyph_button(
            &paint,
            Icon::Refresh,
            app.t(Key::RefreshDrives),
            Tone::Tonal,
            Size::Small,
            (!busy && !app.drives_loading).then_some(Message::RefreshDrives),
        ),
    ]
    .align_y(Alignment::Center);

    let inner = column![row![well, text_col].spacing(SP3).align_y(Alignment::Center), cta_row].spacing(SP2 + 2.0);

    container(inner).padding(SP3).width(Fill).style(move |_| box_style(&paint)).into()
}

fn drive_badges<'a>(
    app: &'a App, drive: &'a DriveInfo, block: Option<DriveBlockReason>, selected: bool,
) -> Element<'a, Message> {
    let paint = app.paint;
    let mut badges = Row::new().spacing(SP1 + 2.0).align_y(Alignment::Center);
    if !drive.transport.is_empty() {
        badges = badges.push(ui::badge(&paint, drive.transport.to_ascii_uppercase(), Severity::Neutral));
    }
    if drive.is_mounted() {
        badges = badges.push(ui::badge(&paint, app.t(Key::BadgeMounted), Severity::Warn));
    }
    match block {
        Some(DriveBlockReason::System) => {
            badges = badges.push(ui::badge(&paint, app.t(Key::BadgeSystem), Severity::Danger));
        }
        Some(DriveBlockReason::ReadOnly) => {
            badges = badges.push(ui::badge(&paint, app.t(Key::BadgeReadOnly), Severity::Danger));
        }
        Some(DriveBlockReason::TooSmall) => {
            badges = badges.push(ui::badge(&paint, app.t(Key::BadgeTooSmall), Severity::Danger));
        }
        None => {}
    }
    if selected {
        badges = badges.push(ui::status_badge(&paint, app.t(Key::BadgeSelected), Severity::Accent));
    }
    badges.into()
}

fn drive_row<'a>(app: &'a App, drive: &'a DriveInfo) -> Element<'a, Message> {
    let paint = app.paint;
    let selected = app.selected_drive.as_deref() == Some(drive.id.as_str());
    let block = app.drive_block_reason(drive);
    let selectable = !drive.is_system && !app.is_flashing();

    let (tile_fill, tile_ink) = if drive.is_system {
        (paint.fill_1(), paint.fg_4())
    } else if selected {
        (paint.acc_soft(), paint.acc_soft_fg())
    } else {
        (paint.fill_2(), paint.fg_2())
    };

    let tile_icon = if drive.is_system { Icon::Lock } else { Icon::UsbDrive };
    let leading = icon_well(tile_icon, 20.0, tile_ink, 38.0, tile_fill);

    let mountpoints: Vec<&str> =
        drive.partitions.iter().filter_map(|p| p.mountpoint.as_deref().filter(|m| !m.is_empty())).collect();
    let device_line = if mountpoints.is_empty() {
        drive.path.display().to_string()
    } else {
        format!("{} · {}", drive.path.display(), mountpoints.join(", "))
    };

    let info = column![
        row![
            ui::text(drive.display_name(), TextStyle { weight: 600, ..TextStyle::BODY })
                .color(if drive.is_system { paint.fg_3() } else { paint.fg_1() })
                .wrapping(Wrapping::WordOrGlyph),
            Space::new().width(Fill),
            ui::text(format_bytes(drive.size_bytes), TextStyle { weight: 600, ..TextStyle::NUM })
                .color(if block == Some(DriveBlockReason::TooSmall) { paint.danger() } else { paint.fg_2() }),
        ]
        .spacing(SP2)
        .align_y(Alignment::Center),
        ui::text(device_line, TextStyle::CAP)
            .font(iced::Font::MONOSPACE)
            .color(paint.fg_3())
            .wrapping(Wrapping::WordOrGlyph),
        drive_badges(app, drive, block, selected),
    ]
    .spacing(SP1)
    .width(Fill);

    let trailing: Element<'_, Message> =
        if drive.is_system { ui::icon(Icon::Lock, 16.0, paint.fg_4()) } else { ui::radio_indicator(&paint, selected) };

    let row_content = row![leading, info, trailing].spacing(SP3).align_y(Alignment::Center);
    let border_color = if selected {
        paint.acc_bg()
    } else if block == Some(DriveBlockReason::TooSmall) {
        paint.danger().scale_alpha(0.55)
    } else {
        paint.line()
    };
    let bg_color = if selected {
        paint.acc_soft().scale_alpha(0.35)
    } else if drive.is_system {
        paint.fill_1().scale_alpha(0.5)
    } else {
        paint.fill_1()
    };

    let card =
        container(row_content).padding(Padding::from([SP2 + 2.0, SP3])).width(Fill).style(move |_| container::Style {
            background: Some(Background::Color(bg_color)),
            border: Border { color: border_color, width: if selected { 1.5 } else { 1.0 }, radius: R2.into() },
            ..container::Style::default()
        });

    if selectable {
        mouse_area(card)
            .on_press(Message::SelectDrive(drive.id.clone()))
            .interaction(mouse::Interaction::Pointer)
            .into()
    } else {
        card.into()
    }
}
