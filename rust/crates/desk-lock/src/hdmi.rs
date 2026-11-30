//! Legacy KMS uAPI from drm_mode.h. A lock owns one card fd. The future
//! streaming client must stop presenting and drop master before open(), and
//! reacquire master and modeset after this object drops.
use crate::monitor::Scene;
use std::{
    fs::{self, File, OpenOptions},
    io,
    os::fd::AsRawFd,
    path::PathBuf,
};
use ui::device::HdmiResolution;

#[repr(C)]
#[derive(Default, Clone, Copy, PartialEq, Eq)]
struct Mode {
    clock: u32,
    h: [u16; 5],
    v: [u16; 5],
    refresh: u32,
    flags: u32,
    kind: u32,
    name: [u8; 32],
}
#[repr(C)]
#[derive(Default)]
struct Connector {
    encoders: u64,
    modes: u64,
    properties: u64,
    values: u64,
    nm: u32,
    np: u32,
    ne: u32,
    encoder: u32,
    id: u32,
    kind: u32,
    index: u32,
    connection: u32,
    mm: [u32; 2],
    subpixel: u32,
    pad: u32,
}
#[repr(C)]
#[derive(Default)]
struct Resources {
    fb: u64,
    crtcs: u64,
    connectors: u64,
    encoders: u64,
    counts: [u32; 4],
    limits: [u32; 4],
}
#[repr(C)]
#[derive(Default)]
struct Crtc {
    connectors: u64,
    count: u32,
    id: u32,
    fb: u32,
    x: u32,
    y: u32,
    gamma: u32,
    valid: u32,
    mode: Mode,
}
#[repr(C)]
#[derive(Default)]
struct Dumb {
    height: u32,
    width: u32,
    bpp: u32,
    flags: u32,
    handle: u32,
    pitch: u32,
    size: u64,
}
fn ioctl<T>(f: &File, n: u8, arg: &mut T) -> io::Result<()> {
    let req = 0xc0006400u64 | (size_of::<T>() as u64) << 16 | n as u64;
    if unsafe { libc::ioctl(f.as_raw_fd(), req as _, arg) } < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}
pub struct Output {
    file: File,
    path: PathBuf,
    sink: Sink,
    crtc: Crtc,
    connector: u32,
    ptr: *mut u32,
    len: usize,
    stride: usize,
}
// CEA VIC 16 and 4, then DMT timings from drm_edid.c.
fn standard(r: HdmiResolution) -> Option<Mode> {
    use HdmiResolution::*;
    let (clock, h, v, flags) = match r {
        Size(1920, 1080) => (
            148500,
            [1920, 2008, 2052, 2200, 0],
            [1080, 1084, 1089, 1125, 0],
            5,
        ),
        Size(1280, 720) => (
            74250,
            [1280, 1390, 1430, 1650, 0],
            [720, 725, 730, 750, 0],
            5,
        ),
        Size(1024, 768) => (
            65000,
            [1024, 1048, 1184, 1344, 0],
            [768, 771, 777, 806, 0],
            10,
        ),
        Size(1280, 1024) => (
            108000,
            [1280, 1328, 1440, 1688, 0],
            [1024, 1025, 1028, 1066, 0],
            5,
        ),
        Size(1680, 1050) => (
            146250,
            [1680, 1784, 1960, 2240, 0],
            [1050, 1053, 1059, 1089, 0],
            6,
        ),
        Size(1600, 900) => (
            108000,
            [1600, 1624, 1704, 1800, 0],
            [900, 901, 904, 1000, 0],
            5,
        ),
        _ => return None,
    };
    let mut mode = Mode {
        clock,
        h,
        v,
        flags,
        refresh: 60,
        kind: 1 << 5,
        ..Default::default()
    };
    let label = r.label();
    let name = label.as_bytes();
    mode.name[..name.len()].copy_from_slice(name);
    Some(mode)
}

// CVT reduced blanking v1 uses a fixed 160-pixel horizontal blank and
// at least 460 microseconds of vertical blanking.
fn reduced(w: u16, h: u16, hz: u32, vsync: u16) -> Mode {
    let line_us = (1_000_000.0 / hz as f64 - 460.0) / f64::from(h);
    let total = h + ((460.0 / line_us) as u16 + 1).max(3 + vsync + 6);
    let mut mode = Mode {
        clock: ((f64::from(w + 160) * 1000.0 / line_us / 250.0) as u32) * 250,
        h: [w, w + 48, w + 80, w + 160, 0],
        v: [h, h + 3, h + 3 + vsync, total, 0],
        flags: 9,
        kind: 1 << 5,
        refresh: hz,
        ..Default::default()
    };
    let name = format!("{w}x{h}");
    mode.name[..name.len()].copy_from_slice(name.as_bytes());
    mode
}

#[derive(PartialEq, Eq)]
struct Sink {
    modes: Vec<Mode>,
    edid: Vec<u8>,
}

impl Sink {
    fn candidates(&self, choice: HdmiResolution) -> Vec<Mode> {
        use HdmiResolution::Size;
        let base = self.edid.get(..128).filter(|e| {
            e[..8] == [0, 255, 255, 255, 255, 255, 255, 0]
                && e.iter().fold(0u8, |s, b| s.wrapping_add(*b)) == 0
        });
        let mut modes;
        if let Some(e) = base {
            modes = self.modes.clone();
            let detail = &e[54..72];
            let native = if detail[..2] != [0, 0] && (e[24] & 2 != 0 || e[19] >= 4) {
                Some((
                    u16::from(detail[2]) + (u16::from(detail[4] & 0xf0) << 4),
                    u16::from(detail[5]) + (u16::from(detail[7] & 0xf0) << 4),
                ))
            } else {
                self.modes
                    .iter()
                    .find(|m| m.kind & 8 != 0)
                    .map(|m| (m.h[0], m.v[0]))
            };
            for t in e[38..54].as_chunks::<2>().0.iter().filter(|t| t[0] > 1) {
                let w = (u16::from(t[0]) + 31) * 8;
                let (h, vs) = match t[1] >> 6 {
                    0 if e[19] < 3 => (w, 10),
                    0 => (w * 10 / 16, 6),
                    1 => (w * 3 / 4, 4),
                    2 => (w * 4 / 5, 7),
                    _ => (w * 9 / 16, 5),
                };
                let hz = u32::from(t[1] & 63) + 60;
                if !modes
                    .iter()
                    .any(|m| m.clock <= 162000 && m.h[0] == w && m.v[0] == h && refresh(m) == hz)
                {
                    modes.push(reduced(w, h, hz, vs));
                }
            }
            modes.retain(|m| m.clock > 0 && m.clock <= 162000);
            modes.sort_by_key(|m| {
                let (w, h) = (m.h[0], m.v[0]);
                let preferred = native == Some((w, h))
                    && (m.kind & 8 != 0
                        || (m.clock == u32::from(u16::from_le_bytes([detail[0], detail[1]])) * 10));
                let aspect = native.is_some_and(|(x, y)| {
                    u32::from(w) * u32::from(y) == u32::from(h) * u32::from(x)
                });
                (
                    !preferred,
                    !aspect,
                    std::cmp::Reverse(u32::from(w) * u32::from(h)),
                    refresh(m).abs_diff(60),
                )
            });
        } else {
            modes = HdmiResolution::FALLBACK
                .into_iter()
                .filter_map(standard)
                .collect();
        }
        modes.sort_by_key(|m| choice != Size(m.h[0], m.v[0]));
        modes
    }
}
fn refresh(m: &Mode) -> u32 {
    let total = u32::from(m.h[3]) * u32::from(m.v[3]);
    if m.refresh != 0 || total == 0 {
        return m.refresh;
    }
    let numerator = u64::from(m.clock) * 1000 * if m.flags & 16 != 0 { 2 } else { 1 };
    let denominator =
        u64::from(total) * if m.flags & 32 != 0 { 2 } else { 1 } * u64::from(m.v[4].max(1));
    ((numerator + denominator / 2) / denominator) as u32
}
fn probe(file: &File, path: &std::path::Path, id: u32) -> io::Result<(Sink, Vec<u32>)> {
    // Request the cached mode count. A zero count forces an EDID reprobe on the DRM master.
    let mut first = Mode::default();
    let mut con = Connector {
        id,
        nm: 1,
        modes: (&raw mut first) as u64,
        ..Default::default()
    };
    ioctl(file, 0xa7, &mut con)?;
    let mut modes = vec![Mode::default(); con.nm.max(1) as usize];
    let mut encoders = vec![0u32; con.ne as usize];
    con.nm = modes.len() as u32;
    con.modes = modes.as_mut_ptr() as u64;
    con.encoders = encoders.as_mut_ptr() as u64;
    con.np = 0;
    ioctl(file, 0xa7, &mut con)?;
    if con.nm as usize > modes.len() || con.ne as usize > encoders.len() {
        return Err(io::ErrorKind::WouldBlock.into());
    }
    modes.truncate(con.nm as usize);
    encoders.truncate(con.ne as usize);
    encoders.insert(0, con.encoder);
    if con.connection != 1 {
        encoders.clear()
    }
    let edid = fs::read(path.join("edid"))?;
    Ok((Sink { modes, edid }, encoders))
}
fn connector() -> io::Result<Option<(String, PathBuf, u32, File)>> {
    for entry in fs::read_dir("/sys/class/drm")? {
        let path = entry?.path();
        let Some((card, _)) = path
            .file_name()
            .and_then(|s| s.to_str())
            .and_then(|s| s.split_once("-HDMI-"))
        else {
            continue;
        };
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(format!("/dev/dri/{card}"))?;
        let id = fs::read_to_string(path.join("connector_id"))?
            .trim()
            .parse()
            .map_err(io::Error::other)?;
        return Ok(Some((card.into(), path, id, file)));
    }
    Ok(None)
}
pub fn resolutions() -> io::Result<Vec<HdmiResolution>> {
    if let Some((_, path, id, file)) = connector()? {
        let (sink, enc) = probe(&file, &path, id)?;
        if !enc.is_empty() {
            let mut choices = vec![HdmiResolution::Auto];
            for m in sink.candidates(HdmiResolution::Auto) {
                let size = HdmiResolution::Size(m.h[0], m.v[0]);
                if !choices.contains(&size) {
                    choices.push(size)
                }
            }
            return Ok(choices);
        }
    }
    Ok(HdmiResolution::FALLBACK.to_vec())
}
impl Output {
    pub fn open(choice: HdmiResolution) -> io::Result<Option<Self>> {
        Self::open_scene(choice, None)
    }
    pub(crate) fn open_scene(
        choice: HdmiResolution,
        scene: Option<Scene>,
    ) -> io::Result<Option<Self>> {
        if let Some((card, path, id, file)) = connector()? {
            let (sink, encoders) = probe(&file, &path, id)?;
            if encoders.is_empty() {
                return Ok(None);
            }
            let mut res = Resources::default();
            ioctl(&file, 0xa0, &mut res)?;
            let mut crtcs = vec![0u32; res.counts[1] as usize];
            res.crtcs = crtcs.as_mut_ptr() as u64;
            res.counts = [0, crtcs.len() as u32, 0, 0];
            ioctl(&file, 0xa0, &mut res)?;
            let mut chosen = None;
            for eid in encoders.into_iter().filter(|&id| id != 0) {
                let mut enc = [eid, 0, 0, 0, 0];
                ioctl(&file, 0xa6, &mut enc)?;
                chosen = if enc[2] != 0 {
                    Some(enc[2])
                } else {
                    crtcs
                        .iter()
                        .enumerate()
                        .find(|(i, _)| *i < 32 && enc[3] & (1 << i) != 0)
                        .map(|(_, id)| *id)
                };
                if chosen.is_some() {
                    break;
                }
            }
            let crtc_id = chosen.ok_or_else(|| io::Error::other("No HDMI CRTC"))?;
            drop(file);
            let mut last_error = None;
            for mode in sink.candidates(choice) {
                match Self::activate(&card, &path, id, crtc_id, mode, scene) {
                    Ok(mut output) => {
                        output.sink = sink;
                        return Ok(Some(output));
                    }
                    Err(e) => last_error = Some(e),
                }
            }
            if let Some(e) = last_error {
                return Err(e);
            }
        }
        Ok(None)
    }
    fn activate(
        card: &str,
        status: &std::path::Path,
        id: u32,
        crtc_id: u32,
        mode: Mode,
        scene: Option<Scene>,
    ) -> io::Result<Self> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(format!("/dev/dri/{card}"))?;
        if unsafe { libc::ioctl(file.as_raw_fd(), 0x641e) } < 0 {
            return Err(io::Error::last_os_error());
        }
        let mut d = Dumb {
            width: mode.h[0].into(),
            height: mode.v[0].into(),
            bpp: 32,
            ..Default::default()
        };
        ioctl(&file, 0xb2, &mut d)?;
        let mut fb = [0, d.width, d.height, d.pitch, 32, 24, d.handle];
        ioctl(&file, 0xae, &mut fb)?;
        let mut map = [u64::from(d.handle), 0];
        ioctl(&file, 0xb3, &mut map)?;
        let ptr = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                d.size as _,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                file.as_raw_fd(),
                map[1] as _,
            )
        };
        if ptr == libc::MAP_FAILED {
            return Err(io::Error::last_os_error());
        }
        let mut output = Self {
            file,
            path: status.into(),
            sink: Sink {
                modes: vec![],
                edid: vec![],
            },
            connector: id,
            crtc: Crtc {
                id: crtc_id,
                fb: fb[0],
                valid: 1,
                count: 1,
                mode,
                ..Default::default()
            },
            ptr: ptr.cast(),
            len: d.size as _,
            stride: d.pitch as usize / 4,
        };
        output.show(scene);
        output.crtc.connectors = &output.connector as *const _ as u64;
        ioctl(&output.file, 0xa2, &mut output.crtc)?;
        Ok(output)
    }
    pub fn card(&self) -> &File {
        &self.file
    }
    pub fn disable(&mut self) -> io::Result<()> {
        ioctl(
            &self.file,
            0xa2,
            &mut Crtc {
                id: self.crtc.id,
                ..Default::default()
            },
        )
    }
    pub fn crtc_id(&self) -> u32 {
        self.crtc.id
    }
    pub fn active_mode(&self) -> (u16, u16, u32) {
        (
            self.crtc.mode.h[0],
            self.crtc.mode.v[0],
            refresh(&self.crtc.mode),
        )
    }
    pub fn connected(&self) -> bool {
        probe(&self.file, &self.path, self.connector)
            .is_ok_and(|(sink, enc)| !enc.is_empty() && self.sink == sink)
    }
    pub(crate) fn show(&mut self, scene: Option<Scene>) {
        let (w, h) = (self.crtc.mode.h[0] as usize, self.crtc.mode.v[0] as usize);
        let pixels = unsafe { std::slice::from_raw_parts_mut(self.ptr, self.len / 4) };
        if let Some(scene) = scene {
            scene.render(pixels, w, h, self.stride)
        } else {
            pixels.fill(0)
        }
    }
}
impl Drop for Output {
    fn drop(&mut self) {
        unsafe {
            libc::munmap(self.ptr.cast(), self.len);
        }
    }
}

#[test]
fn standard_timing_fills_filtered_kernel_list() {
    let mut edid = vec![0u8; 128];
    edid[..8].copy_from_slice(&[0, 255, 255, 255, 255, 255, 255, 0]);
    edid[19] = 4;
    edid[38..40].copy_from_slice(&[209, 0]); // 1920x1200 at 60 Hz
    edid[54..56].copy_from_slice(&26780u16.to_le_bytes());
    edid[58] = 0xa0;
    edid[59] = 0x40;
    edid[61] = 0x60; // 2560x1600
    edid[127] = 0u8.wrapping_sub(edid.iter().fold(0u8, |s, b| s.wrapping_add(*b)));
    let hd = standard(HdmiResolution::Size(1920, 1080)).unwrap();
    let sink = Sink {
        edid,
        modes: vec![hd],
    };
    let modes = sink.candidates(HdmiResolution::Auto);
    assert_eq!(
        (modes[0].h[0], modes[0].v[0], modes[0].clock),
        (1920, 1200, 154000)
    );
    assert_eq!(modes.len(), 2);
    assert_eq!(
        sink.candidates(HdmiResolution::Size(1920, 1080))[0].v[0],
        1080
    );
    assert_eq!(
        Sink {
            edid: vec![],
            modes: vec![]
        }
        .candidates(HdmiResolution::Auto)[0]
            .v[0],
        1080
    );
}

#[test]
fn missing_edid_uses_standard_modes_over_kernel_fallback() {
    use HdmiResolution::{Auto, Size};
    let sink = Sink {
        edid: vec![],
        modes: vec![standard(Size(1024, 768)).unwrap()],
    };
    for (choice, w, h) in [(Auto, 1920, 1080), (Size(1280, 720), 1280, 720)] {
        let mode = sink.candidates(choice)[0];
        assert_eq!((mode.h[0], mode.v[0], refresh(&mode)), (w, h, 60));
    }
}

#[test]
fn valid_edid_prefers_native_mode_unless_overridden() {
    use HdmiResolution::{Auto, Size};
    let mut edid = vec![0u8; 128];
    edid[..8].copy_from_slice(&[0, 255, 255, 255, 255, 255, 255, 0]);
    // No detailed timing. Use the kernel's preferred mode.
    edid[127] = 6;
    let mut native = standard(Size(1280, 720)).unwrap();
    native.kind |= 8;
    let sink = Sink {
        edid,
        modes: vec![standard(Size(1920, 1080)).unwrap(), native],
    };
    assert_eq!(sink.candidates(Auto)[0].h[0], 1280);
    assert_eq!(sink.candidates(Size(1920, 1080))[0].h[0], 1920);
}
