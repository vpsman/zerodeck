use core::convert::Infallible;
use embedded_graphics::image::GetPixel;
use embedded_graphics::{pixelcolor::Rgb565, prelude::*, primitives::Rectangle};

#[derive(Clone, Copy)]
pub struct Palette {
    pub paper: Rgb565,
    pub panel: Rgb565,
    pub track: Rgb565,
    pub ink: Rgb565,
    pub muted: Rgb565,
    pub accent: Rgb565,
    pub focus: Rgb565,
    pub secondary: Rgb565,
    pub icon: Rgb565,
    pub focus_ink: Rgb565,
    pub focus_detail: Rgb565,
}
const MINT: Rgb565 = Rgb565::new(16, 58, 23);
impl Palette {
    /// Mint accents on a near-black base: the desk's only palette.
    pub const MINT: Self = Self {
        paper: Rgb565::new(1, 2, 1),
        panel: Rgb565::new(2, 7, 3),
        track: Rgb565::new(6, 21, 8),
        ink: Rgb565::new(28, 61, 30),
        muted: Rgb565::new(17, 44, 21),
        accent: MINT,
        focus: MINT,
        secondary: Rgb565::new(10, 37, 15),
        icon: Rgb565::new(13, 48, 19),
        focus_ink: Rgb565::new(1, 6, 2),
        focus_detail: Rgb565::new(4, 17, 7),
    };
    pub const DEFAULT: Self = Self::MINT;
}

// The header stores cell dimensions and signed offsets from the text origin.
fn atlas(display: bool) -> &'static [u8] {
    if display {
        include_bytes!("../fonts/display.bin")
    } else {
        include_bytes!("../fonts/body.bin")
    }
}

fn glyph(ch: char, display: bool) -> &'static [u8] {
    let atlas = atlas(display);
    let stride = 1 + usize::from(atlas[0]) * usize::from(atlas[1]);
    let code = if (' '..='~').contains(&ch) {
        ch as usize
    } else {
        b'?' as usize
    };
    let start = 4 + (code - 32) * stride;
    &atlas[start..start + stride]
}
pub fn body_width(s: &str) -> i32 {
    text_width(s, false)
}
pub fn text_width(s: &str, display: bool) -> i32 {
    s.chars().map(|ch| i32::from(glyph(ch, display)[0])).sum()
}
const APPS: [&str; 8] = [
    "CodeDeck",
    "Moonlight",
    "Terminal",
    "Wi-Fi",
    "Tools",
    "VPN",
    "Settings",
    "Power",
];
// Twelve-pixel glyphs, stored one row per word and drawn on a two-pixel grid.
const ICONS: [[u16; 12]; 8] = [
    [
        0, 0xffe, 0x802, 0x9f2, 0x802, 0x9c2, 0x802, 0xffe, 0x300, 0x200, 0, 0,
    ],
    [
        0x078, 0x0e0, 0x1c0, 0x380, 0x380, 0x380, 0x3c0, 0x1e1, 0x0ff, 0x07e, 0x018, 0,
    ],
    [
        0, 0xfff, 0x801, 0xfff, 0x801, 0xa01, 0x901, 0xa71, 0x801, 0xfff, 0, 0,
    ],
    [
        0, 0, 0x1f8, 0x606, 0x801, 0x1f8, 0x204, 0, 0x060, 0x060, 0, 0,
    ],
    [
        0, 0x0f0, 0x108, 0x108, 0x7fe, 0x402, 0x7fe, 0x462, 0x402, 0x402, 0x7fe, 0,
    ],
    [
        0x060, 0x198, 0x606, 0x402, 0x462, 0x462, 0x402, 0x204, 0x204, 0x108, 0x090, 0x060,
    ],
    [
        0, 0x018, 0xfff, 0x018, 0, 0x180, 0xfff, 0x180, 0, 0x030, 0xfff, 0x030,
    ],
    [
        0x060, 0x060, 0x264, 0x462, 0x861, 0x861, 0x801, 0x801, 0x402, 0x204, 0x1f8, 0,
    ],
];

pub struct Canvas<'a, D>(pub &'a mut D, pub Palette);
impl<D: DrawTarget<Color = Rgb565, Error = Infallible> + GetPixel<Color = Rgb565>> Canvas<'_, D> {
    pub fn clear(&mut self) {
        self.0.clear(self.1.paper).unwrap();
    }
    pub fn box_at(&mut self, x: i32, y: i32, w: u32, h: u32, r: u32, c: Rgb565) {
        let cut = r.min(w / 2).min(h / 2);
        let mut rect = |dx, dy, width, height| {
            self.0
                .fill_solid(
                    &Rectangle::new(Point::new(x + dx, y + dy), Size::new(width, height)),
                    c,
                )
                .unwrap();
        };
        // Opposing diagonal cuts keep even the small list selections recognisable.
        rect(0, cut as i32, w, h - 2 * cut);
        for i in 0..cut {
            rect(0, i as i32, w - cut + i, 1);
            rect((cut - i) as i32, (h - 1 - i) as i32, w - cut + i, 1);
        }
    }
    pub fn panel(&mut self, x: i32, y: i32, w: u32, h: u32, active: bool) {
        self.box_at(
            x,
            y,
            w,
            h,
            6,
            if active { self.1.accent } else { self.1.track },
        );
        self.box_at(
            x + 1,
            y + 1,
            w - 2,
            h - 2,
            5,
            if active { self.1.focus } else { self.1.panel },
        );
        if active {
            self.box_at(x, y, 3, h - 6, 0, self.1.accent);
            self.box_at(
                x + w as i32 - 29,
                y + h as i32 - 2,
                23,
                2,
                0,
                self.1.secondary,
            );
        }
    }
    pub fn text(&mut self, mut x: i32, y: i32, s: &str, c: Rgb565, display: bool) {
        let atlas = atlas(display);
        let left = i32::from(atlas[2] as i8);
        let top = i32::from(atlas[3] as i8);
        for ch in s.chars() {
            let g = glyph(ch, display);
            for (dy, row) in g[1..].chunks_exact(usize::from(atlas[0])).enumerate() {
                for (dx, &alpha) in row.iter().enumerate() {
                    if alpha == 0 {
                        continue;
                    }
                    let p = Point::new(x + left + dx as i32, y + top + dy as i32);
                    let color = if alpha == 255 {
                        c
                    } else {
                        let bg = self.0.pixel(p).unwrap_or(self.1.paper);
                        let a = u16::from(alpha);
                        let mix = |fg: u8, bg: u8| {
                            ((u16::from(fg) * a + u16::from(bg) * (255 - a) + 127) / 255) as u8
                        };
                        Rgb565::new(mix(c.r(), bg.r()), mix(c.g(), bg.g()), mix(c.b(), bg.b()))
                    };
                    Pixel(p, color).draw(self.0).unwrap();
                }
            }
            x += i32::from(g[0]);
        }
    }
    pub fn large_digits(&mut self, y: i32, digits: &str) {
        let scale = 3;
        let mut x = (320 - text_width(digits, true) * scale) / 2;
        let atlas = atlas(true);
        let left = i32::from(atlas[2] as i8);
        let top = i32::from(atlas[3] as i8);
        for ch in digits.chars() {
            let g = glyph(ch, true);
            for (dy, row) in g[1..].chunks_exact(usize::from(atlas[0])).enumerate() {
                for (dx, &alpha) in row.iter().enumerate() {
                    if alpha >= 128 {
                        self.box_at(
                            x + (left + dx as i32) * scale,
                            y + (top + dy as i32) * scale,
                            3,
                            3,
                            0,
                            self.1.ink,
                        );
                    }
                }
            }
            x += i32::from(g[0]) * scale;
        }
    }
    fn icon(&mut self, x: i32, y: i32, index: usize, c: Rgb565, scale: i32) {
        for (row, bits) in ICONS[index].iter().enumerate() {
            for col in 0..12 {
                if bits & (0x800 >> col) != 0 {
                    self.box_at(
                        x + col * scale,
                        y + row as i32 * scale,
                        scale as u32,
                        scale as u32,
                        0,
                        c,
                    );
                }
            }
        }
    }
    pub fn launcher(&mut self, selected: usize, time: &str, network: &str, battery: &str) {
        self.text(9, 5, time, self.1.ink, true);
        self.icon(78, 7, 3, self.1.muted, 1);
        let level = battery.trim_end_matches('+');
        self.text(
            96,
            6,
            &fit(network, 185 - body_width(level), false),
            self.1.muted,
            false,
        );
        self.text(287 - body_width(level), 6, level, self.1.ink, false);
        self.box_at(293, 8, 18, 10, 2, self.1.muted);
        self.box_at(311, 11, 2, 4, 0, self.1.muted);
        self.box_at(295, 10, 14, 6, 0, self.1.paper);
        if let Ok(p) = level.trim_end_matches('%').parse::<u32>() {
            self.box_at(
                295,
                10,
                (14 * p.min(100)).div_ceil(100),
                6,
                0,
                self.1.accent,
            );
        }
        if battery.ends_with('+') {
            self.text(298, 6, "+", self.1.paper, false);
        }
        for (i, name) in APPS.iter().enumerate() {
            let x = 6 + (i % 2) as i32 * 156;
            let y = 26 + (i / 2) as i32 * 36;
            let active = i == selected;
            self.panel(x, y, 152, 33, active);
            self.icon(
                x + 12,
                y + 5,
                i,
                if active {
                    self.1.focus_detail
                } else {
                    self.1.icon
                },
                2,
            );
            self.text(
                x + 46,
                y + 7,
                name,
                if active { self.1.focus_ink } else { self.1.ink },
                true,
            );
        }
    }
    pub fn row(&mut self, y: i32, height: u32, active: bool) {
        if active {
            self.panel(5, y, 310, height, true);
        }
    }
    pub fn context(&mut self, s: &str) {
        self.text(8, 3, &fit(s, 304, false), self.1.muted, false);
    }
    pub fn dialog(&mut self, title: &str, subtitle: &str, input: Option<&str>, action: &str) {
        self.dialog_hint(title, subtitle, input, None, action)
    }
    /// A dialog with an extra key hint after "Esc  Cancel".
    pub fn dialog_hint(
        &mut self,
        title: &str,
        subtitle: &str,
        input: Option<&str>,
        hint: Option<&str>,
        action: &str,
    ) {
        let top = if input.is_some() { 17 } else { 32 };
        let bottom = 170 - top;
        self.panel(14, top, 292, (bottom - top) as u32, false);
        self.box_at(28, top + 17, 4, 14, 2, self.1.accent);
        self.text(40, top + 16, &fit(title, 253, true), self.1.ink, true);
        self.text(
            28,
            top + 40,
            &fit(subtitle, 265, false),
            self.1.muted,
            false,
        );
        if let Some(value) = input {
            self.box_at(27, top + 59, 266, 28, 4, self.1.paper);
            let mut start = value.len();
            let mut width = 0;
            for (at, ch) in value.char_indices().rev() {
                width += i32::from(glyph(ch, false)[0]);
                if width > 249 {
                    break;
                }
                start = at;
            }
            let tail = &value[start..];
            self.text(35, top + 66, tail, self.1.ink, false);
            self.box_at(35 + body_width(tail), top + 67, 2, 13, 0, self.1.accent);
        }
        self.text(28, bottom - 30, "Esc  Cancel", self.1.muted, false);
        if let Some(hint) = hint {
            let x = 28 + body_width("Esc  Cancel") + 14;
            self.text(x, bottom - 30, hint, self.1.muted, false);
        }
        let width = body_width(action) as u32 + 16;
        self.box_at(292 - width as i32, bottom - 36, width, 26, 5, self.1.accent);
        self.text(300 - width as i32, bottom - 30, action, self.1.paper, false);
    }
    pub fn signal(&mut self, x: i32, y: i32, signal: Option<i32>, focus: bool) {
        let bars = signal.map_or(0, |v| {
            1 + [-77, -67, -55].iter().filter(|&&t| v >= t).count()
        });
        for i in 0..4 {
            let h = 4 + i as i32 * 3;
            let c = if i < bars {
                if focus {
                    self.1.focus_detail
                } else {
                    self.1.secondary
                }
            } else {
                self.1.track
            };
            self.box_at(x + i as i32 * 5, y + 13 - h, 3, h as u32, 0, c);
        }
    }
}
pub fn fit(s: &str, width: i32, display: bool) -> String {
    let advance = |ch| i32::from(glyph(ch, display)[0]);
    if s.chars().map(advance).sum::<i32>() <= width {
        return s.into();
    }
    let mut remaining = width - 2 * advance('.');
    if remaining < 0 {
        return String::new();
    }
    let mut result: String = s
        .chars()
        .take_while(|&ch| {
            remaining -= advance(ch);
            remaining >= 0
        })
        .collect();
    result.push_str("..");
    result
}

pub const FONT_LICENSES: &str = include_str!("../fonts/LICENSE.txt");

pub mod console;
pub mod device;
