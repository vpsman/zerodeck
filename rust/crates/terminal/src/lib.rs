mod pty;
use alacritty_terminal::{
    Term,
    event::{Event, EventListener},
    grid::{Dimensions, Scroll},
    term::{Config, TermMode, cell::Flags},
    vte::ansi::{self, Color, NamedColor},
};
use embedded_graphics::{
    mono_font::{MonoTextStyleBuilder, ascii::FONT_6X10},
    pixelcolor::{Rgb565, Rgb888},
    prelude::*,
    text::{Baseline, Text},
};
use input::{Key, Press};
pub use pty::Pty;
use std::{cell::RefCell, rc::Rc};

pub const COLS: u16 = 53;
pub const ROWS: u16 = 17;
struct Size;
impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        ROWS.into()
    }
    fn screen_lines(&self) -> usize {
        ROWS.into()
    }
    fn columns(&self) -> usize {
        COLS.into()
    }
}
#[derive(Clone, Default)]
struct Replies(Rc<RefCell<Vec<u8>>>);
impl EventListener for Replies {
    fn send_event(&self, event: Event) {
        if let Event::PtyWrite(s) = event {
            self.0.borrow_mut().extend(s.bytes())
        }
    }
}
pub struct Screen {
    term: Term<Replies>,
    parser: ansi::Processor,
    replies: Replies,
}
impl Default for Screen {
    fn default() -> Self {
        let replies = Replies::default();
        Self {
            term: Term::new(
                Config {
                    scrolling_history: 512,
                    ..Config::default()
                },
                &Size,
                replies.clone(),
            ),
            parser: Default::default(),
            replies,
        }
    }
}
impl Screen {
    pub fn feed(&mut self, bytes: &[u8]) {
        self.parser.advance(&mut self.term, bytes)
    }
    pub fn display_offset(&self) -> usize {
        self.term.grid().display_offset()
    }
    pub fn sync_deadline(&self) -> Option<std::time::Instant> {
        self.parser.sync_timeout().sync_timeout()
    }
    pub fn finish_sync(&mut self) {
        self.parser.stop_sync(&mut self.term);
    }
    pub fn replies(&self) -> Vec<u8> {
        self.replies.0.take()
    }
    pub fn page(&mut self, up: bool) {
        self.term
            .scroll_display(if up { Scroll::PageUp } else { Scroll::PageDown });
    }
    pub fn key(&mut self, press: Press) -> Vec<u8> {
        if press.mods.shift && matches!(press.key, Key::PageUp | Key::PageDown) {
            self.page(press.key == Key::PageUp);
            return vec![];
        }
        self.term.scroll_display(Scroll::Bottom);
        encode(press, self.term.mode().contains(TermMode::APP_CURSOR))
    }
    pub fn draw<D: DrawTarget<Color = Rgb565>>(&self, d: &mut D) -> Result<(), D::Error> {
        self.draw_colors(d, None)
    }
    pub fn draw_colors<D: DrawTarget<Color = Rgb565>>(
        &self,
        d: &mut D,
        monochrome: Option<(Rgb565, Rgb565)>,
    ) -> Result<(), D::Error> {
        d.clear(
            monochrome.map_or_else(|| color(Color::Named(NamedColor::Background)), |(_, bg)| bg),
        )?;
        let content = self.term.renderable_content();
        for cell in content.display_iter {
            let cursor = cell.point == content.cursor.point
                && content.cursor.shape != ansi::CursorShape::Hidden;
            let (mut fg, mut bg) = monochrome.unwrap_or_else(|| (color(cell.fg), color(cell.bg)));
            if cell.flags.contains(Flags::INVERSE) ^ cursor {
                std::mem::swap(&mut fg, &mut bg)
            }
            let mut style = MonoTextStyleBuilder::new()
                .font(&FONT_6X10)
                .text_color(fg)
                .background_color(bg);
            if cell.flags.contains(Flags::UNDERLINE) {
                style = style.underline()
            }
            let row = cell.point.line.0 + content.display_offset as i32;
            let ch = if cell.flags.contains(Flags::HIDDEN) {
                ' '
            } else {
                cell.c
            };
            Text::with_baseline(
                ch.encode_utf8(&mut [0; 4]),
                Point::new(1 + 6 * cell.point.column.0 as i32, 10 * row),
                style.build(),
                Baseline::Top,
            )
            .draw(d)?;
        }
        Ok(())
    }
}
fn color(c: Color) -> Rgb565 {
    let palette = [
        0x080808, 0xda8072, 0x73c994, 0xd4b46f, 0x78a9dc, 0xd489a8, 0x68c5bf, 0xdbece2, 0x71867b,
        0xffab95, 0x84ebbd, 0xf7d991, 0xa4cfff, 0xf8b0ca, 0x97efea, 0xf5fff9,
    ];
    let index = match c {
        Color::Spec(c) => return Rgb888::new(c.r, c.g, c.b).into(),
        Color::Named(NamedColor::Background) => 0,
        Color::Named(n) if n as usize >= 256 => 7,
        Color::Named(n) => n as usize,
        Color::Indexed(i) => i as usize,
    };
    let rgb = match index {
        0..16 => palette[index],
        16..232 => {
            let i = index - 16;
            let channel = |n| if n == 0 { 0 } else { 55 + 40 * n };
            channel(i / 36) << 16 | channel(i / 6 % 6) << 8 | channel(i % 6)
        }
        _ => (8 + 10 * (index - 232)) * 0x010101,
    };
    Rgb888::new((rgb >> 16) as _, (rgb >> 8) as _, rgb as _).into()
}

fn encode(p: Press, app: bool) -> Vec<u8> {
    use Key::*;
    let m = 1 + u8::from(p.mods.shift) + 2 * u8::from(p.mods.alt) + 4 * u8::from(p.mods.ctrl);
    let final_char = match p.key {
        Up => 'A',
        Down => 'B',
        Right => 'C',
        Left => 'D',
        Home => 'H',
        End => 'F',
        Function(n @ 1..=4) => (b'P' + n - 1) as char,
        _ => '\0',
    };
    if final_char != '\0' {
        let prefix = if app || matches!(p.key, Function(_)) {
            'O'
        } else {
            '['
        };
        return if m == 1 {
            format!("\x1b{prefix}{final_char}")
        } else {
            format!("\x1b[1;{m}{final_char}")
        }
        .into_bytes();
    }
    let tilde = match p.key {
        Insert => 2,
        Delete => 3,
        PageUp => 5,
        PageDown => 6,
        Function(n @ 5..=12) => [15, 17, 18, 19, 20, 21, 23, 24][(n - 5) as usize],
        _ => 0,
    };
    if tilde != 0 {
        return if m == 1 {
            format!("\x1b[{tilde}~")
        } else {
            format!("\x1b[{tilde};{m}~")
        }
        .into_bytes();
    }
    let mut out = Vec::new();
    if p.mods.alt {
        out.push(27)
    }
    match p.key {
        Text(c) if p.mods.ctrl && c.is_ascii() => out.push(match c {
            '?' => 127,
            ' ' | '2' | '@' => 0,
            '3'..='7' => c as u8 - b'3' + 27,
            '8' => 127,
            'a'..='z' | 'A'..='Z' | '['..='_' => c.to_ascii_uppercase() as u8 & 31,
            c => c as u8,
        }),
        Text(c) => out.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes()),
        Tab if p.mods.shift => out.extend_from_slice(b"\x1b[Z"),
        Tab => out.push(9),
        Escape => out.push(27),
        Enter => out.push(13),
        Backspace => out.push(127),
        _ => {}
    }
    out
}

#[test]
fn keyboard_sequences_follow_terminal_modes() {
    let mut screen = Screen::default();
    let mut press = Press {
        key: Key::Text('c'),
        mods: input::Modifiers {
            ctrl: true,
            ..Default::default()
        },
    };
    assert_eq!(screen.key(press), b"\x03");
    press.mods = input::Modifiers {
        alt: true,
        ..Default::default()
    };
    assert_eq!(screen.key(press), b"\x1bc");
    press.key = Key::Up;
    assert_eq!(screen.key(press), b"\x1b[1;3A");
    press.mods = Default::default();
    assert_eq!(screen.key(press), b"\x1b[A");
    screen.feed(b"\x1b[?1h");
    assert_eq!(screen.key(press), b"\x1bOA");
    press.key = Key::Function(12);
    assert_eq!(screen.key(press), b"\x1b[24~");
}
