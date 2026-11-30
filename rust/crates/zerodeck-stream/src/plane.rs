//! NV12 overlay over the black primary framebuffer owned by desk-lock.
use crate::video::fit;
use desk_lock::hdmi::Output;
use std::{fs::File, io, os::fd::AsRawFd};
fn drm<T>(f: &File, n: u32, arg: &mut T) -> io::Result<()> {
    let cmd = 0xc0006400u32 | (size_of::<T>() as u32) << 16 | n;
    if unsafe { libc::ioctl(f.as_raw_fd(), cmd as _, arg) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
#[repr(C)]
#[derive(Default)]
struct Fb {
    id: u32,
    width: u32,
    height: u32,
    format: u32,
    flags: u32,
    handles: [u32; 4],
    pitches: [u32; 4],
    offsets: [u32; 4],
    modifiers: [u64; 4],
}
#[repr(C)]
#[derive(Default)]
struct Plane {
    id: u32,
    crtc: u32,
    fb: u32,
    possible: u32,
    gamma: u32,
    count: u32,
    formats: u64,
}
pub struct Overlay {
    output: Output,
    plane: u32,
    fbs: Vec<u32>,
    w: u32,
    h: u32,
}
impl Overlay {
    pub fn new(
        output: Output,
        bufs: &[File],
        stride: u32,
        rows: u32,
        w: u32,
        h: u32,
    ) -> io::Result<Self> {
        let f = output.card();
        // drm_mode_card_res has four pointers, then four counts and four limits.
        let mut resources = [0u64; 8];
        drm(f, 0xa0, &mut resources)?;
        let mut crtcs = vec![0u32; (resources[4] >> 32) as usize];
        resources = [0; 8];
        resources[1] = crtcs.as_mut_ptr() as _;
        resources[4] = (crtcs.len() as u64) << 32;
        drm(f, 0xa0, &mut resources)?;
        let crtc = crtcs
            .iter()
            .position(|&c| c == output.crtc_id())
            .ok_or_else(|| io::Error::other("missing HDMI CRTC"))?;
        let mut res = [0u64; 2];
        drm(f, 0xb5, &mut res)?;
        let mut ids = vec![0u32; res[1] as usize];
        res[0] = ids.as_mut_ptr() as _;
        drm(f, 0xb5, &mut res)?;
        let mut plane = None;
        for id in ids {
            let mut p = Plane {
                id,
                ..Default::default()
            };
            drm(f, 0xb6, &mut p)?;
            if p.possible & (1 << crtc) == 0 || p.fb != 0 {
                continue;
            }
            let mut formats = vec![0u32; p.count as usize];
            p.formats = formats.as_mut_ptr() as _;
            drm(f, 0xb6, &mut p)?;
            if formats.contains(&crate::v4l2::NV12) {
                plane = Some(id);
                break;
            }
        }
        let plane = plane.ok_or_else(|| io::Error::other("no free NV12 plane"))?;
        let mut fbs = Vec::new();
        for buf in bufs {
            let mut prime = [0, 0, buf.as_raw_fd() as u32];
            drm(f, 0x2e, &mut prime)?;
            let mut fb = Fb {
                width: w,
                height: h,
                format: crate::v4l2::NV12,
                handles: [prime[0], prime[0], 0, 0],
                pitches: [stride, stride, 0, 0],
                offsets: [0, stride * rows, 0, 0],
                ..Default::default()
            };
            let result = drm(f, 0xb8, &mut fb);
            unsafe {
                libc::ioctl(f.as_raw_fd(), 0x40086409, &[prime[0], 0]);
            }
            result?;
            fbs.push(fb.id)
        }
        let (dw, dh, hz) = output.active_mode();
        eprintln!("HDMI: {dw}x{dh}@{hz}, video {w}x{h}");
        Ok(Self {
            output,
            plane,
            fbs,
            w,
            h,
        })
    }
    pub fn last_vblank_us(&self) -> Option<i64> {
        // DRM_IOCTL_CRTC_GET_SEQUENCE reports the most recent first-pixel time.
        let mut seq = [u64::from(self.output.crtc_id()), 0, 0];
        drm(self.output.card(), 0x3b, &mut seq).ok()?;
        Some(seq[2] as i64 / 1000)
    }
    pub fn connected(&self) -> bool {
        self.output.connected()
    }
    pub fn show(&self, i: usize) -> io::Result<()> {
        let (dw, dh, _) = self.output.active_mode();
        let (x, y, w, h) = fit(self.w, self.h, dw.into(), dh.into());
        drm(
            self.output.card(),
            0xb7,
            &mut [
                self.plane,
                self.output.crtc_id(),
                self.fbs[i],
                0,
                x,
                y,
                w,
                h,
                0,
                0,
                self.h << 16,
                self.w << 16,
            ],
        )
    }
}
