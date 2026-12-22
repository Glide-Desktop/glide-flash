use flash_core::{FlashPhase, format_bytes};
use glide_sdk::theme::{R3, SP2, SP3, SP4, TextStyle};
use glide_sdk::widget::{self as ui, Severity, Size, Tone, Wrapping};
use glide_sdk::{Lang, Paint};
use iced::widget::{Column, Row, column, container, row};
use iced::{Alignment, Border, Color, Element, Fill, Padding};

use super::{icon_well, step_badge};
use crate::app::{App, DriveBlockReason, FlashState, Message};
use crate::i18n::{Key, format_speed};
use crate::icons::Icon;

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
            container(hash_row).padding(Padding::from([SP2, SP3])).width(Fill).style(move |_| ui::card_style(&paint)),
        );
    }
    extra.into()
}

pub(super) fn action_and_progress_section(app: &App) -> Element<'_, Message> {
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

        let warn_well = icon_well(Icon::Warning, 18.0, paint.warn(), 34.0, paint.warn_soft());

        let summary = column![
            ui::text(app.t(Key::EraseWarnTitle), TextStyle { weight: 600, ..TextStyle::CALL }).color(paint.fg_1()),
            ui::text(body, TextStyle::CAP).color(paint.fg_2()),
        ]
        .spacing(2)
        .width(Fill);

        let content = row![warn_well, summary, flash_button].spacing(SP3).align_y(Alignment::Center);

        return notice_card(&paint, content, paint.warn());
    }

    if let Some(reason) = blocked {
        let reason_text = match reason {
            DriveBlockReason::TooSmall => app.t(Key::DriveBlockedTooSmall),
            DriveBlockReason::ReadOnly => app.t(Key::DriveBlockedReadOnly),
            DriveBlockReason::System => app.t(Key::DriveBlockedSystem),
        };
        let danger_well = icon_well(Icon::Warning, 18.0, paint.danger(), 34.0, paint.danger_soft());
        let content =
            row![danger_well, ui::text(reason_text, TextStyle::CALL).color(paint.danger()).width(Fill), flash_button,]
                .spacing(SP3)
                .align_y(Alignment::Center);

        return notice_card(&paint, content, paint.danger());
    }

    let action_bar = row![
        step_badge(&paint, "3", false),
        ui::text(app.t(Key::ReadyHint), TextStyle::CALL).color(paint.fg_2()).width(Fill),
        flash_button,
    ]
    .spacing(SP3)
    .align_y(Alignment::Center);

    container(action_bar).padding(Padding::from([SP3, SP4])).width(Fill).style(move |_| ui::card_style(&paint)).into()
}

fn notice_card<'a>(paint: &Paint, content: Row<'a, Message>, tint: Color) -> Element<'a, Message> {
    let paint = *paint;
    container(content)
        .padding(Padding::from([SP3, SP4]))
        .width(Fill)
        .style(move |_| container::Style {
            border: Border { color: tint.scale_alpha(0.45), width: 1.0, radius: R3.into() },
            ..ui::card_style(&paint)
        })
        .into()
}
