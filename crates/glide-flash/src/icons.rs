use iced::widget::svg;
use iced::{Color, Element};

macro_rules! glyph {
    ($($body:literal),+) => {
        concat!(
            "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 24 24' fill='none' ",
            "stroke='currentColor' stroke-width='1.8' stroke-linecap='round' stroke-linejoin='round'>",
            $($body,)+
            "</svg>"
        )
        .as_bytes()
    };
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Icon {
    UsbDrive,
    DiscIso,
    Windows,
    Linux,
    Folder,
    Refresh,
    Flash,
    ShieldCheck,
    Copy,
    Check,
    Warning,
    Close,
    Lock,
    Terminal,
}

impl Icon {
    #[must_use]
    pub fn handle(self) -> svg::Handle {
        let bytes: &'static [u8] = match self {
            Self::UsbDrive => glyph!(
                "<rect x='7' y='3' width='10' height='6' rx='1'/>",
                "<path d='M10 5.5v1M14 5.5v1'/>",
                "<rect x='5' y='9' width='14' height='12' rx='2.5'/>",
                "<path d='M9 14h6M10.5 17.5h3'/>"
            ),
            Self::DiscIso => glyph!(
                "<circle cx='12' cy='12' r='9'/>",
                "<circle cx='12' cy='12' r='3'/>",
                "<path d='M12 3v3M12 18v3'/>"
            ),
            Self::Windows => glyph!(
                "<rect x='3.5' y='3.5' width='7.5' height='7.5' rx='1.2'/>",
                "<rect x='13' y='3.5' width='7.5' height='7.5' rx='1.2'/>",
                "<rect x='3.5' y='13' width='7.5' height='7.5' rx='1.2'/>",
                "<rect x='13' y='13' width='7.5' height='7.5' rx='1.2'/>"
            ),
            Self::Linux => glyph!(
                "<rect x='3' y='4' width='18' height='16' rx='2.5'/>",
                "<path d='m7.5 10 3 2.5-3 2.5M12.5 15h4'/>"
            ),
            Self::Folder => {
                glyph!("<path d='M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z'/>")
            }
            Self::Refresh => {
                glyph!("<path d='M20 11a8 8 0 0 0-14.3-4.9L4 8M4 4v4h4M4 13a8 8 0 0 0 14.3 4.9L20 16M20 20v-4h-4'/>")
            }
            Self::Flash => glyph!("<path d='M13 2 4 14h7l-1 8 10-12h-7z'/>"),
            Self::ShieldCheck => {
                glyph!("<path d='M12 3 4 6v6c0 5 3.4 8.4 8 9 4.6-.6 8-4 8-9V6z'/>", "<path d='m9 12 2 2 4-4'/>")
            }
            Self::Copy => {
                glyph!("<rect x='9' y='9' width='11' height='11' rx='2'/>", "<path d='M5 15V6a2 2 0 0 1 2-2h8'/>")
            }
            Self::Check => glyph!("<path d='m5 12 5 5 9-10'/>"),
            Self::Warning => glyph!("<path d='M12 3 2 20h20z'/><path d='M12 10v4M12 17h.01'/>"),
            Self::Close => glyph!("<path d='M6 6l12 12M18 6 6 18'/>"),
            Self::Lock => {
                glyph!("<rect x='5' y='11' width='14' height='10' rx='2'/>", "<path d='M8 11V7a4 4 0 0 1 8 0v4'/>")
            }
            Self::Terminal => glyph!("<path d='M4 17 10 11 4 5M12 19h8'/>"),
        };
        svg::Handle::from_memory(bytes)
    }
}

impl glide_sdk::widget::Glyph for Icon {
    fn draw<'a, M: 'a>(self, side: f32, tint: Color) -> Element<'a, M> {
        glide_sdk::widget::svg_glyph(self.handle(), side, tint)
    }
}
