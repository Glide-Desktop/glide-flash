use flash_core::{DetectedImageKind, FlashMode, ImageInfo, format_bytes};
use glide_sdk::theme::{SP1, SP2, SP3, TextStyle};
use glide_sdk::widget::{self as ui, Severity, Size, Tone, Wrapping};
use iced::widget::{Row, Space, column, container, row};
use iced::{Alignment, Element, Fill, Length, Padding};

use super::{box_style, icon_well, step_badge};
use crate::app::{App, Message};
use crate::i18n::Key;
use crate::icons::Icon;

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

pub(super) fn source_image_card(app: &App) -> Element<'_, Message> {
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
    let well = icon_well(Icon::DiscIso, 22.0, paint.acc_text(), 42.0, paint.acc_soft());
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

    container(inner).padding(SP3).width(Fill).style(move |_| box_style(&paint)).into()
}

fn image_details<'a>(app: &'a App, image: &'a ImageInfo) -> Element<'a, Message> {
    let paint = app.paint;
    column![
        image_summary(app, image),
        mode_selector(app, image),
        ui::separator(&paint),
        write_options(app, image),
        ui::separator(&paint),
        sha256_section(app),
    ]
    .spacing(SP2 + 1.0)
    .into()
}

fn image_summary<'a>(app: &'a App, image: &'a ImageInfo) -> Element<'a, Message> {
    let paint = app.paint;

    let icon_well = icon_well(image_kind_icon(image.kind), 20.0, paint.acc_text(), 38.0, paint.acc_soft());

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

    container(summary_inner)
        .padding(Padding::from([SP2 + 2.0, SP3]))
        .width(Fill)
        .style(move |_| box_style(&paint))
        .into()
}

fn mode_selector<'a>(app: &'a App, image: &ImageInfo) -> Element<'a, Message> {
    let paint = app.paint;
    let modes = [
        (FlashMode::Auto, app.t(Key::ModeAuto)),
        (FlashMode::LinuxRaw, app.t(Key::ModeLinuxRaw)),
        (FlashMode::WindowsUefi, app.t(Key::ModeWindowsUefi)),
    ];
    column![
        row![
            ui::text(app.t(Key::WriteModeLabel), TextStyle::CAP).color(paint.fg_2()),
            Space::new().width(Fill),
            ui::badge(&paint, app.mode_label(image.effective_mode(app.mode)), Severity::Accent),
        ]
        .align_y(Alignment::Center),
        ui::segmented_spread(&paint, &modes, app.mode, Message::SetMode),
        ui::text(mode_description(app, image), TextStyle::CAP).color(paint.fg_3()),
    ]
    .spacing(SP1 + 2.0)
    .into()
}

fn write_options<'a>(app: &'a App, image: &ImageInfo) -> Element<'a, Message> {
    let paint = app.paint;
    let busy = app.is_flashing();
    let effective = image.effective_mode(app.mode);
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

    let mut options_row = Row::new().spacing(SP3).align_y(Alignment::Center);
    if effective != FlashMode::WindowsUefi || cfg!(target_os = "linux") {
        options_row = options_row.push(verify_block);
    }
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
    options_row.into()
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
        .style(move |_| box_style(&paint));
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
