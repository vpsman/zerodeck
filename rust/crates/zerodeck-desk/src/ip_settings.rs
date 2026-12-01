use crate::system;
use input::Key;
use linux_display::Frame;
use std::{
    fs, io,
    net::{IpAddr, Ipv4Addr},
    path::{Path, PathBuf},
    time::Instant,
};
use ui::{Canvas, Palette, fit};

#[derive(Default)]
struct Profile {
    mode: String,
    fields: [String; 3],
}

impl Profile {
    fn parse(text: &str) -> Self {
        let mut p = Self {
            mode: "dhcp".into(),
            ..Default::default()
        };
        for line in text.lines() {
            let Some((key, value)) = line.split('#').next().unwrap_or("").split_once('=') else {
                continue;
            };
            let value = value.trim().to_string();
            match key.trim() {
                "mode" => p.mode = value,
                "address" => p.fields[0] = value,
                "gateway" => p.fields[1] = value,
                "dns" => p.fields[2] = value,
                _ => {}
            }
        }
        p
    }
    fn validate(&self) -> Result<(), (usize, &'static str)> {
        if self.mode != "static" {
            return Ok(());
        }
        if !self.fields[0]
            .split_once('/')
            .is_some_and(|(address, prefix)| {
                address.parse::<Ipv4Addr>().is_ok() && prefix.parse::<u8>().is_ok_and(|n| n <= 32)
            })
        {
            return Err((0, "Enter an IPv4 address with /prefix"));
        }
        if !self.fields[1].is_empty() && self.fields[1].parse::<Ipv4Addr>().is_err() {
            return Err((1, "Enter an IPv4 gateway or leave blank"));
        }
        if !self.fields[2]
            .split_whitespace()
            .all(|s| s.parse::<IpAddr>().is_ok())
        {
            return Err((2, "Separate DNS addresses with spaces"));
        }
        Ok(())
    }
    fn save(&self, path: &Path) -> io::Result<()> {
        fs::create_dir_all(path.parent().unwrap())?;
        let tmp = path.with_extension(format!("tmp-{}", std::process::id()));
        fs::write(
            &tmp,
            format!(
                "mode={}\naddress={}\ngateway={}\ndns={}\n",
                self.mode, self.fields[0], self.fields[1], self.fields[2]
            ),
        )?;
        fs::rename(tmp, path)
    }
}

pub struct Page {
    pub wireless: bool,
    path: PathBuf,
    iface: &'static str,
    ssid: Option<String>,
    profile: Profile,
    selected: usize,
    edit: Option<String>,
    lease_page: bool,
    status: String,
    lease: Vec<(String, String)>,
    message: String,
    updated: Instant,
}
const FIELDS: [&str; 3] = ["Address (CIDR)", "Gateway", "DNS"];
impl Page {
    pub fn open(ssid: Option<&str>) -> io::Result<Self> {
        let path = ssid.map_or_else(
            || zerodeck_net::ethernet_profile("eth0"),
            zerodeck_net::wifi_profile,
        );
        let text = match fs::read_to_string(&path) {
            Ok(s) => s,
            Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(e),
        };
        let mut p = Self::new(ssid, path, Profile::parse(&text));
        p.refresh();
        Ok(p)
    }
    fn new(ssid: Option<&str>, path: PathBuf, profile: Profile) -> Self {
        Self {
            wireless: ssid.is_some(),
            path,
            iface: if ssid.is_some() { "wlan0" } else { "eth0" },
            ssid: ssid.map(str::to_owned),
            profile,
            selected: 0,
            edit: None,
            lease_page: false,
            status: String::new(),
            lease: vec![],
            message: String::new(),
            updated: Instant::now(),
        }
    }
    pub fn fixture(name: &str) -> Self {
        let mut page = Self::new(None, PathBuf::new(), Profile::parse("mode=dhcp"));
        page.status = "Link up".into();
        page.lease = vec![
            ("Remaining".into(), duration(3520)),
            ("Address".into(), "192.0.2.10/24".into()),
            ("Router".into(), "192.0.2.1".into()),
            ("DNS".into(), "192.0.2.1".into()),
            ("Domain".into(), "-".into()),
            ("DHCP server".into(), "192.0.2.1".into()),
            ("Lease".into(), duration(3600)),
            ("Obtained (UTC)".into(), "2026-12-01 09:00:00".into()),
        ];
        page.lease_page = name == "ethernet-lease";
        if name == "wifi-static" {
            page.wireless = true;
            page.profile.mode = "static".into();
            page.selected = 2;
            page.status = "Ready to configure".into();
        }
        page
    }
    fn refresh(&mut self) {
        let active = self.ssid.as_ref().is_none_or(|s| {
            fs::read_to_string(zerodeck_net::ASSOCIATION)
                .is_ok_and(|v| v.trim_end_matches('\n') == s)
        }) && fs::read_to_string(format!("/sys/class/net/{}/carrier", self.iface))
            .is_ok_and(|v| v.trim() == "1");
        self.status = if active {
            format!("Link up   {}", system::interface_ip(self.iface))
        } else {
            "Link down".into()
        };
        self.lease.clear();
        if active
            && let Ok(text) = fs::read_to_string(format!("/run/zerodeck/lease-{}", self.iface))
        {
            let get = |key| {
                text.lines()
                    .filter_map(|s| s.split_once('='))
                    .find(|(k, _)| *k == key)
                    .map_or("", |(_, v)| v)
            };
            let seconds = get("seconds").parse::<u64>().unwrap_or(0);
            let now = fs::read_to_string("/proc/uptime")
                .ok()
                .and_then(|s| s.split('.').next()?.parse().ok())
                .unwrap_or(0u64);
            let elapsed = now.saturating_sub(get("uptime").parse().unwrap_or(now));
            self.lease.push((
                "Remaining".into(),
                duration(seconds.saturating_sub(elapsed)),
            ));
            for (key, label) in [
                ("address", "Address"),
                ("router", "Router"),
                ("dns", "DNS"),
                ("domain", "Domain"),
                ("server", "DHCP server"),
                ("seconds", "Lease"),
                ("obtained_utc", "Obtained (UTC)"),
            ] {
                let value = get(key);
                if value.is_empty() {
                    self.lease.push((label.into(), "-".into()));
                } else if key == "obtained_utc" {
                    self.lease.push((label.into(), value.into()));
                } else if key == "seconds" {
                    self.lease.push((label.into(), duration(seconds)));
                } else {
                    for word in value.split_whitespace() {
                        self.lease.push((label.into(), word.into()));
                    }
                }
            }
        }
        self.updated = Instant::now();
    }
    pub fn tick(&mut self) -> bool {
        if self.updated.elapsed().as_secs() == 0 {
            return false;
        }
        self.refresh();
        true
    }
    fn save_row(&self) -> usize {
        if self.profile.mode == "static" { 5 } else { 2 }
    }
    fn toggle(&mut self) {
        self.profile.mode = if self.profile.mode == "static" {
            "dhcp"
        } else {
            "static"
        }
        .into();
    }
    pub fn key(&mut self, key: Key) -> bool {
        if let Some(value) = &mut self.edit {
            match key {
                Key::Escape => self.edit = None,
                Key::Enter => self.profile.fields[self.selected - 2] = self.edit.take().unwrap(),
                Key::Backspace => {
                    value.pop();
                }
                Key::Text(c) if c.is_ascii() && !c.is_ascii_control() && value.len() < 255 => {
                    value.push(c)
                }
                _ => {}
            }
            return false;
        }
        let max = if self.lease_page {
            self.lease.len().saturating_sub(1)
        } else {
            self.save_row()
        };
        self.selected = self.selected.min(max);
        self.message.clear();
        match key.menu_arrow() {
            Key::Escape if self.lease_page => {
                self.lease_page = false;
                self.selected = 0;
            }
            Key::Escape => return true,
            Key::Down => self.selected = (self.selected + 1).min(max),
            Key::Up => self.selected = self.selected.saturating_sub(1),
            _ if self.lease_page => {}
            Key::Enter if self.selected == 0 => self.lease_page = true,
            Key::Left | Key::Right | Key::Enter if self.selected == 1 => self.toggle(),
            Key::Enter if self.selected == self.save_row() => match self.profile.validate() {
                Err((field, msg)) => {
                    self.selected = 2 + field;
                    self.message = msg.into();
                }
                Ok(()) => match self.profile.save(&self.path) {
                    Ok(()) => self.message = "Saved".into(),
                    Err(e) => self.message = e.to_string(),
                },
            },
            Key::Enter => self.edit = Some(self.profile.fields[self.selected - 2].clone()),
            _ => {}
        }
        false
    }
    pub fn draw(&self, f: &mut Frame, p: Palette) {
        let mut c = Canvas(f, p);
        c.clear();
        if let Some(text) = &self.edit {
            c.dialog(FIELDS[self.selected - 2], "", Some(text), "Enter  Apply");
            return;
        }
        let title = if self.lease_page {
            "DHCP lease"
        } else if self.wireless {
            "Wi-Fi IP settings"
        } else {
            "Ethernet"
        };
        c.text(10, 4, title, p.accent, true);
        c.text(
            10,
            25,
            &fit(
                if self.message.is_empty() {
                    &self.status
                } else {
                    &self.message
                },
                300,
                false,
            ),
            p.ink,
            false,
        );
        let mut rows = vec![];
        if self.lease_page {
            rows.extend(self.lease.iter().map(|(k, v)| (k.as_str(), v.as_str())));
            if rows.is_empty() {
                rows.push(("No active lease", ""));
            }
        } else {
            rows.push((
                "DHCP lease",
                if self.lease.is_empty() {
                    "None"
                } else {
                    "View"
                },
            ));
            rows.push((
                "Mode",
                match self.profile.mode.as_str() {
                    "static" => "Static",
                    "off" => "Off",
                    _ => "DHCP",
                },
            ));
            if self.profile.mode == "static" {
                rows.extend(
                    FIELDS
                        .into_iter()
                        .zip(self.profile.fields.iter().map(String::as_str)),
                );
            }
            rows.push(("Save", ""));
        }
        let first = self.selected.min(rows.len() - 1).saturating_sub(5);
        for (i, (name, value)) in rows.into_iter().enumerate().skip(first).take(6) {
            let y = 43 + (i - first) as i32 * 21;
            let active = i == self.selected;
            c.row(y, 21, active);
            let ink = if active { p.focus_ink } else { p.ink };
            c.text(12, y + 4, name, ink, false);
            let value = fit(value, 285 - ui::body_width(name), false);
            c.text(306 - ui::body_width(&value), y + 4, &value, ink, false);
        }
    }
}
#[test]
fn validate_static_fields() {
    let mut p = Profile::parse("mode=static\naddress=not-an-address");
    assert_eq!(p.validate().unwrap_err().0, 0);
    p.fields[0] = format!("{}/24", Ipv4Addr::LOCALHOST);
    p.fields[1] = "invalid".into();
    assert_eq!(p.validate().unwrap_err().0, 1);
    p.fields[1].clear();
    p.fields[2] = "invalid".into();
    assert_eq!(p.validate().unwrap_err().0, 2);
    p.fields[2] = "::1".into();
    assert!(p.validate().is_ok());
}

/// A lease time as the largest two units, e.g. "58 min 40 s" or "2 h 5 min".
fn duration(seconds: u64) -> String {
    let (h, m, s) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    match (h, m) {
        (0, 0) => format!("{s} s"),
        (0, _) => format!("{m} min {s} s"),
        _ => format!("{h} h {m} min"),
    }
}

#[test]
fn lease_durations() {
    assert_eq!(duration(40), "40 s");
    assert_eq!(duration(3520), "58 min 40 s");
    assert_eq!(duration(86_400 + 300), "24 h 5 min");
}
