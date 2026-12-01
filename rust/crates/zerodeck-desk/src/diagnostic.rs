use std::{
    io::{self, Read},
    process::Command,
};
use terminal::{Pty, Screen};

#[derive(Clone, Copy)]
pub enum Diagnostic {
    Ping,
    Traceroute,
}

impl Diagnostic {
    pub fn label(self) -> &'static str {
        match self {
            Self::Ping => "Ping",
            Self::Traceroute => "Traceroute",
        }
    }

    pub fn start(self, host: &str) -> io::Result<Output> {
        if host.is_empty()
            || host.starts_with('-')
            || !host
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b':' | b'-'))
        {
            return Err(io::Error::other("Enter a valid host or IP address"));
        }
        let applet = match self {
            Self::Ping => "ping",
            Self::Traceroute => "traceroute",
        };
        let pty = Pty::command(Command::new("/bin/busybox").args([applet, host]))?;
        Ok(Output {
            pty: Some(pty),
            screen: Screen::default(),
        })
    }
}

pub struct Output {
    pty: Option<Pty>,
    pub screen: Screen,
}

impl Output {
    pub fn running(&self) -> bool {
        self.pty.is_some()
    }

    pub fn poll(&mut self) -> bool {
        let Some(pty) = &mut self.pty else {
            return false;
        };
        let mut buf = [0; 4096];
        match pty.master.read(&mut buf) {
            Ok(0) => self.pty = None,
            Ok(n) => self.screen.feed(&buf[..n]),
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                ) =>
            {
                return false;
            }
            Err(e) => {
                if e.raw_os_error() != Some(libc::EIO) {
                    self.screen.feed(format!("\r\n{e}\r\n").as_bytes());
                }
                self.pty = None;
            }
        }
        true
    }
}

#[test]
fn rejects_empty_options_and_non_host_characters() {
    for host in ["", "-f", "two words", "a;b", "a/b", "é"] {
        assert!(
            Diagnostic::Ping
                .start(host)
                .is_err_and(|e| e.to_string().starts_with("Enter a valid"))
        );
    }
}
