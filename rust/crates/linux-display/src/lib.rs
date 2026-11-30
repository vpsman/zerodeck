use embedded_graphics::{
    pixelcolor::{Rgb565, Rgb888},
    prelude::*,
};
use std::{
    convert::Infallible,
    fs::{File, OpenOptions},
    io,
    os::fd::AsRawFd,
    path::Path,
};

pub const WIDTH: usize = 320;
pub const HEIGHT: usize = 170;
const PIXELS: usize = WIDTH * HEIGHT;

pub struct Frame {
    pixels: Vec<u16>,
    dirty: [bool; HEIGHT],
}

impl Default for Frame {
    fn default() -> Self {
        Self {
            pixels: vec![0; PIXELS],
            dirty: [true; HEIGHT],
        }
    }
}
impl OriginDimensions for Frame {
    fn size(&self) -> Size {
        Size::new(WIDTH as _, HEIGHT as _)
    }
}
impl embedded_graphics::image::GetPixel for Frame {
    type Color = Rgb565;

    fn pixel(&self, p: Point) -> Option<Rgb565> {
        let (x, y) = (p.x as usize, p.y as usize);
        (x < WIDTH && y < HEIGHT).then(|| {
            embedded_graphics::pixelcolor::raw::RawU16::new(self.pixels[y * WIDTH + x]).into()
        })
    }
}
impl DrawTarget for Frame {
    type Color = Rgb565;
    type Error = Infallible;
    fn draw_iter<I: IntoIterator<Item = Pixel<Rgb565>>>(
        &mut self,
        pixels: I,
    ) -> Result<(), Infallible> {
        for Pixel(p, c) in pixels {
            let (x, y) = (p.x as usize, p.y as usize);
            if x < WIDTH && y < HEIGHT {
                let slot = &mut self.pixels[y * WIDTH + x];
                if *slot != c.into_storage() {
                    *slot = c.into_storage();
                    self.dirty[y] = true;
                }
            }
        }
        Ok(())
    }
}
impl Frame {
    pub fn png(&self, path: &Path) -> io::Result<()> {
        let mut encoder = png::Encoder::new(File::create(path)?, WIDTH as _, HEIGHT as _);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        let bytes: Vec<_> = self
            .pixels
            .iter()
            .flat_map(|p| {
                let c = Rgb888::from(Rgb565::from(
                    embedded_graphics::pixelcolor::raw::RawU16::new(*p),
                ));
                [c.r(), c.g(), c.b()]
            })
            .collect();
        let mut writer = encoder.write_header()?;
        writer.write_image_data(&bytes)?;
        writer.finish()?;
        Ok(())
    }
}

pub struct Lcd {
    mapping: *mut u16,
    presented: Vec<u16>,
    first: bool,
}
impl Lcd {
    /// The CardputerZero panel exposes native RGB565 with 640 bytes per line.
    pub fn open() -> io::Result<Self> {
        let f = OpenOptions::new()
            .read(true)
            .write(true)
            .open("/dev/fb_lcd")?;
        let ptr = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                PIXELS * 2,
                libc::PROT_WRITE,
                libc::MAP_SHARED,
                f.as_raw_fd(),
                0,
            )
        };
        if ptr == libc::MAP_FAILED {
            return Err(io::Error::last_os_error());
        }
        Ok(Self {
            mapping: ptr.cast(),
            presented: vec![0; PIXELS],
            first: true,
        })
    }
    /// Repaint every row after the panel or framebuffer has been blanked.
    pub fn invalidate(&mut self) {
        self.first = true;
    }
    pub fn flush(&mut self, frame: &mut Frame) {
        for (y, dirty) in frame.dirty.iter_mut().enumerate() {
            if !*dirty && !self.first {
                continue;
            }
            let offset = y * WIDTH;
            let row = &frame.pixels[offset..offset + WIDTH];
            let old = &mut self.presented[offset..offset + WIDTH];
            if self.first || row != old {
                // Mapping is WIDTH * HEIGHT pixels long and page aligned.
                unsafe {
                    std::ptr::copy_nonoverlapping(row.as_ptr(), self.mapping.add(offset), WIDTH)
                };
                old.copy_from_slice(row);
            }
            *dirty = false;
        }
        self.first = false;
    }
}
impl Drop for Lcd {
    fn drop(&mut self) {
        unsafe {
            libc::munmap(self.mapping.cast(), PIXELS * 2);
        }
    }
}

impl Frame {
    /// XRGB8888 source for the HDMI dumb buffer and its screenshot fixtures.
    pub fn xrgb(&self) -> Vec<u32> {
        self.pixels
            .iter()
            .map(|p| {
                let c = Rgb888::from(Rgb565::from(
                    embedded_graphics::pixelcolor::raw::RawU16::new(*p),
                ));
                u32::from_be_bytes([0, c.r(), c.g(), c.b()])
            })
            .collect()
    }
}
