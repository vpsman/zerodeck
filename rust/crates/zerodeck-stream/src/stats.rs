use embedded_graphics::{
    framebuffer::Framebuffer,
    mono_font::{MonoTextStyle, ascii::FONT_6X9},
    pixelcolor::{
        Rgb565,
        raw::{LittleEndian, RawU16},
    },
    prelude::*,
    text::Text,
};
use std::{
    sync::atomic::{AtomicU32, Ordering::Relaxed},
    time::Instant,
};

#[derive(Default)]
pub(crate) struct Samples {
    count: u64,
    sum: i64,
    min: i64,
    max: i64,
}
impl Samples {
    pub fn add(&mut self, value: i64) {
        if self.count == 0 {
            self.min = value;
            self.max = value;
        }
        self.count += 1;
        self.sum += value;
        self.min = self.min.min(value);
        self.max = self.max.max(value);
    }
    pub fn report(&mut self, label: &str) {
        if self.count > 0 {
            eprintln!(
                "{label} min/mean/max {}/{:.1}/{} (n={})",
                self.min,
                self.sum as f64 / self.count as f64,
                self.max,
                self.count
            );
            *self = Self::default();
        }
    }
}

#[derive(Default)]
pub struct Traffic {
    pub frames: AtomicU32,
    pub bytes: AtomicU32,
    pub drops: AtomicU32,
}
pub const WIDTH: usize = 246;
pub const HEIGHT: usize = 21;
type Bitmap = Framebuffer<Rgb565, RawU16, LittleEndian, WIDTH, HEIGHT, { WIDTH * HEIGHT * 2 }>;
pub struct Stats {
    since: Instant,
    decoded: u32,
    latency: i64,
    bitmap: Bitmap,
}
impl Default for Stats {
    fn default() -> Self {
        Self {
            since: Instant::now(),
            decoded: 0,
            latency: 0,
            bitmap: Bitmap::new(),
        }
    }
}
impl Stats {
    pub fn decoded(&mut self, latency: i64) {
        self.decoded += 1;
        self.latency += latency;
    }
    pub fn pixels(&self) -> &[u8] {
        self.bitmap.data()
    }
    pub fn refresh(&mut self, (w, h): (u32, u32), traffic: &Traffic) -> bool {
        let seconds = self.since.elapsed().as_secs_f64();
        if seconds < 1. || self.decoded == 0 {
            return false;
        }
        let received = f64::from(traffic.frames.swap(0, Relaxed)) / seconds;
        let rate = f64::from(traffic.bytes.swap(0, Relaxed)) * 8. / seconds / 1e6;
        let drops = traffic.drops.swap(0, Relaxed);
        let decoded = f64::from(self.decoded) / seconds;
        let latency = self.latency as f64 / f64::from(self.decoded) / 1000.;
        let (mut rtt, mut variance) = (0, 0);
        let rtt = if unsafe { moonlight_sys::LiGetEstimatedRttInfo(&mut rtt, &mut variance) } {
            format!(" RTT {rtt}ms")
        } else {
            String::new()
        };
        let lines = [
            format!("{w}x{h} rx {received:.0} dec {decoded:.0} fps drop {drops}"),
            format!("{rate:.1} Mbps decode {latency:.1}ms{rtt}"),
        ];
        if rtt.is_empty() {
            eprintln!("stats: {} | {}", lines[0], lines[1]);
        } else {
            eprintln!("stats: {} | {} deviation {variance}ms", lines[0], lines[1]);
        }
        self.bitmap.data_mut().fill(0);
        let style = MonoTextStyle::new(&FONT_6X9, Rgb565::new(22, 63, 26));
        for (i, line) in lines.iter().enumerate() {
            let _ = Text::new(line, Point::new(2, 8 + 10 * i as i32), style).draw(&mut self.bitmap);
        }
        self.since = Instant::now();
        self.decoded = 0;
        self.latency = 0;
        true
    }
}
