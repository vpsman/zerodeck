use super::sound::run;
use std::{
    io::{self, Read, Write},
    process::{Child, Stdio},
    time::{Duration, Instant},
};
use terminal::{Pty, Screen};
#[derive(Default, Clone)]
pub struct Device {
    pub path: String,
    pub name: String,
    pub paired: bool,
    pub connected: bool,
}
#[derive(Default)]
pub struct Bluetooth {
    pub powered: bool,
    pub devices: Vec<Device>,
    pub scan: Option<Child>,
    pub pairing: Option<Pair>,
}
pub struct Pair {
    pty: Pty,
    path: String,
    deadline: Instant,
    command: Option<String>,
    buffer: String,
}
impl Bluetooth {
    pub fn refresh(&mut self) -> io::Result<()> {
        // The one-shot bluetoothctl client in BlueZ 5.86 suppresses stdout.
        // Read the ObjectManager snapshot from dbus-send, once for all devices.
        let dump = run(
            "dbus-send",
            &[
                "--system",
                "--print-reply",
                "--dest=org.bluez",
                "/",
                "org.freedesktop.DBus.ObjectManager.GetManagedObjects",
            ],
        )?;
        self.devices.clear();
        for object in dump.split("\n         object path \"").skip(1) {
            let Some((path, props)) = object.split_once("\"\n") else {
                continue;
            };
            let prop = |key: &str| {
                props
                    .lines()
                    .skip_while(|l| l.trim() != format!("string \"{key}\""))
                    .nth(1)
                    .and_then(|l| l.trim().strip_prefix("variant"))
                    .map(str::trim)
                    .unwrap_or("")
            };
            if path == "/org/bluez/hci0" {
                self.powered = prop("Powered") == "boolean true"
            }
            if path.starts_with("/org/bluez/hci0/dev_")
                && props.contains("string \"org.bluez.Device1\"")
            {
                self.devices.push(Device {
                    path: path.into(),
                    name: prop("Alias")
                        .trim_start_matches("string ")
                        .trim_matches('"')
                        .into(),
                    paired: prop("Paired") == "boolean true",
                    connected: prop("Connected") == "boolean true",
                });
            }
        }
        self.devices.sort_by(|a, b| {
            b.paired
                .cmp(&a.paired)
                .then(a.name.cmp(&b.name))
                .then(a.path.cmp(&b.path))
        });
        if let Some(child) = &mut self.scan
            && child.try_wait()?.is_some()
        {
            self.scan = None;
        }
        Ok(())
    }
    pub fn scan(&mut self) -> io::Result<()> {
        if self.scan.is_none() {
            self.scan = Some(
                ui::device::timed("bluetoothctl", "15")
                    .args(["--timeout", "12", "scan", "on"])
                    .stdout(Stdio::null())
                    .spawn()?,
            );
        }
        Ok(())
    }
    pub fn power(&self) -> io::Result<()> {
        bus(
            "/org/bluez/hci0",
            "org.freedesktop.DBus.Properties.Set",
            &[
                "string:org.bluez.Adapter1",
                "string:Powered",
                if self.powered {
                    "variant:boolean:false"
                } else {
                    "variant:boolean:true"
                },
            ],
        )
    }
    pub fn forget(d: &Device) -> io::Result<()> {
        bus(
            "/org/bluez/hci0",
            "org.bluez.Adapter1.RemoveDevice",
            &[&format!("objpath:{}", d.path)],
        )
    }
    pub fn action(&mut self, d: &Device) -> io::Result<()> {
        if d.connected {
            return bus(&d.path, "org.bluez.Device1.Disconnect", &[]);
        }
        if d.paired {
            return Self::connect(&d.path, false);
        }
        let addr = d.path.rsplit("dev_").next().unwrap_or("").replace('_', ":");
        let pty = Pty::command(
            ui::device::timed("bluetoothctl", "90").args(["--agent", "KeyboardDisplay"]),
        )?;
        self.pairing = Some(Pair {
            pty,
            path: d.path.clone(),
            deadline: Instant::now() + Duration::from_secs(90),
            command: Some(format!("pair {addr}\n")),
            buffer: String::new(),
        });
        Ok(())
    }
    fn connect(path: &str, connected: bool) -> io::Result<()> {
        bus(
            path,
            "org.freedesktop.DBus.Properties.Set",
            &[
                "string:org.bluez.Device1",
                "string:Trusted",
                "variant:boolean:true",
            ],
        )?;
        if connected {
            Ok(())
        } else {
            bus(path, "org.bluez.Device1.Connect", &[])
        }
    }
    pub fn pair_tick(&mut self, screen: &mut Screen) -> io::Result<Option<String>> {
        let Some(pair) = &mut self.pairing else {
            return Ok(None);
        };
        let mut bytes = [0; 8192];
        match pair.pty.master.read(&mut bytes) {
            Ok(0) => return Err(io::Error::other("Pairing agent closed")),
            Ok(n) => {
                screen.feed(&bytes[..n]);
                pair.buffer.push_str(&String::from_utf8_lossy(&bytes[..n]));
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
            Err(e) => return Err(e),
        }
        if pair.buffer.contains("Agent registered")
            && let Some(cmd) = pair.command.take()
        {
            pair.pty.master.write_all(cmd.as_bytes())?;
        }
        if pair.buffer.contains("Pairing successful") {
            let path = pair.path.clone();
            self.pairing = None;
            return Ok(Some(path));
        }
        if pair.buffer.contains("Failed to pair") || Instant::now() >= pair.deadline {
            return Err(io::Error::other("Pairing failed or timed out"));
        }
        if pair.buffer.len() > 32768 {
            pair.buffer = pair
                .buffer
                .chars()
                .rev()
                .take(1024)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect();
        }
        Ok(None)
    }
    pub fn finish_pair(&mut self, path: &str) -> io::Result<()> {
        self.refresh()?;
        let paired = self
            .devices
            .iter()
            .find(|d| d.path == path && d.paired)
            .ok_or_else(|| io::Error::other("BlueZ did not confirm pairing"))?;
        Self::connect(path, paired.connected)
    }
}
impl Drop for Bluetooth {
    fn drop(&mut self) {
        if let Some(mut child) = self.scan.take() {
            let _ = child.kill();
            std::thread::spawn(move || child.wait());
        }
    }
}
impl Pair {
    pub fn key(&mut self, key: input::Key) -> io::Result<()> {
        match key {
            input::Key::Enter => self.pty.master.write_all(b"\n"),
            input::Key::Backspace => self.pty.master.write_all(&[127]),
            input::Key::Text(c) if c.is_ascii_graphic() => self.pty.master.write_all(&[c as u8]),
            _ => Ok(()),
        }
    }
}
fn bus(path: &str, method: &str, args: &[&str]) -> io::Result<()> {
    let mut cmd = vec![
        "--system",
        "--print-reply",
        "--reply-timeout=10000",
        "--dest=org.bluez",
        path,
        method,
    ];
    cmd.extend(args);
    run("dbus-send", &cmd).map(drop)
}
