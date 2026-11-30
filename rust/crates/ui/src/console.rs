use std::{
    fs::{self, File, OpenOptions},
    io,
    os::fd::{AsRawFd, FromRawFd},
};

use std::os::unix::fs::OpenOptionsExt;

pub struct Vt {
    file: File,
    desk_mode: Option<(libc::c_int, &'static std::path::Path)>,
}
const KEYBOARD_MODE: &str = "/run/zerodeck-desk.kbmode";
impl Vt {
    pub fn graphics() -> io::Result<Self> {
        Self::open(None)
    }
    pub fn desk(locked: &'static std::path::Path) -> io::Result<Self> {
        Self::open(Some(locked))
    }
    fn open(locked: Option<&'static std::path::Path>) -> io::Result<Self> {
        let name = fs::read_to_string("/sys/class/tty/tty0/active")?;
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NOCTTY)
            .open(format!("/dev/{}", name.trim()))?;
        let desk_mode = if let Some(marker) = locked {
            // Keep the original mode across a locked service restart. The
            // replacement process inherits K_OFF and the same graphics VT.
            let original = match fs::read(KEYBOARD_MODE) {
                Ok(bytes) => libc::c_int::from_ne_bytes(
                    bytes
                        .try_into()
                        .map_err(|_| io::Error::other("Invalid saved keyboard mode"))?,
                ),
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    let mut mode: libc::c_int = 0;
                    if unsafe { libc::ioctl(file.as_raw_fd(), 0x4b44, &mut mode) } < 0 {
                        return Err(io::Error::last_os_error());
                    }
                    fs::write(KEYBOARD_MODE, mode.to_ne_bytes())?;
                    mode
                }
                Err(e) => return Err(e),
            };
            if unsafe { libc::ioctl(file.as_raw_fd(), 0x4b45, 4) } < 0 {
                return Err(io::Error::last_os_error());
            }
            Some((original, marker))
        } else {
            None
        };
        let vt = Self { file, desk_mode };
        if unsafe { libc::ioctl(vt.file.as_raw_fd(), 0x4b3a, 1) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(vt)
    }
}
impl Drop for Vt {
    fn drop(&mut self) {
        if let Some((original, marker)) = self.desk_mode {
            if marker.try_exists().unwrap_or(true) {
                return;
            }
            unsafe {
                libc::ioctl(self.file.as_raw_fd(), 0x4b45, original);
            }
            let _ = fs::remove_file(KEYBOARD_MODE);
        }
        unsafe {
            libc::ioctl(self.file.as_raw_fd(), 0x4b3a, 0);
        }
    }
}

/// Block before entering graphics mode. A pending signal stays readable even
/// if it arrives between rendering and poll. The child clears its signal mask.
pub fn shutdown_fd() -> io::Result<File> {
    unsafe {
        let mut mask = std::mem::zeroed();
        libc::sigemptyset(&mut mask);
        for signal in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
            libc::sigaddset(&mut mask, signal);
        }
        if libc::sigprocmask(libc::SIG_BLOCK, &mask, std::ptr::null_mut()) < 0 {
            return Err(io::Error::last_os_error());
        }
        let fd = libc::signalfd(-1, &mask, libc::SFD_CLOEXEC);
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(File::from_raw_fd(fd))
    }
}

/// A standalone streaming client shares the active VT with a getty. Restore
/// both inherited modes, including KD_GRAPHICS when another owner set it.
pub struct StreamVt {
    file: File,
    mode: i32,
    keyboard: i32,
}
impl StreamVt {
    pub fn acquire() -> io::Result<Self> {
        let tty = fs::read_to_string("/sys/class/tty/tty0/active")?;
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NOCTTY)
            .open(format!("/dev/{}", tty.trim()))?;
        let mut mode = 0;
        let mut keyboard = 0;
        let fd = file.as_raw_fd();
        unsafe {
            if libc::flock(fd, libc::LOCK_EX | libc::LOCK_NB) < 0
                || libc::ioctl(fd, 0x4b3b, &mut mode) < 0
                || libc::ioctl(fd, 0x4b44, &mut keyboard) < 0
            {
                return Err(io::Error::last_os_error());
            }
        }
        let vt = Self {
            file,
            mode,
            keyboard,
        };
        unsafe {
            if libc::ioctl(fd, 0x4b45, 4) < 0 || libc::ioctl(fd, 0x4b3a, 1) < 0 {
                return Err(io::Error::last_os_error());
            }
        }
        Ok(vt)
    }
}
impl Drop for StreamVt {
    fn drop(&mut self) {
        unsafe {
            libc::ioctl(self.file.as_raw_fd(), 0x4b3a, self.mode);
            libc::ioctl(self.file.as_raw_fd(), 0x4b45, self.keyboard);
        }
    }
}
