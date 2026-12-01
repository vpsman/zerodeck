mod form;
mod qr;
use form::{Form, Item};
use input::Key;
use linux_display::Frame;
use std::io::{Read, Write};
use std::{
    fs::{self, File, OpenOptions},
    io,
    os::{
        fd::AsRawFd,
        unix::fs::{MetadataExt, OpenOptionsExt},
    },
    path::PathBuf,
    process::Stdio,
    thread::JoinHandle,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const DROP: &str = "/data/home/deck/vpn";
type Result<T> = io::Result<T>;

fn vpn(args: &[&str], input: Option<&str>) -> Result<String> {
    let mut child = ui::device::timed("zerodeck-vpn", "20")
        .args(args)
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let sent = if let Some(text) = input {
        child.stdin.take().unwrap().write_all(text.as_bytes())
    } else {
        Ok(())
    };
    let out = child.wait_with_output()?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let message = err.trim().trim_start_matches("zerodeck-vpn: ");
        return Err(io::Error::other(if message.is_empty() {
            format!("{} failed ({})", args[0], out.status)
        } else {
            message.to_owned()
        }));
    }
    sent?;
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

#[derive(Clone)]
struct Server {
    name: String,
    kind: String,
    up: bool,
    auto: bool,
    stats: String,
}

fn quantity(n: u64) -> String {
    for (scale, unit) in [(1 << 30, "GiB"), (1 << 20, "MiB"), (1 << 10, "KiB")] {
        if n >= scale {
            return format!("{:.1}{unit}", n as f64 / scale as f64);
        }
    }
    format!("{n}B")
}

fn stats(name: &str) -> Result<String> {
    let data = vpn(&["info", name], None)?;
    let values: Vec<u64> = data
        .split_whitespace()
        .filter_map(|s| s.parse().ok())
        .collect();
    let &[last, rx, tx] = values.as_slice() else {
        return Err(io::Error::other("Invalid counters"));
    };
    let age = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
        .saturating_sub(last);
    let age = if last == 0 {
        "never".into()
    } else if age >= 86400 {
        format!("{}d", age / 86400)
    } else if age >= 3600 {
        format!("{}h", age / 3600)
    } else if age >= 60 {
        format!("{}m", age / 60)
    } else {
        format!("{age}s")
    };
    Ok(format!(
        "Handshake {age}   RX {}  TX {}",
        quantity(rx),
        quantity(tx)
    ))
}

fn servers_with_stats(counters: bool) -> Result<Vec<Server>> {
    let mut result = Vec::new();
    for line in vpn(&["list"], None)?.lines() {
        let mut fields = line.splitn(3, '\t');
        let (Some(name), Some(state), Some(kind)) = (fields.next(), fields.next(), fields.next())
        else {
            return Err(io::Error::other("Invalid server list"));
        };
        let up = state == "up";
        result.push(Server {
            name: name.into(),
            up,
            auto: kind.ends_with(" auto"),
            kind: kind
                .trim_end_matches(" auto")
                .replace("amneziawg", "AWG")
                .replace("wireguard", "WG"),
            stats: if counters && up {
                stats(name).unwrap_or_else(|_| "Counters unavailable".into())
            } else {
                String::new()
            },
        });
    }
    Ok(result)
}

fn servers() -> Result<Vec<Server>> {
    servers_with_stats(true)
}
pub fn summary() -> Result<String> {
    let active: Vec<_> = servers_with_stats(false)?
        .into_iter()
        .filter(|s| s.up)
        .collect();
    Ok(match active.as_slice() {
        [] => "Off".into(),
        [s] => s.name.clone(),
        many => format!("{} connected", many.len()),
    })
}

fn drop_dir() -> Result<File> {
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY)
        .open(DROP)
}
fn pinned(dir: &File) -> PathBuf {
    PathBuf::from(format!("/proc/self/fd/{}", dir.as_raw_fd()))
}
fn files() -> Result<Vec<String>> {
    let dir = drop_dir()?;
    let mut files = Vec::new();
    for entry in fs::read_dir(pinned(&dir))? {
        let e = entry?;
        if e.file_type()?.is_file()
            && let Ok(s) = e.file_name().into_string()
            && matches!(extension(&s).as_str(), "conf" | "png" | "jpg" | "jpeg")
        {
            files.push(s);
        }
    }
    files.sort();
    Ok(files)
}

fn extension(file: &str) -> String {
    file.rsplit_once('.')
        .map(|p| p.1.to_ascii_lowercase())
        .unwrap_or_default()
}
#[derive(Clone)]
struct DropFile {
    name: String,
    metadata: fs::Metadata,
}
fn import(file: &str) -> Result<Data> {
    let dir = drop_dir()?;
    let path = pinned(&dir).join(file);
    let input = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(&path)?;
    let meta = input.metadata()?;
    if !meta.is_file()
        || meta.uid() != fs::metadata("/data/home/deck")?.uid()
        || meta.len() > 8 * 1024 * 1024
    {
        return Err(io::Error::other("Use a deck-owned file under 8 MiB"));
    }
    let name: String = file
        .rsplit_once('.')
        .map(|p| p.0)
        .unwrap_or(file)
        .chars()
        .take(32)
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();

    let limit = if extension(file) == "conf" {
        1 << 20
    } else {
        8 << 20
    };
    let mut bytes = Vec::new();
    input.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(io::Error::other("Drop file too large"));
    }
    let text = if extension(file) == "conf" {
        String::from_utf8(bytes).map_err(io::Error::other)?
    } else {
        // timeout execs the binary by name, so resolve our executable first.
        let exe = std::env::current_exe()?;
        let mut child = ui::device::timed(
            exe.to_str()
                .ok_or_else(|| io::Error::other("Invalid executable path"))?,
            "12",
        );
        let mut proc = child
            .arg("--decode-vpn-qr")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let written = proc.stdin.take().unwrap().write_all(&bytes);
        let output = proc.wait_with_output()?;
        if !output.status.success() {
            return Err(io::Error::other(
                "No readable QR code or decoding timed out",
            ));
        }
        written?;
        String::from_utf8(output.stdout).map_err(io::Error::other)?
    };
    Ok(Data::Review(
        Box::new(Form {
            name,
            ..Form::from_config(&text)
        }),
        Some(DropFile {
            name: file.into(),
            metadata: meta,
        }),
    ))
}
fn cleanup(file: DropFile) -> Result<()> {
    let dir = drop_dir()?;
    let path = pinned(&dir).join(file.name);
    let current = fs::symlink_metadata(&path)?;
    let identity = |m: &fs::Metadata| (m.dev(), m.ino(), m.ctime(), m.ctime_nsec());
    if identity(&current) != identity(&file.metadata) {
        return Err(io::Error::other("Drop file changed during review"));
    }
    fs::remove_file(path)
}

#[derive(Default)]
enum Page {
    #[default]
    List,
    Actions(String),
    Confirm(String),
    Files,
    Form,
    Input(Item, String),
    Public(String),
    Reconnect(String),
    Camera,
}
// A short-lived worker result; boxing the form would only add noise.
#[allow(clippy::large_enum_variant)]
enum Data {
    Servers(Vec<Server>),
    Files(Vec<String>),
    Review(Box<Form>, Option<DropFile>),
    Generated(String, String),
    Saved(String, bool, Option<String>),
    Public(String),
}

#[derive(Default)]
pub struct Vpn {
    page: Page,
    form: Form,
    source: Option<DropFile>,
    field_error: Option<(usize, String)>,
    scan: Option<qr::Scan>,
    preview: Option<image::RgbImage>,
    client_key: String,
    index: usize,
    servers: Vec<Server>,
    files: Vec<String>,
    job: Option<JoinHandle<Result<Data>>>,
    message: String,
    refresh: Option<Instant>,
}
impl Vpn {
    fn start(&mut self, task: impl FnOnce() -> Result<Data> + Send + 'static) {
        self.message.clear();
        self.job = Some(std::thread::spawn(task));
    }
    pub fn scanning(&self) -> bool {
        self.scan.is_some()
    }
    pub fn close_camera(&mut self) {
        if let Some(scan) = self.scan.take() {
            scan.cancel
                .store(true, std::sync::atomic::Ordering::Relaxed);
            self.job.take();
            self.open();
        }
    }
    pub fn open(&mut self) {
        self.field_error = None;
        self.form = Form::default();
        self.source = None;
        self.preview = None;
        self.client_key.clear();
        self.page = Page::List;
        self.index = 0;
        if self.job.is_none() {
            self.start(|| servers().map(Data::Servers));
        }
    }
    pub fn poll(&mut self) -> bool {
        let preview = self
            .scan
            .as_ref()
            .and_then(|s| s.preview.try_lock().ok()?.take());
        let changed = preview.is_some();
        if changed {
            self.preview = preview;
        }
        if self.job.as_ref().is_some_and(|j| j.is_finished()) {
            match self
                .job
                .take()
                .unwrap()
                .join()
                .unwrap_or_else(|_| Err(io::Error::other("VPN worker stopped")))
            {
                Ok(Data::Servers(v)) => self.servers = v,
                Ok(Data::Files(v)) => self.files = v,
                Ok(Data::Review(f, file)) => {
                    self.form = *f;
                    self.source = file;
                    self.page = Page::Form;
                    self.scan = None;
                    self.preview = None;
                    self.index = 0;
                }
                Ok(Data::Generated(key, public)) => {
                    if let Some(field) = self
                        .form
                        .items()
                        .into_iter()
                        .find(|i| i.label() == "PrivateKey")
                    {
                        self.form.set(&field, &key);
                    }
                    self.form.public = public.clone();
                    self.page = Page::Public(public);
                }
                Ok(Data::Public(key)) => self.client_key = key,
                Ok(Data::Saved(name, up, warning)) => {
                    self.open();
                    if let Some(warning) = warning {
                        self.message = warning;
                    }
                    if up {
                        self.page = Page::Reconnect(name);
                    }
                }
                Err(e) => {
                    self.message = e.to_string();
                    if matches!(self.page, Page::Camera) {
                        self.scan = None;
                        self.preview = None;
                        self.page = Page::List;
                    }
                    if matches!(self.page, Page::Form)
                        && let Some(i) = self
                            .form
                            .items()
                            .iter()
                            .position(|it| self.message.contains(it.label()))
                    {
                        self.index = i;
                        self.field_error = Some((i, std::mem::take(&mut self.message)));
                    }
                }
            }
            self.index = self.index.min(self.rows().len().saturating_sub(1));
            self.refresh = Some(Instant::now() + Duration::from_secs(10));
            return true;
        }
        if matches!(self.page, Page::List)
            && self.message.is_empty()
            && self.job.is_none()
            && self.refresh.is_some_and(|t| Instant::now() >= t)
        {
            self.start(|| servers().map(Data::Servers));
        }
        changed
    }
    fn rows(&self) -> Vec<(String, String)> {
        let row = |s: &str| (s.to_owned(), String::new());
        match &self.page {
            Page::List => self
                .servers
                .iter()
                .map(|s| {
                    let detail = format!("   {}   {}", s.kind, if s.up { "up" } else { "down" });
                    let name = ui::fit(&s.name, 296 - ui::body_width(&detail), false);
                    (format!("{name}{detail}"), s.stats.clone())
                })
                .chain([row("Add server"), row("Import file"), row("Scan QR code")])
                .collect(),
            Page::Form => self
                .form
                .items()
                .iter()
                .enumerate()
                .map(|(index, i)| {
                    let v = self.form.value(i);
                    let detail = if *i == Item::Advanced {
                        if self.form.advanced { "Hide" } else { "Show" }.into()
                    } else if !v.is_empty() && matches!(i.label(), "PrivateKey" | "PresharedKey") {
                        "Set".into()
                    } else {
                        v
                    };
                    let label = match i {
                        Item::Field(section, key, _)
                            if *key == "PrivateKey" || *key == "PublicKey" =>
                        {
                            format!("{}   {key}", self.form.lines[*section])
                        }
                        _ => i.label().into(),
                    };
                    let detail = self
                        .field_error
                        .as_ref()
                        .filter(|(i, _)| *i == index)
                        .map(|(_, err)| err.clone())
                        .unwrap_or(detail);
                    (label, detail)
                })
                .collect(),
            Page::Input(..) | Page::Public(_) | Page::Camera => vec![],
            Page::Reconnect(_) => vec![row("Reconnect now"), row("Later")],
            Page::Files => self.files.iter().map(|s| row(s)).collect(),
            Page::Confirm(name) => vec![row("Cancel"), row(&format!("Remove {name}?"))],
            Page::Actions(name) => self
                .servers
                .iter()
                .find(|s| &s.name == name)
                .map(|s| {
                    vec![
                        row(if s.up { "Disconnect" } else { "Connect" }),
                        row(if s.auto {
                            "Auto-connect: on"
                        } else {
                            "Auto-connect: off"
                        }),
                        row("Remove"),
                        row("Edit server"),
                        row("Client public key"),
                    ]
                })
                .unwrap_or_default(),
        }
    }
    pub fn key(&mut self, key: Key) -> bool {
        if let Page::Input(item, value) = &mut self.page {
            match key {
                Key::Text(c @ ' '..='~') if value.len() < 8192 => value.push(c),
                Key::Backspace => {
                    value.pop();
                }
                Key::Enter => {
                    self.form.set(item, value);
                    self.field_error = None;
                    self.index = self.index.min(self.form.items().len() - 1);
                    self.page = Page::Form;
                }
                Key::Escape => self.page = Page::Form,
                _ => {}
            }
            return false;
        }
        if key == Key::Tab && matches!(self.page, Page::Camera) {
            if let Some(scan) = &self.scan
                && scan.multiple.load(std::sync::atomic::Ordering::Relaxed)
            {
                scan.switch
                    .store(true, std::sync::atomic::Ordering::Relaxed);
                self.preview = None;
            }
            return false;
        }
        if key == Key::Escape && matches!(self.page, Page::Camera) {
            self.close_camera();
            return false;
        }
        if self.job.is_some() {
            return false;
        }
        if key == Key::Escape {
            self.message.clear();
            if matches!(self.page, Page::Public(_)) {
                if self.form.lines.is_empty() {
                    self.open();
                } else {
                    self.page = Page::Form;
                }
                return false;
            }
            if matches!(self.page, Page::List) {
                return true;
            }
            if let Page::Confirm(name) = &self.page {
                self.page = Page::Actions(name.clone());
                self.index = 2;
            } else {
                self.open();
            }
            return false;
        }
        if !self.message.is_empty() {
            self.message.clear();
            return false;
        }
        match key.menu_arrow() {
            Key::Up => self.index = self.index.saturating_sub(1),
            Key::Down => self.index = (self.index + 1).min(self.rows().len().saturating_sub(1)),
            Key::Enter => match &self.page {
                Page::List => {
                    if let Some(s) = self.servers.get(self.index) {
                        let name = s.name.clone();
                        self.page = Page::Actions(name.clone());
                        self.client_key.clear();
                        self.start(move || {
                            vpn(&["pubkey", &name], None).map(|v| Data::Public(v.trim().into()))
                        });
                    } else if self.index == self.servers.len() {
                        self.form = Form::new();
                        self.page = Page::Form;
                    } else if self.index == self.servers.len() + 2 {
                        let scan = qr::Scan::default();
                        self.scan = Some(scan.clone());
                        self.page = Page::Camera;
                        self.start(move || {
                            qr::scan(scan)
                                .map(|text| Data::Review(Box::new(Form::from_config(&text)), None))
                        });
                    } else {
                        self.page = Page::Files;
                        self.start(|| files().map(Data::Files));
                    }
                    self.index = 0;
                }
                Page::Files => {
                    if let Some(file) = self.files.get(self.index).cloned() {
                        self.start(move || import(&file));
                    }
                }
                Page::Form => {
                    let item = self.form.items()[self.index].clone();
                    match item {
                        Item::Save => {
                            let f = self.form.clone();
                            let source = self.source.clone();
                            let up = self.servers.iter().any(|s| s.name == f.name && s.up);
                            self.start(move || {
                                vpn(
                                    &[
                                        "import",
                                        &f.name,
                                        if f.saved { "--replace" } else { "--new" },
                                    ],
                                    Some(&f.config()),
                                )?;
                                let warning =
                                    source.and_then(|file| cleanup(file).err()).map(|e| {
                                        format!("Server saved. Could not remove drop file: {e}")
                                    });
                                Ok(Data::Saved(f.name, up, warning))
                            });
                        }
                        Item::Advanced => {
                            // Opening the section moves to its first setting,
                            // which would otherwise appear below the screen.
                            self.form.advanced = !self.form.advanced;
                            if self.form.advanced {
                                self.index += 1;
                            }
                        }
                        Item::Generate => self.start(|| {
                            let key = vpn(&["genkey"], None)?;
                            let public = vpn(&["pubkey"], Some(&key))?;
                            Ok(Data::Generated(key.trim().into(), public.trim().into()))
                        }),
                        Item::Public => self.page = Page::Public(self.form.public.clone()),
                        Item::Name if self.form.saved => {}
                        _ => {
                            let v = self.form.value(&item);
                            self.page = Page::Input(item, v);
                        }
                    }
                }
                Page::Reconnect(name) => {
                    let name = name.clone();
                    self.page = Page::List;
                    if self.index == 0 {
                        self.start(move || {
                            vpn(&["up", &name], None)?;
                            servers().map(Data::Servers)
                        });
                    }
                    self.index = 0;
                }
                Page::Camera | Page::Public(_) | Page::Input(..) => {}
                Page::Actions(name) | Page::Confirm(name) => {
                    let Some(s) = self.servers.iter().find(|s| &s.name == name).cloned() else {
                        self.open();
                        return false;
                    };
                    let cmd = match (&self.page, self.index) {
                        (Page::Confirm(_), 0) => {
                            self.page = Page::Actions(s.name);
                            self.index = 2;
                            return false;
                        }
                        (Page::Confirm(_), _) => "remove",
                        (_, 0) if s.up => "down",
                        (_, 0) => "up",
                        (_, 1) => "auto",
                        (_, 3) => {
                            let public = self.client_key.clone();
                            self.start(move || {
                                let text = vpn(&["show", &s.name], None)?;
                                Ok(Data::Review(
                                    Box::new(Form {
                                        name: s.name,
                                        public,
                                        saved: true,
                                        ..Form::from_config(&text)
                                    }),
                                    None,
                                ))
                            });
                            return false;
                        }
                        (_, 4) => {
                            self.page = Page::Public(self.client_key.clone());
                            return false;
                        }
                        _ => {
                            self.page = Page::Confirm(s.name);
                            self.index = 0;
                            return false;
                        }
                    };
                    self.start(move || {
                        let mut args = vec![cmd, &s.name];
                        if cmd == "auto" {
                            args.push(if s.auto { "off" } else { "on" });
                        }
                        vpn(&args, None)?;
                        servers().map(Data::Servers)
                    });
                    self.page = Page::List;
                    self.index = 0;
                }
            },
            _ => {}
        }
        false
    }
    /// Sample servers and pages for the screenshot scenes.
    pub fn fixture(&mut self, name: &str) {
        *self = Self::default();
        let server = |name: &str, kind: &str, up: bool, auto: bool, stats: &str| Server {
            name: name.into(),
            kind: kind.into(),
            up,
            auto,
            stats: stats.into(),
        };
        self.servers = vec![
            server(
                "home",
                "AWG full",
                true,
                true,
                "Handshake 12s   RX 4.2MiB  TX 1.1MiB",
            ),
            server("office", "WG split", false, false, ""),
        ];
        self.files = vec!["example.conf".into(), "example-qr.png".into()];
        (self.page, self.index) = match name {
            "vpn-public" => (
                Page::Public("EXAMPLE-CLIENT-PUBLIC-KEY-FOR-DISPLAY-ONLY".into()),
                0,
            ),
            "vpn-reconnect" => (Page::Reconnect("example".into()), 0),
            "vpn-edit" => {
                self.form = Form::new();
                self.form.name = "example".into();
                self.form.saved = true;
                (Page::Form, 0)
            }
            "vpn-form" => {
                self.form = Form::new();
                (Page::Form, 0)
            }
            "vpn-advanced" => {
                self.form = Form::new();
                self.form.advanced = true;
                (Page::Form, 6)
            }
            "vpn-field" => (Page::Input(Item::Name, "example".into()), 0),
            "vpn-no-camera" => {
                self.message = "No camera connected".into();
                (Page::List, 0)
            }
            "vpn-actions" => (Page::Actions("home".into()), 0),
            "vpn-confirm" => (Page::Confirm("office".into()), 1),
            "vpn-import" => (Page::Files, 0),
            _ => (Page::List, 0),
        };
    }
    pub fn draw(&self, frame: &mut Frame) {
        let p = ui::Palette::MINT;
        let mut c = ui::Canvas(frame, p);
        c.clear();
        if !self.message.is_empty() {
            c.text(10, 5, "VPN error", p.accent, true);
            let mut line = String::new();
            let mut y = 34;
            for word in self.message.split_whitespace() {
                if ui::body_width(&format!("{line} {word}")) > 298 {
                    c.text(10, y, &line, p.ink, false);
                    y += 19;
                    line.clear();
                }
                if !line.is_empty() {
                    line.push(' ');
                }
                line.push_str(word);
            }
            c.text(10, y, &line, p.ink, false);
            return;
        }
        let rows = self.rows();
        let title = match &self.page {
            Page::Form => {
                if self.form.saved {
                    "Edit server"
                } else {
                    "Add server"
                }
            }
            Page::Input(item, value) => {
                c.text(10, 6, item.label(), p.accent, true);
                let (tail, _) = crate::passphrase::visible_tail(value, 280);
                c.row(52, 43, true);
                c.text(12, 64, &format!("{tail}_"), p.focus_ink, false);
                return;
            }
            Page::Public(key) => {
                c.text(10, 6, "Client public key", p.accent, true);
                for (i, part) in key.as_bytes().chunks(24).enumerate() {
                    c.text(
                        12,
                        55 + 24 * i as i32,
                        &String::from_utf8_lossy(part),
                        p.ink,
                        false,
                    );
                }
                return;
            }
            Page::Camera => {
                if let Some(img) = &self.preview {
                    use embedded_graphics::{pixelcolor::Rgb565, prelude::*};
                    let x = (320 - img.width() as i32) / 2;
                    let y = (150 - img.height() as i32).max(0) / 2;
                    let _ = frame.draw_iter(img.enumerate_pixels().map(|(i, j, v)| {
                        Pixel(
                            Point::new(i as i32 + x, j as i32 + y),
                            Rgb565::new(v[0] >> 3, v[1] >> 2, v[2] >> 3),
                        )
                    }));
                    ui::Canvas(frame, p).text(
                        10,
                        151,
                        "Enlarge the code and step back",
                        p.muted,
                        false,
                    );
                } else {
                    c.text(10, 50, "Looking for camera...", p.ink, false);
                }
                return;
            }
            Page::Reconnect(_) => "Apply changes?",
            Page::List => "VPN",
            Page::Files => "Import config",
            Page::Confirm(_) => "Confirm removal",
            Page::Actions(name) => name,
        };
        c.text(10, 4, &ui::fit(title, 240, true), p.accent, true);
        if self.job.is_some() {
            c.text(248, 8, "Working...", p.muted, false);
        }
        if matches!(self.page, Page::Files) && rows.is_empty() && self.job.is_none() {
            c.text(10, 50, "Drop config or QR image in ~/vpn/", p.muted, false);
        }
        let first = self.index.saturating_sub(2);
        for (i, (label, detail)) in rows.iter().enumerate().skip(first).take(3) {
            let y = 32 + (i - first) as i32 * 45;
            let focus = i == self.index;
            c.row(y, 43, focus);
            c.text(
                12,
                y + if detail.is_empty() { 12 } else { 3 },
                &ui::fit(label, 296, false),
                if focus { p.focus_ink } else { p.ink },
                false,
            );
            if !detail.is_empty() {
                c.text(
                    12,
                    y + 22,
                    &ui::fit(detail, 296, false),
                    if focus { p.focus_detail } else { p.muted },
                    false,
                );
            }
        }
    }
}

pub fn decode_stdin() -> Result<()> {
    let mut bytes = Vec::new();
    io::stdin().take((8 << 20) + 1).read_to_end(&mut bytes)?;
    let text = qr::decode(&qr::image_bytes(&bytes)?)?;
    io::stdout().write_all(text.as_bytes())
}
