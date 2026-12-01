//! Native XRGB rendering for the HDMI lock and idle screens.
use embedded_graphics::{
    pixelcolor::{Rgb565, Rgb888},
    prelude::RgbColor,
};
use std::sync::OnceLock;
use ui::Palette;

struct Font {
    data: Box<[u8]>,
    count: usize,
}

impl Font {
    fn unpack(bytes: &[u8], count: usize) -> Self {
        let size = u32::from_le_bytes(bytes[..4].try_into().unwrap()) as usize;
        let mut data = vec![0; size].into_boxed_slice();
        miniz_oxide::inflate::decompress_slice_iter_to_slice(
            &mut data,
            [&bytes[4..]].into_iter(),
            true,
            false,
        )
        .expect("built-in HDMI font");
        Self { data, count }
    }

    fn glyph(&self, ch: char) -> Glyph<'_> {
        let index = if self.count == 95 {
            (if (' '..='~').contains(&ch) { ch } else { '?' }) as usize - 32
        } else {
            "-0123456789:".find(ch).unwrap_or(0)
        };
        let entry = &self.data[index * 9..][..9];
        let offset = self.count * 9 + u32::from_le_bytes(entry[..4].try_into().unwrap()) as usize;
        let (w, h) = (entry[4] as usize, entry[5] as usize);
        Glyph {
            w,
            h,
            x: entry[6] as i8,
            y: entry[7] as i8,
            advance: entry[8],
            mask: &self.data[offset..offset + w * h],
        }
    }
}
struct Glyph<'a> {
    w: usize,
    h: usize,
    x: i8,
    y: i8,
    advance: u8,
    mask: &'a [u8],
}

impl Glyph<'_> {
    fn sample(&self, x: i32, y: i32) -> f32 {
        if (x as usize) < self.w && (y as usize) < self.h {
            self.mask[y as usize * self.w + x as usize] as f32
        } else {
            0.0
        }
    }
    fn alpha(&self, x: f32, y: f32) -> u8 {
        let (ix, iy) = (x.floor() as i32, y.floor() as i32);
        let (fx, fy) = (x - ix as f32, y - iy as f32);
        let row = |y| self.sample(ix, y) * (1.0 - fx) + self.sample(ix + 1, y) * fx;
        (row(iy) * (1.0 - fy) + row(iy + 1) * fy).round() as u8
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Scene<'a> {
    clock: &'a str,
    date: &'a str,
    prompt: &'a str,
    count: usize,
}

impl<'a> Scene<'a> {
    pub(crate) fn new(clock: &'a str, date: &'a str, prompt: &'a str, count: usize) -> Self {
        Self {
            clock,
            date,
            prompt,
            count,
        }
    }

    pub(crate) fn render(self, dst: &mut [u32], w: usize, h: usize, stride: usize) {
        static DISPLAY: OnceLock<Font> = OnceLock::new();
        static BODY: OnceLock<Font> = OnceLock::new();
        let display = DISPLAY
            .get_or_init(|| Font::unpack(include_bytes!("../../ui/fonts/display-hdmi.bin"), 12));
        let body =
            BODY.get_or_init(|| Font::unpack(include_bytes!("../../ui/fonts/body-hdmi.bin"), 95));
        let scale = (w as f32 / 320.0).min(h as f32 / 170.0);
        let mut surface = Surface {
            dst,
            w,
            h,
            stride,
            scale,
            top: (h as f32 - 170.0 * scale) * 0.5,
        };
        let p = Palette::MINT;
        surface.dst.fill(rgb(p.paper));
        surface.text(display, self.clock, 27., p.accent);
        surface.text(body, self.date, 55., p.muted);
        if self.prompt == "No stream" {
            surface.text(body, self.prompt, 100., p.muted);
        } else if self.prompt == crate::pin::LOCKED_OUT {
            surface.text(body, self.prompt, 100., p.ink);
        } else {
            surface.cut_box(-70., 87., 140., 31., 10., p.panel);
            for i in 0..self.count {
                surface.cut_box(
                    -(self.count as f32) * 6. + i as f32 * 12. + 3.,
                    100.,
                    6.,
                    6.,
                    3.,
                    p.accent,
                );
            }
            surface.text(body, self.prompt, 130., p.ink);
        }
    }
}

fn rgb(color: Rgb565) -> u32 {
    let c = Rgb888::from(color);
    u32::from_be_bytes([0, c.r(), c.g(), c.b()])
}

struct Surface<'a> {
    dst: &'a mut [u32],
    w: usize,
    h: usize,
    stride: usize,
    scale: f32,
    top: f32,
}

impl Surface<'_> {
    fn text(&mut self, font: &Font, text: &str, y: f32, color: Rgb565) {
        let unit = self.scale / 6.0;
        let advance: usize = text.chars().map(|c| font.glyph(c).advance as usize).sum();
        let mut pen = (self.w as f32 - advance as f32 * unit) * 0.5;
        // Text sits on paper. Preblend coverage levels to avoid reading back
        // pixels from the mapped scanout buffer for each antialiased edge.
        let fg = rgb(color).to_be_bytes();
        let bg = rgb(Palette::MINT.paper).to_be_bytes();
        let shades: [u32; 256] = std::array::from_fn(|a| {
            let mix = |i: usize| {
                ((usize::from(fg[i]) * a + usize::from(bg[i]) * (255 - a) + 127) / 255) as u8
            };
            u32::from_be_bytes([0, mix(1), mix(2), mix(3)])
        });
        for ch in text.chars() {
            let g = font.glyph(ch);
            let left = pen + g.x as f32 * unit;
            let top = self.top + y * self.scale + g.y as f32 * unit;
            for py in
                (top.floor() as usize)..((top + g.h as f32 * unit).ceil() as usize).min(self.h)
            {
                let sy = (py as f32 + 0.5 - top) / unit - 0.5;
                for px in (left.floor() as usize)
                    ..((left + g.w as f32 * unit).ceil() as usize).min(self.w)
                {
                    let a = g.alpha((px as f32 + 0.5 - left) / unit - 0.5, sy);
                    if a != 0 {
                        self.dst[py * self.stride + px] = shades[usize::from(a)];
                    }
                }
            }
            pen += g.advance as f32 * unit;
        }
    }

    // Same opposing 45-degree cuts as Canvas::box_at, in output pixels.
    fn cut_box(&mut self, x: f32, y: f32, w: f32, h: f32, cut: f32, color: Rgb565) {
        let left = self.w as f32 * 0.5 + x * self.scale;
        let top = self.top + y * self.scale;
        let bottom = top + h * self.scale;
        let cut = cut * self.scale;
        for row in top.round() as usize..(bottom.round() as usize).min(self.h) {
            let cy = row as f32 + 0.5;
            let start = left + (cut - (bottom - cy)).max(0.);
            let end = left + w * self.scale - (cut - (cy - top)).max(0.);
            let line = &mut self.dst[row * self.stride..][..self.w];
            line[(start.round() as usize).min(self.w)..(end.round() as usize).min(self.w)]
                .fill(rgb(color));
        }
    }
}
