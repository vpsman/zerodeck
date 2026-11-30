use std::{
    fs::File,
    io,
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::process::CommandExt,
    },
    process::{Child, Command, Stdio},
};

pub struct Pty {
    pub master: File,
    child: Option<Child>,
}
impl Pty {
    pub fn shell() -> io::Result<Self> {
        Self::command(Command::new("/bin/sh").arg("-l"))
    }
    pub fn command(cmd: &mut Command) -> io::Result<Self> {
        let size = libc::winsize {
            ws_row: super::ROWS,
            ws_col: super::COLS,
            ws_xpixel: 320,
            ws_ypixel: 170,
        };
        let (mut master, mut slave) = (-1, -1);
        if unsafe {
            libc::openpty(
                &mut master,
                &mut slave,
                std::ptr::null_mut(),
                std::ptr::null(),
                &size,
            )
        } < 0
        {
            return Err(io::Error::last_os_error());
        }
        let master = unsafe { File::from_raw_fd(master) };
        let slave = unsafe { File::from_raw_fd(slave) };
        for fd in [&master, &slave] {
            if unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) } < 0 {
                return Err(io::Error::last_os_error());
            }
        }
        if unsafe { libc::fcntl(master.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) } < 0 {
            return Err(io::Error::last_os_error());
        }
        cmd.env("TERM", "xterm-256color")
            .stdin(Stdio::from(slave.try_clone()?))
            .stdout(Stdio::from(slave.try_clone()?))
            .stderr(Stdio::from(slave));
        unsafe {
            cmd.pre_exec(|| {
                if libc::setsid() < 0 || libc::ioctl(0, libc::TIOCSCTTY, 0) < 0 {
                    return Err(io::Error::last_os_error());
                }
                let mut mask = std::mem::zeroed();
                libc::sigemptyset(&mut mask);
                if libc::sigprocmask(libc::SIG_SETMASK, &mask, std::ptr::null_mut()) < 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        Ok(Self {
            master,
            child: Some(cmd.spawn()?),
        })
    }
}
impl Drop for Pty {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            std::thread::spawn(move || child.wait());
        }
    }
}

#[test]
fn shell_has_a_controlling_terminal_and_the_panel_dimensions() {
    use std::{
        io::{Read, Write},
        time::{Duration, Instant},
    };
    let mut shell = Pty::shell().unwrap();
    shell
        .master
        .write_all(b"stty size </dev/tty; exit\n")
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut output = Vec::new();
    while Instant::now() < deadline {
        let mut fd = libc::pollfd {
            fd: shell.master.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        if unsafe { libc::poll(&mut fd, 1, 5000) } <= 0 {
            break;
        }
        let mut buf = [0; 1024];
        match shell.master.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => output.extend_from_slice(&buf[..n]),
            Err(e) if e.raw_os_error() == Some(libc::EIO) => break,
            Err(e) => panic!("{e}"),
        }
    }
    let output = String::from_utf8_lossy(&output);
    assert!(
        output.lines().any(|line| line.ends_with("17 53")),
        "{output}"
    );
}
