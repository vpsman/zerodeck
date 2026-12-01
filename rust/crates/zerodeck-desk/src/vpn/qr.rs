#[cfg(feature = "zbar")]
mod monitor;
use super::*;
use image::{GrayImage, ImageReader, Limits, RgbImage};
use std::{
    io::Cursor,
    os::unix::fs::DirBuilderExt,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

pub(super) fn image_bytes(bytes: &[u8]) -> Result<GrayImage> {
    let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(64 << 20);
    reader.limits(limits);
    let img = reader.decode().map_err(io::Error::other)?;
    Ok(if img.width().max(img.height()) > 1400 {
        img.thumbnail(1400, 1400)
    } else {
        img
    }
    .into_luma8())
}
pub(super) fn decode(img: &GrayImage) -> Result<String> {
    if img.width().min(img.height()) < 21 {
        return Err(io::Error::other("Image is too small for a QR code"));
    }
    let mut prepared = rqrr::PreparedImage::prepare_from_greyscale(
        img.width() as usize,
        img.height() as usize,
        |x, y| img.get_pixel(x as u32, y as u32)[0],
    );
    prepared
        .detect_grids()
        .iter()
        .find_map(|g| g.decode().ok().map(|v| v.1))
        .ok_or_else(|| io::Error::other("No readable QR code"))
}
pub(crate) fn draw_preview(
    frame: &mut linux_display::Frame,
    p: ui::Palette,
    preview: Option<&RgbImage>,
) {
    if let Some(img) = preview {
        use embedded_graphics::{pixelcolor::Rgb565, prelude::*};
        let x = (320 - img.width() as i32) / 2;
        let y = (150 - img.height() as i32).max(0) / 2;
        let _ = frame.draw_iter(img.enumerate_pixels().map(|(i, j, v)| {
            Pixel(
                Point::new(i as i32 + x, j as i32 + y),
                Rgb565::new(v[0] >> 3, v[1] >> 2, v[2] >> 3),
            )
        }));
        ui::Canvas(frame, p).text(10, 151, "Enlarge the code and step back", p.muted, false);
    } else {
        ui::Canvas(frame, p).text(10, 50, "Looking for camera...", p.ink, false);
    }
}
#[test]
fn decodes_wifi_share_image() {
    let image = image_bytes(include_bytes!("../../tests/wifi-qr.png")).unwrap();
    let profile = crate::wifi::Profile::from_qr(&decode(&image).unwrap()).unwrap();
    assert_eq!(profile.ssid, "Paper Lantern");
    assert!(profile.hidden && profile.security == crate::wifi::Security::Open);
}
#[derive(Clone, Default)]
pub(crate) struct Scan {
    pub cancel: Arc<AtomicBool>,
    pub switch: Arc<AtomicBool>,
    pub multiple: Arc<AtomicBool>,
    pub preview: Arc<Mutex<Option<RgbImage>>>,
}
struct Capture {
    scan: Scan,
    end: Instant,
    result: Option<String>,
    decoder: Option<JoinHandle<Option<String>>>,
    sensor: Option<File>,
    red_site: u32,
    builtin_pass: usize,
    last_frame: Option<Instant>,
    last_adjust: Option<Instant>,
}
type Callback = extern "C" fn(&mut Capture, *const u8, u32, u32, u32, u32, u32, u32) -> i32;
unsafe extern "C" {
    fn vpn_raw10(sensor: i32, red_site: &mut u32) -> i32;
    fn vpn_usb(fd: i32) -> i32;
    fn vpn_sensor_ctrl(fd: i32, gain: i32, min: &mut i32, max: &mut i32, value: &mut i32) -> i32;
    fn vpn_set_ctrl(fd: i32, gain: i32, value: i32) -> i32;
    fn vpn_capture(fd: i32, raw: u32, ctx: *mut std::ffi::c_void, cb: Callback) -> i32;
}
extern "C" fn frame(
    ctx: &mut Capture,
    data: *const u8,
    len: u32,
    w: u32,
    h: u32,
    stride: u32,
    step: u32,
    offset: u32,
) -> i32 {
    if ctx.scan.cancel.load(Ordering::Relaxed)
        || ctx.scan.switch.load(Ordering::Relaxed)
        || Instant::now() >= ctx.end
    {
        return 1;
    }
    if ctx.decoder.as_ref().is_some_and(|job| job.is_finished()) {
        ctx.result = ctx.decoder.take().unwrap().join().ok().flatten();
        if ctx.result.is_some() {
            return 1;
        }
    }
    if data.is_null() || w == 0 || h == 0 || w > 1920 || h > 1232 {
        return 0;
    }
    if ctx
        .last_frame
        .is_some_and(|t| t.elapsed() < Duration::from_millis(50))
    {
        return 0;
    }
    ctx.last_frame = Some(Instant::now());
    let data = unsafe { std::slice::from_raw_parts(data, len as usize) };
    if let Some(sensor) = &ctx.sensor {
        if (w, h) != (1640, 1232)
            || stride < w / 4 * 5
            || u64::from(stride) * u64::from(h) > u64::from(len)
        {
            return 0;
        }
        // Sample one Bayer cell per LCD pixel. The sensor format gives the
        // red site's (x, y) parity as the low two bits.
        let thumb = RgbImage::from_fn(200, 150, |x, y| {
            let col = (x * w / 200) & !1;
            let row = (y * h / 150) & !1;
            let pos = (row * stride + col / 4 * 5 + col % 4) as usize;
            let next = pos + stride as usize;
            let cell = [data[pos], data[pos + 1], data[next], data[next + 1]];
            let r = ctx.red_site as usize;
            image::Rgb([cell[r], u8::midpoint(cell[r ^ 1], cell[r ^ 2]), cell[r ^ 3]])
        });
        let dump = if ctx.decoder.is_none() && dump_enabled() {
            Some([sensor_control(sensor, 0), sensor_control(sensor, 1)])
        } else {
            None
        };
        if ctx
            .last_adjust
            .is_none_or(|t| t.elapsed() >= Duration::from_millis(350))
        {
            adjust(sensor.as_raw_fd(), &thumb);
            ctx.last_adjust = Some(Instant::now());
        }
        *ctx.scan.preview.lock().unwrap() = Some(thumb);
        if ctx.decoder.is_none() {
            let raw = data[..(stride * h) as usize].to_vec();
            let pass = ctx.builtin_pass;
            ctx.builtin_pass = (pass + 1) % if cfg!(feature = "zbar") { 6 } else { 3 };
            let green_x = (ctx.red_site ^ (ctx.red_site >> 1) ^ 1) & 1;
            ctx.decoder = Some(std::thread::spawn(move || {
                let full = dump.map(|_| bayer_gray(&raw, w, h, stride, green_x));
                let start = Instant::now();
                let result = decode_builtin(&raw, w, h, stride, green_x, full.as_ref(), pass).ok();
                if let (Some(controls), Some(gray)) = (dump, full) {
                    let _ = dump_frame(
                        &raw,
                        &gray,
                        stride,
                        controls,
                        result.is_some(),
                        start.elapsed(),
                    );
                }
                result
            }));
        }
        return 0;
    }
    let image = if step == 0 {
        let Ok(image) = image_bytes(data) else {
            return 0;
        };
        image
    } else {
        if offset >= step || stride < step * w || u64::from(stride) * u64::from(h) > u64::from(len)
        {
            return 0;
        }
        GrayImage::from_fn(w, h, |x, y| {
            image::Luma([data[(y * stride + step * x + offset) as usize]])
        })
    };
    let scale = (320.0 / image.width() as f32).min(150.0 / image.height() as f32);
    let thumb = image::imageops::thumbnail(
        &image,
        (image.width() as f32 * scale).max(1.) as u32,
        (image.height() as f32 * scale).max(1.) as u32,
    );
    *ctx.scan.preview.lock().unwrap() = Some(image::DynamicImage::ImageLuma8(thumb).into_rgb8());
    if ctx.decoder.is_none() {
        ctx.decoder = Some(std::thread::spawn(move || decode(&image).ok()));
    }
    0
}

// CSI RAW10 packs the high bytes of four pixels first, then their low bits.
fn raw_pixel(bytes: &[u8], x: u32, y: u32, stride: u32) -> u8 {
    bytes[(y * stride + x / 4 * 5 + x % 4) as usize]
}

fn bayer_half(raw: &[u8], w: u32, h: u32, stride: u32, green_x: u32) -> GrayImage {
    GrayImage::from_fn(w / 2, h / 2, |x, y| {
        let a = raw_pixel(raw, 2 * x + green_x, 2 * y, stride);
        let b = raw_pixel(raw, 2 * x + (green_x ^ 1), 2 * y + 1, stride);
        image::Luma([u8::midpoint(a, b)])
    })
}

fn bayer_gray(raw: &[u8], w: u32, h: u32, stride: u32, green_x: u32) -> GrayImage {
    // Keep measured green sites. At the other sites interpolate between
    // green neighbours, reflecting at the sensor edges.
    GrayImage::from_fn(w, h, |x, y| {
        let value = if (x ^ y) & 1 == green_x {
            raw_pixel(raw, x, y, stride)
        } else {
            let left = if x == 0 { 1 } else { x - 1 };
            let right = if x + 1 == w { w - 2 } else { x + 1 };
            let up = if y == 0 { 1 } else { y - 1 };
            let down = if y + 1 == h { h - 2 } else { y + 1 };
            let sum = u16::from(raw_pixel(raw, left, y, stride))
                + u16::from(raw_pixel(raw, right, y, stride))
                + u16::from(raw_pixel(raw, x, up, stride))
                + u16::from(raw_pixel(raw, x, down, stride));
            ((sum + 2) / 4) as u8
        };
        image::Luma([value])
    })
}

fn decode_builtin(
    raw: &[u8],
    w: u32,
    h: u32,
    stride: u32,
    green_x: u32,
    full: Option<&GrayImage>,
    pass: usize,
) -> Result<String> {
    // Try each fallback on a fresh frame to avoid spending three passes
    // on one blurred or moving image.
    #[cfg(feature = "zbar")]
    if pass % 2 == 1 {
        let half = bayer_half(raw, w, h, stride, green_x);
        return monitor::recover(&half, pass / 2)
            .ok_or_else(|| io::Error::other("No readable QR code"));
    }
    #[cfg(feature = "zbar")]
    let pass = pass / 2;
    if pass == 2 {
        return match full {
            Some(gray) => decode(gray),
            None => decode(&bayer_gray(raw, w, h, stride, green_x)),
        };
    }
    let mut half = bayer_half(raw, w, h, stride, green_x);
    if pass == 1 {
        image::imageops::flip_horizontal_in_place(&mut half);
    }
    #[cfg(feature = "zbar")]
    if let Some(text) = monitor::read(&half) {
        return Ok(text);
    }
    decode(&half)
}

const DUMP_DIR: &str = "/run/zerodeck-qr";

fn dump_enabled() -> bool {
    fs::symlink_metadata("/run/zerodeck-qr-dump")
        .is_ok_and(|m| m.is_file() && m.uid() == 0 && m.mode() & 0o077 == 0)
}

fn sensor_control(sensor: &File, gain: i32) -> Option<i32> {
    let (mut lo, mut hi, mut val) = (0, 0, 0);
    (unsafe { vpn_sensor_ctrl(sensor.as_raw_fd(), gain, &mut lo, &mut hi, &mut val) } == 0)
        .then_some(val)
}

fn dump_frame(
    raw: &[u8],
    gray: &GrayImage,
    stride: u32,
    controls: [Option<i32>; 2],
    success: bool,
    elapsed: Duration,
) -> Result<()> {
    use std::sync::atomic::AtomicUsize;
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    if !dump_enabled() {
        return Ok(());
    }
    match fs::DirBuilder::new().mode(0o700).create(DUMP_DIR) {
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
        result => result?,
    }
    let meta = fs::symlink_metadata(DUMP_DIR)?;
    if !meta.is_dir() || meta.uid() != 0 || meta.mode() & 0o777 != 0o700 {
        return Err(io::Error::other("Invalid QR dump directory"));
    }
    let seq = NEXT.fetch_add(1, Ordering::Relaxed);
    let base = PathBuf::from(DUMP_DIR).join((seq % 10).to_string());
    let marker = base.with_extension("meta");
    match fs::remove_file(&marker) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => (),
        result => result?,
    }
    let write = |ext, data: &[u8]| -> Result<()> {
        if !dump_enabled() {
            return Err(io::Error::other("Capture disabled"));
        }
        let tmp = base.with_extension("tmp");
        let mut file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&tmp)?;
        file.write_all(data)?;
        fs::rename(tmp, base.with_extension(ext))
    };
    write("raw10", raw)?;
    write("gray", gray.as_raw())?;
    let [exposure, gain] = controls;
    let (w, h) = gray.dimensions();
    write("meta", format!("sequence={seq} width={w} height={h} stride={stride} exposure_lines={exposure:?} gain_register={gain:?} decoded={success} decode_ms={}\n", elapsed.as_millis()).as_bytes())
}

fn adjust(fd: i32, image: &RgbImage) {
    // Meter bright modules within the central third of the preview.
    let mut histogram = [0u32; 256];
    let mut count = 0;
    for y in (image.height() / 3..image.height() * 2 / 3).step_by(2) {
        for x in (image.width() / 3..image.width() * 2 / 3).step_by(2) {
            histogram[image.get_pixel(x, y)[1] as usize] += 1;
            count += 1;
        }
    }
    let mut cumulative = 0;
    let highlight = histogram
        .iter()
        .position(|&n| {
            cumulative += n;
            cumulative * 10 >= count * 9
        })
        .unwrap_or(255) as u32;
    if (168..=200).contains(&highlight) {
        return;
    }
    let control = |gain| {
        let (mut lo, mut hi, mut val) = (0, 0, 0);
        (unsafe { vpn_sensor_ctrl(fd, gain, &mut lo, &mut hi, &mut val) } == 0)
            .then_some((lo, hi, val))
    };
    let (Some((lo, hi, lines)), Some((glo, ghi, gain))) = (control(0), control(1)) else {
        return;
    };
    // IMX219 analogue gain is 256 / (256 - register). Prefer integration
    // time to gain. Limit each correction while queued frames catch up.
    let scale = (168.0 / highlight.saturating_sub(16).max(1) as f64).clamp(0.5, 2.0);
    let desired = lines as f64 * 256.0 / (256 - gain) as f64 * scale;
    let exposure = (desired.round() as i32).clamp(lo, hi);
    let new_gain = ((256.0 - 256.0 * exposure as f64 / desired).round() as i32).clamp(glo, ghi);
    unsafe {
        if exposure != lines {
            vpn_set_ctrl(fd, 0, exposure);
        }
        if new_gain != gain {
            vpn_set_ctrl(fd, 1, new_gain);
        }
    }
}

fn open_node(path: &std::path::Path) -> Result<File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
}

enum Camera {
    Builtin { video: PathBuf, sensor: PathBuf },
    Usb(PathBuf),
}

impl Camera {
    fn capture(&self, ctx: &mut Capture) -> Result<()> {
        let (path, raw) = match self {
            Self::Builtin { video, sensor } => {
                let sensor = open_node(sensor)?;
                let code = unsafe { vpn_raw10(sensor.as_raw_fd(), &mut ctx.red_site) };
                if code < 0 {
                    return Err(io::Error::other("Camera format unavailable"));
                }
                ctx.sensor = Some(sensor);
                (video, code as u32)
            }
            Self::Usb(video) => (video, 0),
        };
        let fd = open_node(path)?;
        let rc = unsafe { vpn_capture(fd.as_raw_fd(), raw, (ctx as *mut Capture).cast(), frame) };
        if rc < 0 {
            return Err(io::Error::other("Camera could not capture an image"));
        }
        Ok(())
    }
}

fn cameras() -> Result<Vec<Camera>> {
    let mut cameras = vec![];
    let (mut video, mut sensor) = (None, None);
    let Ok(nodes) = fs::read_dir("/sys/class/video4linux") else {
        return Ok(cameras);
    };
    for node in nodes.flatten() {
        let Ok(name) = fs::read_to_string(node.path().join("name")) else {
            continue;
        };
        let path = PathBuf::from("/dev").join(node.file_name());
        match name.trim() {
            "unicam-image" => video = Some(path),
            n if n.starts_with("imx219 ") => sensor = Some(path),
            _ if node.file_name().as_encoded_bytes().starts_with(b"video")
                && open_node(&path).is_ok_and(|f| unsafe { vpn_usb(f.as_raw_fd()) != 0 }) =>
            {
                cameras.push(Camera::Usb(path));
            }
            _ => {}
        }
    }
    if let (Some(video), Some(sensor)) = (video, sensor) {
        cameras.insert(0, Camera::Builtin { video, sensor });
    }
    Ok(cameras)
}

pub(crate) fn available() -> bool {
    cameras().is_ok_and(|c| !c.is_empty())
}

pub(crate) fn scan(scan: Scan) -> Result<String> {
    let cameras = cameras()?;
    if cameras.is_empty() {
        return Err(io::Error::other("No camera connected"));
    }
    scan.multiple.store(cameras.len() > 1, Ordering::Relaxed);
    let mut ctx = Capture {
        scan,
        end: Instant::now() + Duration::from_secs(90),
        result: None,
        decoder: None,
        sensor: None,
        red_site: 0,
        builtin_pass: 0,
        last_frame: None,
        last_adjust: None,
    };
    let mut index = 0;
    let mut failed = 0;
    loop {
        let result = cameras[index].capture(&mut ctx);
        ctx.sensor = None;
        if let Some(job) = ctx.decoder.take() {
            let _ = job.join();
        }
        if ctx.scan.cancel.load(Ordering::Relaxed) {
            return Err(io::Error::other("Scan cancelled"));
        }
        if let Some(text) = ctx.result.take() {
            return Ok(text);
        }
        if Instant::now() >= ctx.end {
            return Err(io::Error::other("Camera scan timed out"));
        }
        if ctx.scan.switch.swap(false, Ordering::Relaxed) {
            failed = 0;
        } else {
            failed += 1;
            if failed >= cameras.len() {
                return result.and(Err(io::Error::other("Camera stopped")));
            }
        }
        index = (index + 1) % cameras.len();
    }
}

#[test]
fn packed_bayer_uses_only_green_and_skips_padding() {
    let raw = [240, 20, 240, 60, 255, 99, 40, 0, 80, 0, 255, 99];
    assert_eq!(bayer_half(&raw, 4, 2, 6, 1).as_raw(), &[30, 70]);
    assert_eq!(
        bayer_gray(&raw, 4, 2, 6, 1).as_raw(),
        &[30, 20, 60, 60, 40, 40, 80, 70]
    );
    assert_eq!(bayer_half(&raw, 4, 2, 6, 0).as_raw(), &[120, 120]);
}

#[test]
fn reads_blurred_low_contrast_phone_code_in_either_direction() {
    let code = image_bytes(include_bytes!("../../tests/example-qr.png")).unwrap();
    for side in [410, 492, 574, 656] {
        let code = image::imageops::resize(&code, side, side, image::imageops::FilterType::Nearest);
        let code = image::imageops::blur(&code, 1.6);
        for mirrored in [false, true] {
            let mut raw = vec![87; 2050 * 1232];
            for (x, y, p) in code.enumerate_pixels() {
                let x = (1640 - side) / 2 + if mirrored { side - 1 - x } else { x };
                let y = (1232 - side) / 2 + y;
                raw[(y * 2050 + x / 4 * 5 + x % 4) as usize] =
                    75 + (u16::from(p[0]) * 56 / 255) as u8;
            }
            let text = (0..3)
                .find_map(|pass| decode_builtin(&raw, 1640, 1232, 2050, 1, None, pass).ok())
                .unwrap();
            assert_eq!(
                text,
                "[Interface]\nAddress = 192.0.2.1/32\n[Peer]\nEndpoint = example.invalid:51820\nAllowedIPs = 192.0.2.0/24"
            );
        }
    }
}
