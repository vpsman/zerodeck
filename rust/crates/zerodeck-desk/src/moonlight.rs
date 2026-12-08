use input::Key;
use linux_display::Frame;
use std::{
    io::{BufRead, BufReader, Read},
    process::{Child, Command, Stdio},
    sync::mpsc::{self, Receiver},
    thread,
    time::{Duration, Instant},
};
use ui::{Canvas, fit};
use zerodeck_stream::settings::{KEYS, LABELS, Preferences};

const CLIENT: &str = "zerodeck-stream";
type Reply = Result<String, String>;
type AppList = Result<(bool, Vec<String>), String>;

fn message(detail: &str) -> String {
    let lower = detail.to_ascii_lowercase();
    if lower.contains("certificate changed") {
        "Certificate changed. Pair it again.".into()
    } else if lower.contains("pin") {
        "Pairing failed. Check the PIN.".into()
    } else if [
        "timed out",
        "unreachable",
        "refused",
        "resolve",
        "lookup",
        "no route",
    ]
    .iter()
    .any(|s| lower.contains(s))
    {
        "Host unreachable".into()
    } else {
        detail
            .trim()
            .trim_start_matches("zerodeck-stream: ")
            .to_owned()
    }
}

fn query(args: &[&str]) -> Reply {
    let out = ui::device::timed(CLIENT, "15")
        .args(args)
        .output()
        .map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim_end().into())
    } else {
        Err(message(&String::from_utf8_lossy(&out.stderr)))
    }
}

#[derive(Default, PartialEq, Eq)]
enum Page {
    #[default]
    Hosts,
    Settings,
    Address,
    CheckAddress,
    KeepAddress,
    Pin,
    Forget,
    Loading,
    Apps,
    Running,
    Starting,
    /// A stream plays on the monitor while the desk has the deck.
    Background,
    Error,
}

#[derive(Default)]
pub struct Picker {
    page: Page,
    prefs: Preferences,
    hosts: Vec<(String, String, String)>,
    apps: Vec<String>,
    selected: usize,
    address: String,
    original: Option<String>,
    check: Option<Receiver<Reply>>,
    pin: String,
    error: String,
    updated: Option<Instant>,
    list: Option<Receiver<Reply>>,
    probes: Option<Receiver<(usize, String)>>,
    lookup: Option<Receiver<AppList>>,
    job: Option<(Child, Receiver<String>)>,
    /// Whether `job` is a stream.
    stream: bool,
    start: Option<(Instant, Option<String>)>,
}

impl Picker {
    fn fail(&mut self, e: String) {
        self.error = e;
        self.page = Page::Error;
    }
    pub fn refresh(&mut self) {
        self.lookup = None;
        self.original = None;
        self.check = None;
        if ui::device::background_stream() {
            self.page = Page::Background;
            self.selected = 0;
            return;
        }
        self.page = Page::Hosts;
        self.updated = Some(Instant::now());
        let (tx, rx) = mpsc::channel();
        self.list = Some(rx);
        thread::spawn(move || {
            let _ = tx.send(query(&["hosts"]));
        });
    }
    fn listed(&mut self, list: String) {
        self.hosts = list
            .lines()
            .filter_map(|l| l.split_once('\t'))
            .map(|(addr, name)| (addr.into(), name.into(), "Checking".into()))
            .collect();
        self.selected = self.selected.min(self.hosts.len());
        let (tx, rx) = mpsc::channel();
        for (i, (address, _, _)) in self.hosts.iter().enumerate() {
            let address = address.clone();
            let tx = tx.clone();
            thread::spawn(move || {
                let state = match query(&["status", &address]) {
                    Ok(id) if id == "0" => "Online",
                    Ok(_) => "App running",
                    Err(e) if e.contains("ertificate") => "Pair it again",
                    Err(_) => "Offline",
                };
                let _ = tx.send((i, state.into()));
            });
        }
        self.probes = Some(rx);
    }
    fn save_address(&mut self) {
        use zerodeck_stream::hosts::{Store, dir};
        let Some(old) = &self.original else { return };
        match Store::new(dir()).change_address(old, &self.address) {
            Ok(()) => self.refresh(),
            Err(e) => self.fail(e.to_string()),
        }
    }

    fn checked_address(&mut self, result: Reply) {
        match result {
            Ok(_) => self.save_address(),
            Err(e) => {
                self.error = if e.contains("Certificate changed") {
                    "Different host certificate"
                } else {
                    "Could not reach paired host"
                }
                .into();
                self.page = Page::KeepAddress;
            }
        }
    }

    fn choose(&mut self) {
        self.page = Page::Loading;
        let (tx, rx) = mpsc::channel();
        self.lookup = Some(rx);
        let address = self.address.clone();
        thread::spawn(move || {
            let result = query(&["status", &address]).and_then(|id| {
                if id != "0" {
                    return Ok((true, vec![]));
                }
                let apps = query(&["apps", &address])?
                    .lines()
                    .filter_map(|l| l.split_once('\t').map(|(_, name)| name.into()))
                    .collect::<Vec<_>>();
                if apps.is_empty() {
                    Err("Host has no apps".into())
                } else {
                    Ok((false, apps))
                }
            });
            let _ = tx.send(result);
        });
    }
    fn run(&mut self, command: &str, arg: Option<&str>) {
        let mut cmd = if command == "stream" {
            Command::new(CLIENT)
        } else {
            ui::device::timed(CLIENT, "60")
        };
        let child = cmd
            .args([command, &self.address])
            .args(arg)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn();
        match child {
            Err(e) => self.fail(e.to_string()),
            Ok(mut child) => {
                let stderr = child.stderr.take().unwrap();
                let (tx, rx) = mpsc::channel();
                thread::spawn(move || {
                    let mut last = String::new();
                    for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                        last = line;
                    }
                    let _ = tx.send(message(&last));
                });
                self.job = Some((child, rx));
                self.stream = command == "stream";
            }
        }
    }
    /// Tell the background stream to come back to the deck (`f`) or end (`q`).
    fn order(&mut self, order: u8) {
        match desk_lock::stream_command(order, Duration::from_secs(3)) {
            // It asks the desk for the screen next.
            Ok(_) if order == b'f' => self.page = Page::Starting,
            Err(_) if ui::device::background_stream() => {
                self.fail("The stream did not answer".into())
            }
            _ => self.refresh(),
        }
    }
    pub fn poll(&mut self) -> bool {
        if matches!(self.page, Page::Starting | Page::Background) {
            let background = ui::device::background_stream();
            if self.page == Page::Starting && background {
                self.page = Page::Background;
                self.selected = 0;
                return true;
            }
            // A stream this desk started says why it ended, below.
            if self.page == Page::Background && !background && self.job.is_none() {
                self.refresh();
                return true;
            }
        }
        if let Some(result) = self.check.as_ref().and_then(|r| r.try_recv().ok()) {
            self.check = None;
            self.checked_address(result);
            return true;
        }
        let mut changed = false;
        if let Some(result) = self.list.as_ref().and_then(|r| r.try_recv().ok()) {
            self.list = None;
            if self.page == Page::Hosts {
                match result {
                    Ok(list) => self.listed(list),
                    Err(e) => self.fail(e),
                }
                changed = true;
            }
        }
        if let Some(rx) = &self.probes {
            for (i, state) in rx.try_iter() {
                self.hosts[i].2 = state;
                changed = true;
            }
        }
        if self.page == Page::Hosts
            && self
                .updated
                .is_some_and(|t| t.elapsed() > Duration::from_secs(15))
        {
            self.refresh();
            return true;
        }
        if let Some(result) = self.lookup.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.lookup = None;
            match result {
                Ok((running, apps)) => {
                    self.apps = apps;
                    self.selected = self
                        .apps
                        .iter()
                        .position(|a| a.eq_ignore_ascii_case("Desktop"))
                        .unwrap_or(0);
                    self.page = if running { Page::Running } else { Page::Apps };
                }
                Err(e) => self.fail(e),
            }
            return true;
        }
        if self
            .start
            .as_ref()
            .is_some_and(|(t, _)| t.elapsed() >= Duration::from_millis(1400))
        {
            let (_, app) = self.start.take().unwrap();
            self.run("stream", app.as_deref());
            return true;
        }
        if let Some((child, _)) = &mut self.job {
            match child.try_wait() {
                Ok(Some(status)) => {
                    let (_, rx) = self.job.take().unwrap();
                    if !status.success() {
                        let e = rx.try_recv().unwrap_or_default();
                        self.fail(if self.stream {
                            format!("Stream ended: {e}")
                        } else {
                            e
                        });
                    } else if self.page == Page::Loading {
                        self.choose()
                    } else {
                        self.refresh()
                    }
                    return true;
                }
                Err(e) => {
                    self.fail(e.to_string());
                    self.job = None;
                    return true;
                }
                _ => {}
            }
        }
        changed
    }
    pub fn key(&mut self, key: Key) -> bool {
        if self.page == Page::Background {
            match key.menu_arrow() {
                // The stream plays on. Moonlight comes back to this page.
                Key::Escape => return true,
                Key::Up => self.selected = 0,
                Key::Down => self.selected = 1,
                Key::Enter => self.order(if self.selected == 0 { b'f' } else { b'q' }),
                _ => {}
            }
            return false;
        }
        if key == Key::Escape {
            if self.page == Page::Hosts {
                return true;
            }
            if let Some((mut child, _)) = self.job.take() {
                let _ = child.kill();
                thread::spawn(move || child.wait());
            }
            self.start = None;
            self.refresh();
            return false;
        }
        if self.page == Page::Address {
            match key {
                Key::Text(c)
                    if !c.is_whitespace() && !c.is_control() && self.address.len() < 250 =>
                {
                    self.address.push(c)
                }
                Key::Backspace => {
                    self.address.pop();
                }
                Key::Enter if !self.address.is_empty() => {
                    if let Some(old) = self.original.clone() {
                        let address = self.address.clone();
                        let (tx, rx) = mpsc::channel();
                        self.check = Some(rx);
                        self.page = Page::CheckAddress;
                        thread::spawn(move || {
                            let _ = tx.send(query(&["status", &old, &address]));
                        });
                        return false;
                    }
                    let mut bytes = [0; 4];
                    if let Err(e) = std::fs::File::open("/dev/urandom")
                        .and_then(|mut f| f.read_exact(&mut bytes))
                    {
                        self.fail(e.to_string());
                        return false;
                    }
                    self.pin = format!("{:04}", u32::from_ne_bytes(bytes) % 10000);
                    self.page = Page::Pin;
                    self.run("pair", Some(&self.pin.clone()));
                }
                _ => {}
            }
            return false;
        }
        let len = match self.page {
            Page::Hosts => self.hosts.len() + 1,
            Page::Apps => self.apps.len(),
            Page::Running => 2,
            Page::Settings => KEYS.len() + 1,
            _ => 0,
        };
        match key.menu_arrow() {
            Key::Up if len > 0 => self.selected = self.selected.saturating_sub(1),
            Key::Down if len > 0 => self.selected = (self.selected + 1).min(len - 1),
            Key::Text('s' | 'S') if self.page == Page::Hosts => match Preferences::load() {
                Ok(prefs) => {
                    self.prefs = prefs;
                    self.selected = 0;
                    self.page = Page::Settings;
                }
                Err(e) => self.fail(e.to_string()),
            },
            direction @ (Key::Left | Key::Right | Key::Enter)
                if self.page == Page::Settings && self.selected < KEYS.len() =>
            {
                self.prefs
                    .step(self.selected, if direction == Key::Left { -1 } else { 1 });
                if let Err(e) = self.prefs.save() {
                    self.fail(e.to_string());
                }
            }
            Key::Text('e' | 'E')
                if self.page == Page::Hosts && self.selected < self.hosts.len() =>
            {
                self.address = self.hosts[self.selected].0.clone();
                self.original = Some(self.address.clone());
                self.page = Page::Address;
            }
            Key::Text('a' | 'A') if self.page == Page::Hosts => {
                self.address.clear();
                self.page = Page::Address;
            }
            Key::Backspace | Key::Delete
                if self.page == Page::Hosts && self.selected < self.hosts.len() =>
            {
                self.address = self.hosts[self.selected].0.clone();
                self.page = Page::Forget;
            }
            Key::Enter => match self.page {
                Page::Hosts => {
                    if let Some(host) = self.hosts.get(self.selected) {
                        self.address = host.0.clone();
                        self.choose()
                    } else {
                        self.address.clear();
                        self.page = Page::Address;
                    }
                }
                Page::KeepAddress => self.save_address(),
                Page::Forget => {
                    self.page = Page::Hosts;
                    self.run("forget", None);
                }
                Page::Running if self.selected == 1 => {
                    self.page = Page::Loading;
                    self.run("quit", None);
                }
                Page::Running | Page::Apps => {
                    let app = self.apps.get(self.selected).cloned();
                    self.page = Page::Starting;
                    self.start = Some((Instant::now(), app));
                }
                Page::Error => self.refresh(),
                _ => {}
            },
            _ => {}
        }
        false
    }
    pub fn draw(&self, c: &mut Canvas<'_, Frame>) {
        let caption = match self.page {
            Page::Address => {
                return c.dialog(
                    if self.original.is_some() {
                        "Edit host address"
                    } else {
                        "Add Moonlight host"
                    },
                    "Hostname or IP address",
                    Some(&self.address),
                    if self.original.is_some() {
                        "Enter  Save"
                    } else {
                        "Enter  Pair"
                    },
                );
            }
            Page::Forget => return c.dialog("Forget host?", &self.address, None, "Enter  Forget"),
            Page::Error => {
                return c.dialog(
                    "Moonlight",
                    &fit(&self.error, 284, false),
                    None,
                    "Enter  Hosts",
                );
            }
            Page::Starting => {
                c.context("Starting stream");
                c.text(15, 60, "Ctrl+Alt+Shift+Q to close", c.1.ink, true);
                c.text(15, 91, "Or hold Esc for 1 second", c.1.muted, false);
                c.text(
                    15,
                    119,
                    "On HDMI, Fn+Tab keeps it playing",
                    c.1.muted,
                    false,
                );
                c.text(15, 137, "and returns here", c.1.muted, false);
                return;
            }
            Page::KeepAddress => {
                return c.dialog(&self.error, "Esc reverts the address", None, "Enter  Keep");
            }
            Page::CheckAddress | Page::Loading => {
                c.context("Contacting host");
                c.text(15, 60, &fit(&self.address, 290, true), c.1.ink, true);
                c.text(12, 146, "Esc  Back", c.1.muted, false);
                return;
            }
            Page::Pin => {
                c.context("Enter this PIN on the host");
                c.large_digits(52, &self.pin);
                c.text(12, 143, "Esc  Cancel", c.1.muted, false);
                return;
            }
            Page::Settings => "Stream settings",
            Page::Hosts => "Moonlight hosts",
            Page::Apps => "Choose an app",
            Page::Running => "App running",
            Page::Background => "Streaming on HDMI",
        };
        c.context(caption);
        let labels: Vec<String> = match self.page {
            Page::Hosts => self
                .hosts
                .iter()
                .map(|(_, name, state)| format!("{}   {state}", fit(name, 160, false)))
                .chain(Some("Add host".into()))
                .collect(),
            Page::Settings => KEYS
                .iter()
                .zip(LABELS)
                .map(|(key, label)| {
                    let v = self.prefs.get(key);
                    if *key == "fps" && v == "60" {
                        return "60 fps   1080p drops frames".into();
                    }
                    if *key == "bitrate"
                        && let Ok(n) = v.parse::<u32>()
                    {
                        format!("{label}   {:.1} Mbps", f64::from(n) / 1000.)
                    } else {
                        format!("{label}   {v}")
                    }
                })
                .chain(Some("Codec   H.264".into()))
                .collect(),
            Page::Apps => self.apps.clone(),
            Page::Background => vec!["Return to stream".into(), "End stream".into()],
            _ => vec!["Resume".into(), "Quit app".into()],
        };
        let first = self.selected.saturating_sub(3);
        for (i, label) in labels.iter().enumerate().skip(first).take(4) {
            let y = 26 + (i - first) as i32 * 28;
            let active = i == self.selected;
            c.row(y, 26, active);
            c.text(
                14,
                y + 3,
                &fit(label, 290, false),
                if active { c.1.focus_ink } else { c.1.ink },
                false,
            );
        }
        c.text(
            12,
            146,
            if self.page == Page::Hosts {
                "A Add  E Edit  Del Forget  S Settings"
            } else if self.page == Page::Settings {
                "Left / Right  Change    Esc  Back"
            } else if self.page == Page::Background {
                "Enter  Select    Esc  Back"
            } else {
                "Enter  Select    Esc  Hosts"
            },
            c.1.muted,
            false,
        );
    }
    pub fn fixture(&mut self, name: &str) {
        self.hosts = vec![
            ("studio.local".into(), "Studio".into(), "Online".into()),
            ("apollo.local".into(), "Apollo".into(), "App running".into()),
        ];
        self.address = "studio.local".into();
        self.apps = vec!["Desktop".into(), "Games".into()];
        self.selected = 0;
        self.pin = "4826".into();
        self.error = "Certificate changed. Pair it again.".into();
        self.page = match name {
            "hosts" => Page::Hosts,
            "settings" => {
                self.prefs.set("fps", "60").expect("fixture frame rate");
                Page::Settings
            }
            "controls" => {
                self.selected = KEYS.len();
                Page::Settings
            }
            "edit" => {
                self.address = "192.0.2.10".into();
                self.original = Some(self.address.clone());
                Page::Address
            }
            "add" => Page::Address,
            "pin" => Page::Pin,
            "forget" => Page::Forget,
            "loading" => Page::Loading,
            "apps" => Page::Apps,
            "running" => Page::Running,
            "start" => Page::Starting,
            "background" => Page::Background,
            _ => Page::Error,
        };
    }
}
impl Drop for Picker {
    fn drop(&mut self) {
        if let Some((mut child, _)) = self.job.take() {
            let _ = child.kill();
            thread::spawn(move || child.wait());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edit_prefills_and_failed_checks_can_revert() {
        for (error, expected) in [
            ("Host unreachable", "Could not reach paired host"),
            (
                "Certificate changed. Pair it again.",
                "Different host certificate",
            ),
        ] {
            let mut picker = Picker::default();
            picker
                .hosts
                .push(("192.0.2.1".into(), "Desktop".into(), "Online".into()));
            picker.key(Key::Text('e'));
            assert!(picker.page == Page::Address);
            assert_eq!(picker.address, "192.0.2.1");
            picker.key(Key::Text('0'));
            picker.checked_address(Err(error.into()));
            assert!(picker.page == Page::KeepAddress);
            assert_eq!(picker.error, expected);
            picker.key(Key::Escape);
            assert!(picker.page == Page::Hosts);
            assert!(picker.original.is_none());
            assert_eq!(picker.hosts[0].0, "192.0.2.1");
        }
    }

    #[test]
    fn leaving_a_background_stream_does_not_end_it() {
        let mut picker = Picker::default();
        picker.page = Page::Background;
        let stream = Command::new("sleep").arg("60").spawn().unwrap();
        picker.job = Some((stream, mpsc::channel().1));
        picker.key(Key::Down);
        assert_eq!(picker.selected, 1);
        assert!(picker.key(Key::Escape));
        let (child, _) = picker.job.as_mut().unwrap();
        assert!(child.try_wait().unwrap().is_none());
        assert!(picker.page == Page::Background);
    }
}
