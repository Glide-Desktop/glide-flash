use flash_core::{DetectedImageKind, DriveInfo, FlashMode, FlashPhase, ImageInfo, format_bytes};
use glide_sdk::theme::{R2, R3, SP1, SP2, SP3, SP4, TextStyle};
use glide_sdk::widget::{self as ui, Severity, Size, SwitchSize, Tone, Wrapping};
use glide_sdk::window::{Header, header};
use glide_sdk::{Item, Lang, Menu, Paint};
use iced::widget::{Column, Row, Space, column, container, mouse_area, row, stack};
use iced::{Alignment, Background, Border, Element, Fill, Length, Padding, mouse};

use crate::app::{App, DriveBlockReason, FlashState, Message};
use crate::i18n::{Key, format_speed, plural};
use crate::icons::Icon;

const HEADER_HEIGHT: f32 = 48.0;
const CONTENT_MAX_WIDTH: f32 = 1008.0;
const TWO_COLUMN_MIN_WIDTH: f32 = 880.0;

#[must_use]
pub fn is_two_column(window_width: f32) -> bool {
    window_width >= TWO_COLUMN_MIN_WIDTH
}

#[must_use]
pub fn menus(app: &App) -> Vec<Menu<Message>> {
    let busy = app.is_flashing();
    let has_image = app.image.is_some();
    vec![
        Menu::new(
            app.t(Key::MenuFile),
            vec![
                Item::action(app.t(Key::OpenImage), Message::OpenImageDialog).shortcut("Ctrl+O").enabled(!busy),
                Item::action(app.t(Key::RefreshDrives), Message::RefreshDrives).shortcut("F5").enabled(!busy),
                Item::action(app.t(Key::ComputeSha256), Message::ComputeSha256)
                    .enabled(!busy && has_image && !app.sha256_busy),
                Item::separator(),
                Item::action(app.t(Key::Quit), Message::Quit).shortcut("Ctrl+Q"),
            ],
        ),
        Menu::new(
            app.t(Key::MenuMode),
            vec![
                Item::action(app.t(Key::ModeAutoMenu), Message::SetMode(FlashMode::Auto))
                    .checked(app.mode == FlashMode::Auto)
                    .enabled(!busy),
                Item::action(app.t(Key::ModeLinuxRaw), Message::SetMode(FlashMode::LinuxRaw))
                    .checked(app.mode == FlashMode::LinuxRaw)
                    .enabled(!busy),
                Item::action(app.t(Key::ModeWindowsUefiMenu), Message::SetMode(FlashMode::WindowsUefi))
                    .checked(app.mode == FlashMode::WindowsUefi)
                    .enabled(!busy),
            ],
        ),
    ]
}

#[must_use]
pub fn toolbar(app: &App) -> Vec<Element<'_, Message>> {
    let controls = app.window.controls_paint(&app.paint);
    let busy = app.is_flashing();
    vec![
        ui::icon_button(
            &controls,
            Icon::Refresh,
            app.t(Key::RefreshDrives),
            (!busy && !app.drives_loading).then_some(Message::RefreshDrives),
            false,
        ),
        ui::glyph_button(
            &controls,
            Icon::Folder,
            app.t(Key::OpenImage),
            Tone::Tonal,
            Size::Small,
            (!busy).then_some(Message::OpenImageDialog),
        ),
    ]
}

fn title_bar(app: &App) -> Element<'_, Message> {
    let paint = app.paint;
    let controls = app.window.controls_paint(&paint);
    let busy = app.is_flashing();
    let count = app.drives.iter().filter(|drive| !drive.is_system).count();
    let count_label = plural(app.lang, count as u64, [Key::DrivesCountOne, Key::DrivesCountFew, Key::DrivesCountMany]);
    let title_color = if app.window.focused { paint.fg_1() } else { paint.fg_3() };

    let center = container(
        row![
            ui::icon(Icon::UsbDrive, 15.0, if app.window.focused { paint.acc_text() } else { paint.fg_3() }),
            ui::text(app.t(Key::AppTitle), TextStyle::WIN_TITLE).color(title_color),
            ui::text(format!("· {count_label}"), TextStyle::CAP).color(paint.fg_3()),
        ]
        .spacing(SP2)
        .align_y(Alignment::Center),
    )
    .center_x(Fill);

    let bar = Header::new(String::new())
        .center(center)
        .labels(app.t(Key::Maximize), app.t(Key::CloseWindow))
        .height(HEADER_HEIGHT)
        .trailing(ui::icon_button(
            &controls,
            Icon::Refresh,
            app.t(Key::RefreshDrives),
            (!busy && !app.drives_loading).then_some(Message::RefreshDrives),
            false,
        ))
        .trailing(ui::glyph_button(
            &controls,
            Icon::Folder,
            app.t(Key::OpenImage),
            Tone::Tonal,
            Size::Small,
            (!busy).then_some(Message::OpenImageDialog),
        ));

    header(&paint, &app.window, bar, Message::Window, Message::Quit, 0.0)
}

fn step_badge<'a>(paint: &Paint, number: &'static str, active: bool) -> Element<'a, Message> {
    let (bg, fg) = if active { (paint.acc_soft(), paint.acc_soft_fg()) } else { (paint.fill_2(), paint.fg_3()) };
    container(ui::text(number, TextStyle { weight: 650, ..TextStyle::MICRO }).color(fg))
        .center(22.0)
        .style(move |_| container::Style {
            background: Some(Background::Color(bg)),
            border: Border { radius: 999.0.into(), ..Border::default() },
            ..container::Style::default()
        })
        .into()
}

fn image_kind_badge<'a>(app: &App, kind: DetectedImageKind) -> Element<'a, Message> {
    let (key, severity) = match kind {
        DetectedImageKind::WindowsInstaller { has_large_wim: true } => (Key::KindWindowsLargeWim, Severity::Accent),
        DetectedImageKind::WindowsInstaller { has_large_wim: false } => (Key::KindWindowsStandard, Severity::Accent),
        DetectedImageKind::LinuxHybridIso => (Key::KindLinuxHybrid, Severity::Ok),
        DetectedImageKind::RawDiskImage => (Key::KindRawDisk, Severity::Ok),
        DetectedImageKind::UnknownIso => (Key::KindUnknownIso, Severity::Warn),
    };
    ui::status_badge(&app.paint, app.t(key), severity)
}

fn image_kind_icon(kind: DetectedImageKind) -> Icon {
    match kind {
        DetectedImageKind::WindowsInstaller { .. } => Icon::Windows,
        DetectedImageKind::LinuxHybridIso | DetectedImageKind::RawDiskImage => Icon::Linux,
        DetectedImageKind::UnknownIso => Icon::DiscIso,
    }
}

fn mode_description(app: &App, image: &ImageInfo) -> &'static str {
    match image.effective_mode(app.mode) {
        FlashMode::WindowsUefi => match image.kind {
            DetectedImageKind::WindowsInstaller { has_large_wim: true } => app.t(Key::DescModeWindowsLargeWim),
            _ => app.t(Key::DescModeWindowsStandard),
        },
        FlashMode::LinuxRaw | FlashMode::Auto => app.t(Key::DescModeLinuxRaw),
    }
}

fn source_image_card(app: &App) -> Element<'_, Message> {
    let paint = app.paint;
    let busy = app.is_flashing();

    let mut header_actions = row![].spacing(SP1 + 2.0).align_y(Alignment::Center);
    header_actions = header_actions.push(ui::icon_button(
        &paint,
        Icon::Terminal,
        app.t(Key::EnterPath),
        (!busy).then_some(Message::ToggleManualPath),
        app.manual_path_open,
    ));
    if app.image.is_some() {
        header_actions = header_actions.push(ui::compact_button(
            &paint,
            app.t(Key::Clear),
            Tone::Ghost,
            (!busy).then_some(Message::ClearImage),
        ));
        header_actions = header_actions.push(ui::glyph_button(
            &paint,
            Icon::Folder,
            app.t(Key::ChooseImage),
            Tone::Neutral,
            Size::Small,
            (!busy).then_some(Message::OpenImageDialog),
        ));
    }

    let head = row![
        step_badge(&paint, "1", app.image.is_some()),
        ui::text(app.t(Key::SourceImageTitle), TextStyle::HEAD),
        Space::new().width(Fill),
        header_actions,
    ]
    .spacing(SP2)
    .align_y(Alignment::Center);

    let mut body = column![head].spacing(SP2 + 2.0);

    if app.manual_path_open {
        let input = iced::widget::text_input(app.t(Key::ManualPathPlaceholder), &app.manual_path)
            .on_input(Message::ManualPathChanged)
            .on_submit(Message::LoadManualPath);
        let load_enabled = !busy && !app.manual_path.trim().is_empty();
        body = body.push(
            row![
                ui::field(&paint, input),
                ui::sized_button(
                    &paint,
                    app.t(Key::LoadPath),
                    Tone::Tonal,
                    Size::Small,
                    load_enabled.then_some(Message::LoadManualPath),
                ),
            ]
            .spacing(SP2)
            .align_y(Alignment::Center),
        );
    }

    if let Some(err) = &app.image_error {
        body = body.push(ui::noted_banner(&paint, Severity::Danger, Icon::Warning, "", err, Vec::new()));
    }

    if app.image_loading {
        body = body.push(
            container(ui::busy_label(&paint, app.t(Key::InspectingImage)))
                .padding(Padding::from([SP3, SP2]))
                .center_x(Fill),
        );
    } else if let Some(image) = &app.image {
        body = body.push(image_details(app, image));
    } else {
        body = body.push(empty_image_prompt(app));
    }

    ui::card(&paint, body)
}

fn empty_image_prompt(app: &App) -> Element<'_, Message> {
    let paint = app.paint;
    let busy = app.is_flashing();
    let well =
        container(ui::icon(Icon::DiscIso, 22.0, paint.acc_text())).center(42.0).style(move |_| container::Style {
            background: Some(Background::Color(paint.acc_soft())),
            border: Border { radius: R2.into(), ..Border::default() },
            ..container::Style::default()
        });
    let text_col = column![
        ui::text(app.t(Key::EmptyImageTitle), TextStyle { weight: 600, ..TextStyle::BODY }),
        ui::text(app.t(Key::EmptyImageBody), TextStyle::CAP).color(paint.fg_2()),
    ]
    .spacing(3)
    .width(Fill);

    let cta_row = row![
        Space::new().width(Fill),
        ui::glyph_button(
            &paint,
            Icon::Folder,
            app.t(Key::ChooseImage),
            Tone::Accent,
            Size::Small,
            (!busy).then_some(Message::OpenImageDialog),
        ),
    ]
    .align_y(Alignment::Center);

    let inner = column![row![well, text_col].spacing(SP3).align_y(Alignment::Center), cta_row].spacing(SP2 + 2.0);

    container(inner)
        .padding(SP3)
        .width(Fill)
        .style(move |_| container::Style {
            background: Some(Background::Color(paint.fill_1())),
            border: Border { color: paint.line(), width: 1.0, radius: R2.into() },
            ..container::Style::default()
        })
        .into()
}

fn image_details<'a>(app: &'a App, image: &'a ImageInfo) -> Element<'a, Message> {
    let paint = app.paint;
    let busy = app.is_flashing();
    let effective = image.effective_mode(app.mode);

    let icon_well =
        container(ui::icon(image_kind_icon(image.kind), 20.0, paint.acc_text())).center(38.0).style(move |_| {
            container::Style {
                background: Some(Background::Color(paint.acc_soft())),
                border: Border { radius: R2.into(), ..Border::default() },
                ..container::Style::default()
            }
        });

    let size_text = format_bytes(image.size_bytes);
    let path_str = image.path.display().to_string();

    let summary_text = column![
        row![
            ui::text(image.file_name.as_str(), TextStyle { weight: 600, ..TextStyle::BODY })
                .wrapping(Wrapping::WordOrGlyph),
            Space::new().width(Fill),
            ui::badge(&paint, size_text, Severity::Neutral),
        ]
        .spacing(SP2)
        .align_y(Alignment::Center),
        ui::text(path_str, TextStyle::CAP)
            .font(iced::Font::MONOSPACE)
            .color(paint.fg_3())
            .wrapping(Wrapping::WordOrGlyph),
    ]
    .spacing(2)
    .width(Fill);

    let summary_inner = column![
        row![icon_well, summary_text].spacing(SP2 + 2.0).align_y(Alignment::Center),
        image_kind_badge(app, image.kind),
    ]
    .spacing(SP2);

    let summary_box = container(summary_inner)
        .padding(Padding::from([SP2 + 2.0, SP3]))
        .width(Fill)
        .style(move |_| container::Style {
            background: Some(Background::Color(paint.fill_1())),
            border: Border { color: paint.line(), width: 1.0, radius: R2.into() },
            ..container::Style::default()
        });

    // Mode selector
    let modes = [
        (FlashMode::Auto, app.t(Key::ModeAuto)),
        (FlashMode::LinuxRaw, app.t(Key::ModeLinuxRaw)),
        (FlashMode::WindowsUefi, app.t(Key::ModeWindowsUefi)),
    ];
    let mode_row = column![
        row![
            ui::text(app.t(Key::WriteModeLabel), TextStyle::CAP).color(paint.fg_2()),
            Space::new().width(Fill),
            ui::badge(&paint, app.mode_label(effective), Severity::Accent),
        ]
        .align_y(Alignment::Center),
        ui::segmented_spread(&paint, &modes, app.mode, Message::SetMode),
        ui::text(mode_description(app, image), TextStyle::CAP).color(paint.fg_3()),
    ]
    .spacing(SP1 + 2.0);

    // Options row: Verify switch + optional Windows volume label
    let verify_hint =
        if effective == FlashMode::WindowsUefi { app.t(Key::VerifyHintWindows) } else { app.t(Key::VerifyHintRaw) };
    let verify_block = row![
        ui::switch(&paint, app.verify, (!busy).then_some(Message::ToggleVerify)),
        column![
            ui::text(app.t(Key::VerifyAfterWrite), TextStyle { weight: 500, ..TextStyle::CALL }),
            ui::text(verify_hint, TextStyle::CAP).color(paint.fg_3()),
        ]
        .spacing(1)
        .width(Fill),
    ]
    .spacing(SP2)
    .align_y(Alignment::Center)
    .width(Fill);

    let mut options_row = row![verify_block].spacing(SP3).align_y(Alignment::Center);
    if effective == FlashMode::WindowsUefi {
        let label_input = container(
            column![
                ui::text(app.t(Key::VolumeLabel), TextStyle::CAP).color(paint.fg_2()),
                ui::text_field(
                    &paint,
                    app.t(Key::VolumeLabelPlaceholder),
                    &app.custom_label,
                    Message::CustomLabelChanged,
                ),
            ]
            .spacing(SP1),
        )
        .width(Length::Fixed(156.0));
        options_row = options_row.push(label_input);
    }

    // SHA-256 row
    let sha_row = sha256_section(app);

    column![summary_box, mode_row, ui::separator(&paint), options_row, ui::separator(&paint), sha_row]
        .spacing(SP2 + 1.0)
        .into()
}

fn sha256_section(app: &App) -> Element<'_, Message> {
    let paint = app.paint;
    let busy = app.is_flashing();

    if app.sha256_busy {
        let fraction = app.sha256_progress.and_then(|(done, total)| {
            if total > 0 { Some((done as f32 / total as f32).clamp(0.0, 1.0)) } else { None }
        });
        let detail = app.sha256_progress.map_or_else(String::new, |(done, total)| {
            if total > 0 { format!("{} / {}", format_bytes(done), format_bytes(total)) } else { format_bytes(done) }
        });
        return column![
            row![
                ui::busy_label(&paint, app.t(Key::ComputingHash)),
                Space::new().width(Fill),
                ui::text(detail, TextStyle::NUM).color(paint.fg_3()),
                ui::compact_button(&paint, app.t(Key::Cancel), Tone::Ghost, Some(Message::CancelSha256)),
            ]
            .spacing(SP2)
            .align_y(Alignment::Center),
            ui::progress(&paint, fraction),
        ]
        .spacing(SP2)
        .into();
    }

    if let Some(hash) = &app.sha256 {
        let hash_pill = container(
            ui::text(hash.as_str(), TextStyle { size_px: 11.5, ..TextStyle::CAP })
                .font(iced::Font::MONOSPACE)
                .color(paint.fg_1())
                .wrapping(Wrapping::WordOrGlyph),
        )
        .padding(Padding::from([SP1 + 1.0, SP2 + 2.0]))
        .width(Fill)
        .style(move |_| container::Style {
            background: Some(Background::Color(paint.fill_1())),
            border: Border { color: paint.line(), width: 1.0, radius: R2.into() },
            ..container::Style::default()
        });
        return row![
            ui::icon(Icon::ShieldCheck, 16.0, paint.ok()),
            ui::text(app.t(Key::Sha256Label), TextStyle::CAP).color(paint.fg_2()),
            hash_pill,
            ui::glyph_button(
                &paint,
                Icon::Copy,
                app.t(Key::CopyHash),
                Tone::Neutral,
                Size::Small,
                Some(Message::CopySha256(hash.clone())),
            ),
        ]
        .spacing(SP2)
        .align_y(Alignment::Center)
        .into();
    }

    row![
        ui::icon(Icon::ShieldCheck, 16.0, paint.fg_3()),
        ui::text(app.t(Key::Sha256Label), TextStyle::CAP).color(paint.fg_2()),
        Space::new().width(Fill),
        ui::compact_button(&paint, app.t(Key::ComputeHash), Tone::Neutral, (!busy).then_some(Message::ComputeSha256),),
    ]
    .spacing(SP2)
    .align_y(Alignment::Center)
    .into()
}

fn target_drive_card(app: &App) -> Element<'_, Message> {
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

    let show_all_footer = row![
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
    let well =
        container(ui::icon(Icon::UsbDrive, 22.0, paint.fg_2())).center(42.0).style(move |_| container::Style {
            background: Some(Background::Color(paint.fill_2())),
            border: Border { radius: R2.into(), ..Border::default() },
            ..container::Style::default()
        });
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

    container(inner)
        .padding(SP3)
        .width(Fill)
        .style(move |_| container::Style {
            background: Some(Background::Color(paint.fill_1())),
            border: Border { color: paint.line(), width: 1.0, radius: R2.into() },
            ..container::Style::default()
        })
        .into()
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
    let leading = container(ui::icon(tile_icon, 20.0, tile_ink)).center(38.0).style(move |_| container::Style {
        background: Some(Background::Color(tile_fill)),
        border: Border { radius: R2.into(), ..Border::default() },
        ..container::Style::default()
    });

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

fn phase_title(app: &App, phase: FlashPhase) -> &'static str {
    match phase {
        FlashPhase::Preparing => app.t(Key::PhasePreparing),
        FlashPhase::Unmounting => app.t(Key::PhaseUnmounting),
        FlashPhase::Partitioning => app.t(Key::PhasePartitioning),
        FlashPhase::Formatting => app.t(Key::PhaseFormatting),
        FlashPhase::Writing => app.t(Key::PhaseWriting),
        FlashPhase::Syncing => app.t(Key::PhaseSyncing),
        FlashPhase::Verifying => app.t(Key::PhaseVerifying),
        FlashPhase::Completed => app.t(Key::PhaseCompleted),
        FlashPhase::Failed => app.t(Key::PhaseFailed),
    }
}

fn running_progress_card<'a>(
    app: &'a App, event: &'a flash_core::FlashEvent, cancelling: bool,
) -> Element<'a, Message> {
    let paint = app.paint;
    let status_msg = match app.lang {
        Lang::Uk if !event.message_uk.is_empty() => &event.message_uk,
        _ => &event.message_en,
    };

    let mut stats_parts: Vec<String> = Vec::new();
    if event.bytes_total > 0 {
        stats_parts.push(format!("{} / {}", format_bytes(event.bytes_processed), format_bytes(event.bytes_total)));
    } else if event.bytes_processed > 0 {
        stats_parts.push(format_bytes(event.bytes_processed));
    }
    if event.speed_bps > 0 {
        stats_parts.push(format_speed(event.speed_bps, app.lang));
    }
    if let Some(frac) = event.fraction {
        stats_parts.push(format!("{:.0}%", (frac.clamp(0.0, 1.0) * 100.0)));
    }
    let detail = stats_parts.join(" · ");

    let cancel_btn = ui::compact_button(
        &paint,
        if cancelling { app.t(Key::Cancelling) } else { app.t(Key::Cancel) },
        Tone::Danger,
        (!cancelling).then_some(Message::CancelFlash),
    );

    ui::task_card(
        &paint,
        Icon::Flash,
        ui::Task {
            title: phase_title(app, event.phase).to_string(),
            current: (!status_msg.is_empty()).then(|| status_msg.clone()),
            fraction: event.fraction,
            paused: false,
            detail,
            actions: vec![cancel_btn],
            footer: None,
        },
    )
}

fn completed_result_card<'a>(app: &'a App, event: &'a flash_core::FlashEvent) -> Element<'a, Message> {
    let paint = app.paint;
    let mut extra = Column::new().spacing(SP2);
    let dismiss_btn = ui::compact_button(&paint, app.t(Key::FlashAnother), Tone::Tonal, Some(Message::DismissResult));
    extra = extra.push(ui::noted_banner(
        &paint,
        Severity::Ok,
        Icon::Check,
        app.t(Key::PhaseCompleted),
        app.t(Key::FlashSuccessBody),
        vec![dismiss_btn],
    ));
    if let Some(hash) = &event.sha256 {
        let hash_row = row![
            ui::icon(Icon::ShieldCheck, 15.0, paint.ok()),
            ui::text(app.t(Key::VerifiedSha256), TextStyle::CAP).color(paint.fg_2()),
            ui::text(hash.as_str(), TextStyle { size_px: 11.5, ..TextStyle::CAP })
                .font(iced::Font::MONOSPACE)
                .color(paint.fg_1())
                .wrapping(Wrapping::WordOrGlyph)
                .width(Fill),
            ui::glyph_button(
                &paint,
                Icon::Copy,
                app.t(Key::CopyHash),
                Tone::Neutral,
                Size::Small,
                Some(Message::CopySha256(hash.clone())),
            ),
        ]
        .spacing(SP2)
        .align_y(Alignment::Center);
        extra = extra.push(
            container(hash_row)
                .padding(Padding::from([SP2, SP3]))
                .width(Fill)
                .style(move |_| ui::card_style(&paint)),
        );
    }
    extra.into()
}

fn action_and_progress_section(app: &App) -> Element<'_, Message> {
    let paint = app.paint;
    match &app.flash_state {
        FlashState::Running { event, cancelling, .. } => running_progress_card(app, event, *cancelling),
        FlashState::Completed { event } => completed_result_card(app, event),
        FlashState::Failed(err) => {
            let dismiss_btn =
                ui::compact_button(&paint, app.t(Key::Dismiss), Tone::Neutral, Some(Message::DismissResult));
            column![
                ui::noted_banner(
                    &paint,
                    Severity::Danger,
                    Icon::Warning,
                    app.t(Key::PhaseFailed),
                    err,
                    vec![dismiss_btn],
                ),
                idle_flash_footer(app),
            ]
            .spacing(SP2)
            .into()
        }
        FlashState::Idle => idle_flash_footer(app),
    }
}

fn idle_flash_footer(app: &App) -> Element<'_, Message> {
    let paint = app.paint;
    let can_flash = app.can_flash();
    let blocked = app.selected_drive_info().and_then(|drive| app.drive_block_reason(drive));

    let flash_button = ui::glyph_button(
        &paint,
        Icon::Flash,
        app.t(Key::FlashButton),
        if can_flash { Tone::Danger } else { Tone::Neutral },
        Size::Large,
        can_flash.then_some(Message::RequestFlash),
    );

    if can_flash && let Some(drive) = app.selected_drive_info() {
        let body = app
            .t(Key::EraseWarnBody)
            .replace("{drive}", &drive.display_name())
            .replace("{size}", &format_bytes(drive.size_bytes))
            .replace("{mode}", app.mode_label(app.effective_mode()));

        let warn_well =
            container(ui::icon(Icon::Warning, 18.0, paint.warn())).center(34.0).style(move |_| container::Style {
                background: Some(Background::Color(paint.warn_soft())),
                border: Border { radius: R2.into(), ..Border::default() },
                ..container::Style::default()
            });

        let summary = column![
            ui::text(app.t(Key::EraseWarnTitle), TextStyle { weight: 600, ..TextStyle::CALL }).color(paint.fg_1()),
            ui::text(body, TextStyle::CAP).color(paint.fg_2()),
        ]
        .spacing(2)
        .width(Fill);

        let content = row![warn_well, summary, flash_button].spacing(SP3).align_y(Alignment::Center);

        return container(content)
            .padding(Padding::from([SP3, SP4]))
            .width(Fill)
            .style(move |_| container::Style {
                border: Border { color: paint.warn().scale_alpha(0.45), width: 1.0, radius: R3.into() },
                ..ui::card_style(&paint)
            })
            .into();
    }

    if let Some(reason) = blocked {
        let reason_text = match reason {
            DriveBlockReason::TooSmall => app.t(Key::DriveBlockedTooSmall),
            DriveBlockReason::ReadOnly => app.t(Key::DriveBlockedReadOnly),
            DriveBlockReason::System => app.t(Key::DriveBlockedSystem),
        };
        let danger_well =
            container(ui::icon(Icon::Warning, 18.0, paint.danger())).center(34.0).style(move |_| container::Style {
                background: Some(Background::Color(paint.danger_soft())),
                border: Border { radius: R2.into(), ..Border::default() },
                ..container::Style::default()
            });
        let content = row![
            danger_well,
            ui::text(reason_text, TextStyle::CALL).color(paint.danger()).width(Fill),
            flash_button,
        ]
        .spacing(SP3)
        .align_y(Alignment::Center);

        return container(content)
            .padding(Padding::from([SP3, SP4]))
            .width(Fill)
            .style(move |_| container::Style {
                border: Border { color: paint.danger().scale_alpha(0.45), width: 1.0, radius: R3.into() },
                ..ui::card_style(&paint)
            })
            .into();
    }

    let action_bar = row![
        step_badge(&paint, "3", false),
        ui::text(app.t(Key::ReadyHint), TextStyle::CALL).color(paint.fg_2()).width(Fill),
        flash_button,
    ]
    .spacing(SP3)
    .align_y(Alignment::Center);

    container(action_bar)
        .padding(Padding::from([SP3, SP4]))
        .width(Fill)
        .style(move |_| ui::card_style(&paint))
        .into()
}

#[must_use]
pub fn view(app: &App) -> Element<'_, Message> {
    let paint = app.paint;
    let corner = app.window.corner();

    let steps: Element<'_, Message> = if is_two_column(app.window.size.width) {
        row![
            container(source_image_card(app)).width(Fill),
            container(target_drive_card(app)).width(Fill),
        ]
        .spacing(SP3)
        .align_y(Alignment::Start)
        .into()
    } else {
        column![source_image_card(app), target_drive_card(app)].spacing(SP3).into()
    };

    let workspace = column![steps, action_and_progress_section(app)]
        .spacing(SP3)
        .max_width(CONTENT_MAX_WIDTH);

    let scroll_body =
        ui::scrollable(&paint, container(workspace).width(Fill).center_x(Fill).padding(Padding::from([SP3, SP4])))
            .width(Fill)
            .height(Fill);

    let body = column![title_bar(app), ui::separator(&paint), scroll_body];
    let framed = ui::pane(paint.win_bg(), iced::border::Radius::new(corner), body);

    let mut layers: Vec<Element<'_, Message>> = vec![framed.into()];
    if !app.window.edge_to_edge() {
        layers.push(glide_sdk::window::resize_handles(Message::Window));
    }
    stack(layers).into()
}
