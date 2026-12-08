use crate::stats::{self, Samples, Stats, Traffic};
use crate::{plane::Overlay, stream::VideoSink, v4l2::*};
use desk_lock::hdmi::Output;
use std::{
    fs::{File, OpenOptions},
    io,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
};
use ui::device::Settings;

/// Whether decoded video is going to an HDMI monitor right now. Someone is
/// watching it, so the stream's idle lock and sleep timers hold off.
pub static ON_HDMI: AtomicBool = AtomicBool::new(false);
/// Whether the stream can hand the LCD back to the desk and keep playing on
/// the monitor. The LCD says so.
pub static DETACHABLE: AtomicBool = AtomicBool::new(false);
/// Whether it has. The LCD is then the desk's, and nothing here writes to it.
pub static BACKGROUND: AtomicBool = AtomicBool::new(false);

pub(crate) fn fit(w: u32, h: u32, dw: u32, dh: u32) -> (u32, u32, u32, u32) {
    let (rw, rh) = if w * dh > h * dw {
        (dw, (dw * h / w).max(1))
    } else {
        ((dh * w / h).max(1), dh)
    };
    ((dw - rw) / 2, (dh - rh) / 2, rw, rh)
}
fn hdmi() -> io::Result<Option<Output>> {
    Output::open(Settings::load().hdmi)
}
pub fn display_mode() -> io::Result<(i32, i32, i32)> {
    Ok(hdmi()?
        .map(|o| {
            let (w, h, hz) = o.active_mode();
            (w.into(), h.into(), hz as i32)
        })
        .unwrap_or((1280, 680, 30)))
}
struct Mirror {
    isp: File,
    converted: Vec<Mapping>,
    rect: (u32, u32, u32, u32),
    stride: usize,
    size: u32,
}
fn selection(kind: u32, target: u32, w: u32, h: u32) -> [u32; 16] {
    let mut sel = [0; 16];
    sel[..7].copy_from_slice(&[kind, target, 0, 0, 0, w, h]);
    sel
}
impl Mirror {
    fn new(fmt: &Format, w: u32, h: u32) -> io::Result<Self> {
        let isp = device("/dev/video12")?;
        let mut src = Format::new(OUTPUT, fmt.width, fmt.height, NV12);
        src.stride = fmt.stride;
        src.colorspace = fmt.colorspace;
        src.set(&isp)?;
        ioctl(&isp, 3, 95, &mut selection(2, 0, w, h))?;
        let rect = fit(w, h, 320, 170);
        let mut dst = Format::new(CAPTURE, rect.2, rect.3, u32::from_le_bytes(*b"RGBP"));
        dst.set(&isp)?;
        request(&isp, OUTPUT, 1, DMABUF)?;
        let converted = mappings(&isp, CAPTURE, 2)?;
        for i in 0..converted.len() {
            queue(&isp, CAPTURE, i, 0, 0)?;
        }
        stream(&isp, CAPTURE, true)?;
        stream(&isp, OUTPUT, true)?;
        Ok(Self {
            isp,
            converted,
            rect,
            stride: dst.stride as _,
            size: fmt.size,
        })
    }
    fn show(&mut self, fd: &File, used: u32, lcd: &mut Mapping) -> io::Result<()> {
        import(&self.isp, fd, used, self.size)?;
        let until = now() + 500_000;
        let mut read = false;
        let mut released = false;
        while !(read && released) {
            let events =
                (if read { 0 } else { libc::POLLIN }) | (if released { 0 } else { libc::POLLOUT });
            if now() > until {
                return Err(io::Error::other("ISP timed out"));
            }
            poll(&self.isp, events, 100)?;
            if !released {
                released = dequeue(&self.isp, OUTPUT, DMABUF)?.is_some();
            }
            if !read && let Some(b) = dequeue(&self.isp, CAPTURE, MMAP)? {
                let (x, y, w, h) = self.rect;
                let dst = lcd.bytes();
                let src = self.converted[b.index].bytes();
                for row in 0..h as usize {
                    let off = ((y as usize + row) * 320 + x as usize) * 2;
                    dst[off..off + w as usize * 2].copy_from_slice(
                        &src[row * self.stride..row * self.stride + w as usize * 2],
                    );
                }
                queue(&self.isp, CAPTURE, b.index, 0, 0)?;
                read = true;
            }
        }
        Ok(())
    }
}
struct Panel {
    lcd: Mapping,
    saved: Vec<u8>,
}
impl Panel {
    fn new() -> io::Result<Self> {
        let fb = OpenOptions::new()
            .read(true)
            .write(true)
            .open("/dev/fb_lcd")?;
        let mut lcd = Mapping::new(&fb, 0, 320 * 170 * 2)?;
        let saved = lcd.bytes().to_vec();
        Ok(Self { lcd, saved })
    }

    fn stats(&mut self, stats: &Stats) {
        for (row, pixels) in stats.pixels().chunks_exact(stats::WIDTH * 2).enumerate() {
            self.lcd.bytes()[row * 640..row * 640 + pixels.len()].copy_from_slice(pixels);
        }
    }
}
impl Drop for Panel {
    fn drop(&mut self) {
        if !BACKGROUND.load(Ordering::Relaxed) {
            self.lcd.bytes().copy_from_slice(&self.saved)
        }
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        ON_HDMI.store(false, Ordering::Relaxed);
    }
}
struct Capture {
    overlay: Option<Overlay>,
    held: Option<usize>,
    mirror: Option<Mirror>,
    panel: Panel,
    bufs: Vec<File>,
    flip: Samples,
    vblank: Samples,
    ready: Samples,
    lcd_time: Samples,
    next_lcd: i64,
    next_probe: i64,
    format: Format,
    visible: (u32, u32),
    /// Whether the LCD was this stream's to draw on at the last frame.
    lcd: bool,
}
impl Capture {
    fn new(f: &File) -> io::Result<Self> {
        let mut fmt = Format::new(CAPTURE, 0, 0, NV12);
        ioctl(f, 3, 4, &mut fmt)?;
        let mut crop = selection(1, 0x100, 0, 0);
        ioctl(f, 3, 94, &mut crop)?;
        let (w, h) = (crop[5], crop[6]);
        if w == 0 || h == 0 || w > fmt.stride || h > fmt.height {
            return Err(io::Error::other("invalid decoder crop"));
        }
        let panel = Panel::new()?;
        let count = request(f, CAPTURE, 6, MMAP)?;
        let bufs = (0..count)
            .map(|i| export(f, i))
            .collect::<io::Result<Vec<_>>>()?;
        for i in 0..count {
            queue(f, CAPTURE, i as _, 0, 0)?;
        }
        stream(f, CAPTURE, true)?;
        eprintln!(
            "decoder: {w}x{h}, NV12 stride {} rows {}, {count} buffers",
            fmt.stride, fmt.height
        );
        Ok(Self {
            panel,
            mirror: None,
            bufs,
            overlay: None,
            format: fmt,
            visible: (w, h),
            next_probe: 0,
            held: None,
            flip: Samples::default(),
            vblank: Samples::default(),
            ready: Samples::default(),
            lcd_time: Samples::default(),
            next_lcd: 0,
            lcd: !BACKGROUND.load(Ordering::Relaxed),
        })
    }
    fn release_overlay(&mut self, f: &File) -> io::Result<()> {
        self.overlay = None;
        ON_HDMI.store(false, Ordering::Relaxed);
        if let Some(i) = self.held.take() {
            queue(f, CAPTURE, i, 0, 0)?;
        }
        Ok(())
    }
    fn show(
        &mut self,
        f: &File,
        b: Frame,
        stats: Option<&Stats>,
        host: &str,
        stats_changed: bool,
    ) -> io::Result<()> {
        let time = now();
        let lcd = !BACKGROUND.load(Ordering::Relaxed);
        // Back from the background: the desk's screen is still on the LCD.
        let mut label = lcd && !self.lcd && self.overlay.is_some();
        self.lcd = lcd;
        if time >= self.next_probe {
            self.next_probe = time + 3_000_000;
            if self.overlay.as_ref().is_some_and(|o| !o.connected()) {
                self.release_overlay(f)?;
            }
            if self.overlay.is_none() {
                match hdmi().and_then(|output| {
                    output
                        .map(|o| {
                            Overlay::new(
                                o,
                                &self.bufs,
                                self.format.stride,
                                self.format.height,
                                self.visible.0,
                                self.visible.1,
                            )
                        })
                        .transpose()
                }) {
                    Ok(overlay) => {
                        if overlay.is_some() {
                            self.mirror = None;
                            label = lcd;
                        }
                        ON_HDMI.store(overlay.is_some(), Ordering::Relaxed);
                        self.overlay = overlay;
                    }
                    Err(e) => eprintln!("HDMI: {e}"),
                }
            }
        }
        if let Some(o) = &self.overlay {
            let start = now();
            if let Err(e) = o.show(b.index) {
                eprintln!("HDMI plane: {e}");
                self.release_overlay(f)?;
            } else if stats.is_some() {
                self.flip.add(now() - start);
                if let Some(ts) = o.last_vblank_us().filter(|ts| *ts >= start) {
                    self.vblank.add(ts - b.timestamp);
                }
            }
        }
        if label && self.overlay.is_some() {
            let detachable = DETACHABLE.load(Ordering::Relaxed);
            self.panel
                .lcd
                .bytes()
                .copy_from_slice(crate::panel::hdmi_screen(host, detachable).data());
        }
        if !lcd {
            // Without a monitor a background stream has nowhere to draw.
        } else if self.overlay.is_some() {
            if (stats_changed || label)
                && let Some(stats) = stats
            {
                self.panel.stats(stats);
            }
        } else if self.mirror.is_none() || time >= self.next_lcd {
            let start = now();
            let mirror = match &mut self.mirror {
                Some(mirror) => mirror,
                slot @ None => {
                    self.panel.lcd.bytes().fill(0);
                    slot.insert(Mirror::new(&self.format, self.visible.0, self.visible.1)?)
                }
            };
            mirror.show(&self.bufs[b.index], b.used, &mut self.panel.lcd)?;
            if let Some(stats) = stats {
                self.lcd_time.add(now() - start);
                self.panel.stats(stats);
            }
            self.next_lcd = time + 33_334;
        }
        let recycle = if self.overlay.is_some() {
            self.held.replace(b.index)
        } else {
            Some(b.index)
        };
        if let Some(i) = recycle {
            queue(f, CAPTURE, i, 0, 0)?;
        }
        Ok(())
    }
}
fn render(
    f: File,
    stop: Arc<AtomicBool>,
    traffic: Option<Arc<Traffic>>,
    host: String,
) -> io::Result<()> {
    let mut stats = traffic.as_ref().map(|_| Stats::default());
    let mut capture = None;
    let mut count = 0;
    let mut total = 0;
    let mut max = 0;
    while !stop.load(Ordering::Relaxed) {
        let ready = poll(
            &f,
            libc::POLLPRI | if capture.is_some() { libc::POLLIN } else { 0 },
            50,
        )?;
        if ready & libc::POLLPRI != 0 {
            let mut event = [0u64; 17];
            ioctl(&f, 2, 89, &mut event)?;
            if capture.take().is_some() {
                stream(&f, CAPTURE, false)?;
                request(&f, CAPTURE, 0, MMAP)?;
            }
            capture = Some(Capture::new(&f)?);
            continue;
        }
        let Some(c) = capture.as_mut() else { continue };
        if ready & libc::POLLIN == 0 {
            continue;
        }
        let mut latest = None;
        let mut ready_count = 0;
        while let Some(b) = dequeue(&f, CAPTURE, MMAP)? {
            if b.used == 0 || b.flags & 0x40 != 0 {
                if b.flags & 0x40 != 0
                    && let Some(t) = &traffic
                {
                    t.drops.fetch_add(1, Ordering::Relaxed);
                }
                queue(&f, CAPTURE, b.index, 0, 0)?;
                continue;
            }
            ready_count += 1;
            let elapsed = now() - b.timestamp;
            if let Some(s) = &mut stats {
                s.decoded(elapsed);
            }
            count += 1;
            total += elapsed;
            max = max.max(elapsed);
            if count == 120 {
                eprintln!(
                    "QBUF to decoded DQBUF: mean {} us, max {max} us over {count} frames",
                    total / count
                );
                count = 0;
                total = 0;
                max = 0;
            }
            if let Some(old) = latest.replace(b) {
                if let Some(t) = &traffic {
                    t.drops.fetch_add(1, Ordering::Relaxed);
                }
                queue(&f, CAPTURE, old.index, 0, 0)?;
            }
        }
        if let Some(b) = latest {
            let mut stats_changed = false;
            if let (Some(s), Some(t)) = (&mut stats, &traffic) {
                c.ready.add(ready_count);
                stats_changed = s.refresh(c.visible, t);
                if stats_changed {
                    c.ready.report("CAPTURE frames ready");
                    c.lcd_time.report("LCD mirror us");
                    c.flip.report("HDMI SETPLANE us");
                    c.vblank.report("QBUF to HDMI vblank us");
                }
            }
            c.show(&f, b, stats.as_ref(), &host, stats_changed)?;
        }
    }
    Ok(())
}

#[derive(Default)]
pub struct Decoder {
    input: Option<File>,
    slots: Vec<Mapping>,
    traffic: Option<Arc<Traffic>>,
    last_frame: Option<i32>,
    enqueue_us: u64,
    host: Samples,
    host_name: String,
    prequeue: Samples,
    occupied: Samples,
    sample_count: u32,
    free: Vec<usize>,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}
impl Decoder {
    pub fn new(stats: bool, host_name: String) -> Self {
        Self {
            host_name,
            traffic: stats.then(|| Arc::new(Traffic::default())),
            ..Self::default()
        }
    }
}
impl VideoSink for Decoder {
    fn setup(&mut self, w: i32, h: i32, _fps: i32) -> io::Result<()> {
        let f = device("/dev/video10")?;
        ioctl(&f, 1, 90, &mut [5u32, 0, 0, 0, 0, 0, 0, 0])?;
        let mut input = Format::new(OUTPUT, w as _, h as _, u32::from_le_bytes(*b"H264"));
        input.size = 2 * 1024 * 1024;
        input.set(&f)?;
        Format::new(CAPTURE, w as _, h as _, NV12).set(&f)?;
        self.slots = mappings(&f, OUTPUT, 4)?;
        self.free = (0..self.slots.len()).collect();
        stream(&f, OUTPUT, true)?;
        let reader = f.try_clone()?;
        let stop = self.stop.clone();
        stop.store(false, Ordering::Relaxed);
        let traffic = self.traffic.clone();
        let host = self.host_name.clone();
        self.worker = Some(thread::spawn(move || {
            if let Err(e) = render(reader, stop, traffic, host) {
                crate::stream::video_failed(e);
            }
        }));
        self.input = Some(f);
        Ok(())
    }
    fn frame_timing(&mut self, host: u16, enqueue_us: u64) {
        if self.traffic.is_some() {
            if host != 0 {
                self.host.add(i64::from(host) * 100);
            }
            self.enqueue_us = enqueue_us;
        }
    }
    fn submit(
        &mut self,
        len: usize,
        chunks: &mut dyn Iterator<Item = &[u8]>,
        _idr: bool,
        number: i32,
    ) -> bool {
        let Some(f) = &self.input else { return false };
        let result = (|| -> io::Result<bool> {
            while let Some(b) = dequeue(f, OUTPUT, MMAP)? {
                self.free.push(b.index)
            }
            let Some(&i) = self.free.last() else {
                return Ok(false);
            };
            let Some(dst) = self.slots[i].bytes().get_mut(..len) else {
                return Ok(false);
            };
            let mut remaining = dst;
            for chunk in chunks {
                let Some((head, tail)) = remaining.split_at_mut_checked(chunk.len()) else {
                    return Ok(false);
                };
                head.copy_from_slice(chunk);
                remaining = tail;
            }
            if !remaining.is_empty() {
                return Ok(false);
            }
            queue(f, OUTPUT, i, len as _, now())?;
            self.free.pop();
            if self.traffic.is_some() {
                self.prequeue.add(
                    unsafe { moonlight_sys::LiGetMicroseconds() }.saturating_sub(self.enqueue_us)
                        as i64,
                );
                self.occupied
                    .add((self.slots.len() - self.free.len()) as i64);
                self.sample_count += 1;
                if self.sample_count == 120 {
                    self.host.report("host processing us");
                    self.prequeue.report("assembled to QBUF us");
                    self.occupied.report("outstanding OUTPUT buffers");
                    self.sample_count = 0;
                }
            }
            Ok(true)
        })();
        if let Some(t) = &self.traffic {
            t.frames.fetch_add(1, Ordering::Relaxed);
            t.bytes.fetch_add(len as u32, Ordering::Relaxed);
            let skipped = self.last_frame.replace(number).map_or(0, |n| {
                number.wrapping_sub(n).saturating_sub(1).max(0) as u32
            });
            t.drops.fetch_add(
                skipped + u32::from(matches!(result, Ok(false))),
                Ordering::Relaxed,
            );
        }
        result.unwrap_or_else(|e| {
            crate::stream::video_failed(e);
            false
        })
    }
    fn stop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        self.input = None;
        self.slots.clear()
    }
}
