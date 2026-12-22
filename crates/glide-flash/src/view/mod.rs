mod drives;
mod image;
mod progress;

use flash_core::FlashMode;
use glide_sdk::theme::{R2, SP2, SP3, SP4, TextStyle};
use glide_sdk::widget::{self as ui, Size, Tone};
use glide_sdk::window::{Header, header};
use glide_sdk::{Item, Menu, Paint};
use iced::widget::{Container, column, container, row, stack};
use iced::{Alignment, Background, Border, Color, Element, Fill, Padding};

use self::drives::target_drive_card;
use self::image::source_image_card;
use self::progress::action_and_progress_section;
use crate::app::{App, Message};
use crate::i18n::{Key, plural};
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

    let mut bar = Header::new(String::new())
        .center(center)
        .labels(app.t(Key::Maximize), app.t(Key::CloseWindow))
        .height(HEADER_HEIGHT);
    for control in toolbar(app) {
        bar = bar.trailing(control);
    }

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

fn icon_well<'a>(icon: Icon, size: f32, tint: Color, width: f32, fill: Color) -> Container<'a, Message> {
    container(ui::icon(icon, size, tint)).center(width).style(move |_| container::Style {
        background: Some(Background::Color(fill)),
        border: Border { radius: R2.into(), ..Border::default() },
        ..container::Style::default()
    })
}

fn box_style(paint: &Paint) -> container::Style {
    container::Style {
        background: Some(Background::Color(paint.fill_1())),
        border: Border { color: paint.line(), width: 1.0, radius: R2.into() },
        ..container::Style::default()
    }
}

#[must_use]
pub fn view(app: &App) -> Element<'_, Message> {
    let paint = app.paint;
    let corner = app.window.corner();

    let steps: Element<'_, Message> = if is_two_column(app.window.size.width) {
        row![container(source_image_card(app)).width(Fill), container(target_drive_card(app)).width(Fill),]
            .spacing(SP3)
            .align_y(Alignment::Start)
            .into()
    } else {
        column![source_image_card(app), target_drive_card(app)].spacing(SP3).into()
    };

    let workspace = column![steps, action_and_progress_section(app)].spacing(SP3).max_width(CONTENT_MAX_WIDTH);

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
