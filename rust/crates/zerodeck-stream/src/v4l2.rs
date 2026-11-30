//! Single-memory-plane subset of the 64-bit Linux V4L2 multiplanar ABI.
use std::{
    fs::{File, OpenOptions},
    io,
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::fs::OpenOptionsExt,
    },
};

pub const OUTPUT: u32 = 10;
pub const CAPTURE: u32 = 9;
pub const MMAP: u32 = 1;
pub const DMABUF: u32 = 4;
pub const NV12: u32 = u32::from_le_bytes(*b"NV12");
pub fn device(path: &str) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
}
pub fn ioctl<T>(file: &File, dir: u32, n: u32, arg: &mut T) -> io::Result<()> {
    let cmd = (dir << 30) | ((size_of::<T>() as u32) << 16) | 0x5600 | n;
    if unsafe { libc::ioctl(file.as_raw_fd(), cmd as _, arg) } < 0 {
        let e = io::Error::last_os_error();
        if e.kind() == io::ErrorKind::WouldBlock {
            return Err(e);
        }
        return Err(io::Error::new(e.kind(), format!("VIDIOC {n}: {e}")));
    }
    Ok(())
}
#[repr(C)]
pub struct Format {
    kind: u32,
    pad: u32,
    pub width: u32,
    pub height: u32,
    pub fourcc: u32,
    field: u32,
    pub colorspace: u32,
    pub size: u32,
    pub stride: u32,
    rest: [u8; 172],
}
impl Format {
    pub fn new(kind: u32, width: u32, height: u32, fourcc: u32) -> Self {
        Self {
            kind,
            width,
            height,
            fourcc,
            field: 1,
            ..unsafe { std::mem::zeroed() }
        }
    }
    pub fn set(&mut self, f: &File) -> io::Result<()> {
        let wanted = self.fourcc;
        ioctl(f, 3, 5, self)?;
        if self.fourcc != wanted {
            return Err(io::Error::other("unsupported pixel format"));
        }
        Ok(())
    }
}
#[repr(C)]
#[derive(Default)]
struct Plane {
    used: u32,
    len: u32,
    memory: u64,
    offset: u32,
    reserved: [u32; 11],
}
#[repr(C)]
#[derive(Default)]
struct Buffer {
    index: u32,
    kind: u32,
    used: u32,
    flags: u32,
    field: u32,
    pad: u32,
    seconds: i64,
    micros: i64,
    timecode: [u32; 4],
    sequence: u32,
    memory: u32,
    planes: u64,
    count: u32,
    reserved: [u32; 2],
    tail: u32,
}
const _: () =
    assert!(size_of::<Format>() == 208 && size_of::<Buffer>() == 88 && size_of::<Plane>() == 64);
#[derive(Clone, Copy)]
pub struct Frame {
    pub index: usize,
    pub used: u32,
    pub timestamp: i64,
    pub flags: u32,
}
fn buffer(
    f: &File,
    n: u32,
    kind: u32,
    index: usize,
    memory: u32,
    plane: &mut Plane,
    time: i64,
) -> io::Result<Frame> {
    let mut b = Buffer {
        index: index as _,
        kind,
        memory,
        planes: plane as *mut _ as _,
        count: 1,
        seconds: time / 1_000_000,
        micros: time % 1_000_000,
        ..Default::default()
    };
    ioctl(f, 3, n, &mut b)?;
    Ok(Frame {
        index: b.index as _,
        used: plane.used,
        timestamp: b.seconds * 1_000_000 + b.micros,
        flags: b.flags,
    })
}
pub fn queue(f: &File, kind: u32, index: usize, used: u32, time: i64) -> io::Result<()> {
    buffer(
        f,
        15,
        kind,
        index,
        MMAP,
        &mut Plane {
            used,
            ..Default::default()
        },
        time,
    )
    .map(drop)
}
pub fn import(f: &File, fd: &File, used: u32, len: u32) -> io::Result<()> {
    buffer(
        f,
        15,
        OUTPUT,
        0,
        DMABUF,
        &mut Plane {
            used,
            len,
            memory: fd.as_raw_fd() as _,
            ..Default::default()
        },
        0,
    )
    .map(drop)
}
pub fn dequeue(f: &File, kind: u32, memory: u32) -> io::Result<Option<Frame>> {
    match buffer(f, 17, kind, 0, memory, &mut Plane::default(), 0) {
        Ok(b) => Ok(Some(b)),
        Err(e) if e.kind() == io::ErrorKind::WouldBlock => Ok(None),
        Err(e) => Err(e),
    }
}
pub fn request(f: &File, kind: u32, count: u32, memory: u32) -> io::Result<u32> {
    let mut args = [count, kind, memory, 0, 0];
    ioctl(f, 3, 8, &mut args)?;
    Ok(args[0])
}
pub fn stream(f: &File, mut kind: u32, on: bool) -> io::Result<()> {
    ioctl(f, 1, if on { 18 } else { 19 }, &mut kind)
}
pub struct Mapping {
    ptr: *mut u8,
    len: usize,
}
// Mappings have a unique owner. Only access a buffer after DQBUF.
unsafe impl Send for Mapping {}
impl Mapping {
    pub fn new(f: &File, offset: u64, len: usize) -> io::Result<Self> {
        let p = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                len,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                f.as_raw_fd(),
                offset as _,
            )
        };
        if p == libc::MAP_FAILED {
            return Err(io::Error::last_os_error());
        }
        Ok(Self { ptr: p.cast(), len })
    }
    pub fn bytes(&mut self) -> &mut [u8] {
        unsafe { std::slice::from_raw_parts_mut(self.ptr, self.len) }
    }
}
impl Drop for Mapping {
    fn drop(&mut self) {
        unsafe {
            libc::munmap(self.ptr.cast(), self.len);
        }
    }
}
pub fn mappings(f: &File, kind: u32, count: u32) -> io::Result<Vec<Mapping>> {
    (0..request(f, kind, count, MMAP)?)
        .map(|i| {
            let mut plane = Plane::default();
            buffer(f, 9, kind, i as _, MMAP, &mut plane, 0)?;
            Mapping::new(f, plane.memory, plane.len as _)
        })
        .collect()
}
pub fn export(f: &File, i: u32) -> io::Result<File> {
    let mut args = [0u32; 16];
    args[..4].copy_from_slice(&[CAPTURE, i, 0, libc::O_CLOEXEC as _]);
    ioctl(f, 3, 16, &mut args)?;
    Ok(unsafe { File::from_raw_fd(args[4] as _) })
}
pub fn now() -> i64 {
    let mut t = unsafe { std::mem::zeroed() };
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut t) };
    t.tv_sec * 1_000_000 + t.tv_nsec / 1000
}
pub fn poll(f: &File, events: i16, timeout: i32) -> io::Result<i16> {
    let mut p = libc::pollfd {
        fd: f.as_raw_fd(),
        events,
        revents: 0,
    };
    if unsafe { libc::poll(&mut p, 1, timeout) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(p.revents)
}
