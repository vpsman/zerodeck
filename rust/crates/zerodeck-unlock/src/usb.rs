//! Test images only: take the passphrase remotely, so `zdctl` can unlock the
//! device after an update's reboot. Two transports carry the same protocol:
//! the USB gadget's serial port (USB switch at Slave) and TCP port
//! [`TCP_PORT`] on wired Ethernet (USB switch at Host).
//!
//! The device repeats `zerodeck-unlock: passphrase?` once a second while it
//! waits. The host sends `unlock PASSPHRASE` as one line; other lines are
//! ignored, since a host tty that still echoes would otherwise feed the
//! device its own prompts as passphrases. The device answers
//! `zerodeck-unlock: wrong` or `zerodeck-unlock: ok`. On first boot it also
//! sends `zerodeck-unlock: recovery KEY`.

use std::fs::OpenOptions;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub const MARKER: &str = "/etc/zerodeck-test-image";
const PORT: &str = "/dev/ttyGS0";
pub const TCP_PORT: u16 = 7476;

type Output = Box<dyn Write + Send>;

#[derive(Clone, Default)]
pub struct Usb {
    line: Arc<Mutex<Option<String>>>,
    /// The serial port's writer, while it is open (None after a hangup).
    serial: Arc<Mutex<Option<std::fs::File>>>,
    outputs: Arc<Mutex<Vec<Output>>>,
    asking: Arc<AtomicBool>,
}

impl Usb {
    /// Listen on the gadget's serial port and on TCP if this is a test
    /// image; otherwise a `Usb` that never delivers anything.
    pub fn start() -> Usb {
        let usb = Usb::default();
        if std::fs::metadata(MARKER).is_err() {
            return usb;
        }
        // The serial port appears whenever the gadget is made, which is only
        // at Slave and may be later than now: wait for it on its own thread,
        // so nothing here can hold up the TCP listener or the screen.
        let serial = usb.clone();
        std::thread::spawn(move || {
            loop {
                let port = match OpenOptions::new()
                    .read(true)
                    .write(true)
                    .custom_flags(libc::O_NOCTTY | libc::O_NONBLOCK)
                    .open(PORT)
                {
                    Ok(p) => p,
                    Err(_) => {
                        std::thread::sleep(Duration::from_secs(1));
                        continue;
                    }
                };
                unsafe {
                    let mut t: libc::termios = std::mem::zeroed();
                    if libc::tcgetattr(port.as_raw_fd(), &mut t) == 0 {
                        libc::cfmakeraw(&mut t);
                        libc::tcsetattr(port.as_raw_fd(), libc::TCSANOW, &t);
                    }
                }
                *serial.serial.lock().unwrap() = port.try_clone().ok();
                eprintln!("zerodeck-unlock: listening on {PORT}");
                // Returns when the gadget disconnects (the kernel hangs the
                // tty up); then open it afresh once it is back.
                serial.read_lines(port, true);
                *serial.serial.lock().unwrap() = None;
                eprintln!("zerodeck-unlock: {PORT} hung up");
                std::thread::sleep(Duration::from_secs(1));
            }
        });
        match TcpListener::bind(("0.0.0.0", TCP_PORT)) {
            Ok(listener) => {
                eprintln!("zerodeck-unlock: listening on TCP {TCP_PORT}");
                let net = usb.clone();
                std::thread::spawn(move || {
                    for conn in listener.incoming().flatten() {
                        if let Ok(out) = conn.try_clone() {
                            let _ = out.set_write_timeout(Some(Duration::from_secs(2)));
                            net.outputs.lock().unwrap().push(Box::new(out));
                        }
                        let reader = net.clone();
                        std::thread::spawn(move || reader.read_lines(conn, false));
                    }
                });
            }
            Err(e) => eprintln!("zerodeck-unlock: TCP {TCP_PORT}: {e}"),
        }
        let prompter = usb.clone();
        std::thread::spawn(move || {
            loop {
                if prompter.asking.load(Ordering::Relaxed)
                    && prompter.line.lock().unwrap().is_none()
                {
                    prompter.say("passphrase?");
                }
                std::thread::sleep(Duration::from_secs(1));
            }
        });
        usb
    }

    /// Collect `unlock ...` lines from one transport until it closes.
    /// `nonblocking` sources (the tty) are polled.
    fn read_lines(&self, mut src: impl Read, nonblocking: bool) {
        let mut pending = Vec::new();
        let mut buf = [0u8; 256];
        loop {
            // A non-blocking tty reports "no data" as WouldBlock; end of file
            // or another error means it was hung up (or the socket closed).
            let n = match src.read(&mut buf) {
                Ok(0) => return,
                Ok(n) => n,
                Err(e) if nonblocking && e.kind() == std::io::ErrorKind::WouldBlock => 0,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => 0,
                Err(_) => return,
            };
            if n == 0 {
                std::thread::sleep(Duration::from_millis(50));
                continue;
            }
            for &b in &buf[..n] {
                match b {
                    b'\n' | b'\r' => {
                        if let Some(pass) = pending.strip_prefix(b"unlock ") {
                            let s = String::from_utf8_lossy(pass).into_owned();
                            *self.line.lock().unwrap() = Some(s);
                        }
                        pending.clear();
                    }
                    _ if pending.len() < 1024 => pending.push(b),
                    _ => {}
                }
            }
        }
    }

    /// Prompt remote hosts while a passphrase field is on screen.
    pub fn asking(&self, on: bool) {
        self.asking.store(on, Ordering::Relaxed);
    }

    /// Whether a line is waiting.
    pub fn ready(&self) -> bool {
        self.line.lock().unwrap().is_some()
    }

    pub fn take(&self) -> Option<String> {
        self.line.lock().unwrap().take()
    }

    /// Send a message on every transport; drop ones that have gone away.
    pub fn say(&self, msg: &str) {
        let line = format!("zerodeck-unlock: {msg}\r\n");
        if let Some(port) = self.serial.lock().unwrap().as_mut() {
            // Non-blocking: a full buffer (nobody reading) just drops the line.
            let _ = port.write_all(line.as_bytes());
        }
        self.outputs
            .lock()
            .unwrap()
            .retain_mut(|o| o.write_all(line.as_bytes()).is_ok());
    }
}
