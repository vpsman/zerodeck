use crate::diagnostic::{Diagnostic, Output};
use crate::{
    system::{self, Readings, Settings},
    wifi::{Network, Profile, Security, Wifi},
};
use input::Key;
use linux_display::Frame;
use std::{io, path::PathBuf};
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum View {
    Home,
    Terminal,
    CodeDeck,
    Moonlight,
    Media,
    Wifi,
    WifiActions,
    IpSettings,
    Vpn,
    Settings,
    Tools,
    Diagnostic,
    Monitor,
    Files,
    Power,
    About,
    Text,
}
enum Dialog {
    Ssid,
    Security(Profile),
    Hidden(Profile),
    Passphrase(Profile),
    Confirm(Profile),
    Date,
    Timezone,
    Password(Network),
    Forget(Network),
    Power(bool),
    BootSlot(system::Slots),
}
fn navigation_key(view: View, dialog: Option<&Dialog>, key: Key) -> Key {
    if view == View::Terminal
        || matches!(
            dialog,
            Some(
                Dialog::Password(_)
                    | Dialog::Passphrase(_)
                    | Dialog::Ssid
                    | Dialog::Timezone
                    | Dialog::Date
            )
        )
    {
        return key;
    }
    match key {
        Key::Text('l' | 'L') if view == View::Text => Key::PageUp,
        Key::Text('m' | 'M') if view == View::Text => Key::PageDown,
        _ => key.menu_arrow(),
    }
}

use crate::settings_menu::{self, Group, Reading, Row};
use ui::device::Adjustment::*;

pub struct Apps<R> {
    pub group: Option<Group>,
    pub bt_status: Reading,
    pub output_status: Reading,
    pub mic_status: Reading,
    pub vpn_status: Reading,
    pin_status: Reading,
    slots: Option<system::Slots>,
    pub view: View,
    diagnostic: Diagnostic,
    pub output: Option<Output>,
    vpn_return: View,
    pub vpn: crate::vpn::Vpn,
    pub media: crate::media::Media,
    pub moon: crate::moonlight::Picker,
    pub home: usize,
    pub settings: Settings,
    pub readings: R,
    pub wifi: Option<Wifi>,
    pub radio_on: bool,
    pub connected_id: Option<u32>,
    pub action_network: Option<Network>,
    pub ip_page: Option<crate::ip_settings::Page>,
    pub state: String,
    pub address: String,
    pub camera_available: bool,
    pub scan: Option<crate::vpn::qr::Scan>,
    scan_job: Option<std::thread::JoinHandle<io::Result<Profile>>>,
    pub networks: Vec<Network>,
    pub asleep: bool,
    pub lock: bool,
    pub(crate) editor: Option<desk_lock::Editor>,
    pub selected: usize,
    path: PathBuf,
    entries: Vec<(PathBuf, bool)>,
    file: PathBuf,
    offsets: Vec<u64>,
    next: u64,
    rows: Vec<String>,
    sample: system::Monitor,
    dialog: Option<Dialog>,
    input: String,
    /// Show the Wi-Fi passphrase as typed instead of masked (Tab toggles).
    reveal: bool,
    pub change: Option<crate::passphrase::Change>,
    pub notice: String,
    date: String,
    date_job: Option<std::thread::JoinHandle<String>>,
    set_date_job: Option<std::thread::JoinHandle<io::Result<()>>>,
    battery: String,
}
impl<R: Readings> Apps<R> {
    pub fn new(readings: R, settings: Settings) -> Self {
        Self {
            group: None,
            bt_status: Default::default(),
            output_status: Default::default(),
            mic_status: Default::default(),
            vpn_status: Default::default(),
            pin_status: Default::default(),
            slots: None,
            view: View::Home,
            diagnostic: Diagnostic::Ping,
            output: None,
            vpn_return: View::Home,
            vpn: Default::default(),
            media: Default::default(),
            moon: Default::default(),
            home: 0,
            settings,
            readings,
            wifi: None,
            radio_on: !std::path::Path::new(zerodeck_net::RADIO_OFF).exists(),
            connected_id: None,
            action_network: None,
            ip_page: None,
            state: "Offline".into(),
            address: "-".into(),
            camera_available: false,
            scan: None,
            scan_job: None,
            networks: vec![],
            asleep: false,
            lock: false,
            editor: None,
            selected: 0,
            path: "/".into(),
            entries: vec![],
            file: PathBuf::new(),
            offsets: vec![0],
            next: 0,
            rows: vec![],
            sample: Default::default(),
            dialog: None,
            input: String::new(),
            reveal: false,
            change: None,
            notice: String::new(),
            date: String::new(),
            date_job: None,
            set_date_job: None,
            battery: String::new(),
        }
    }
    pub fn clock(&mut self) {
        match self.readings.date(&self.settings.tz) {
            system::Date::Ready(s) => self.date = s,
            system::Date::Reading(handle) => self.date_job = Some(handle),
        }
        self.battery = self.readings.battery()
    }
    pub fn clock_busy(&self) -> bool {
        self.date_job.is_some() || self.set_date_job.is_some()
    }
    pub fn poll_clock(&mut self) -> bool {
        if self.set_date_job.as_ref().is_some_and(|j| j.is_finished()) {
            if let Err(e) = self.set_date_job.take().unwrap().join().unwrap() {
                self.notice = e.to_string();
            }
            self.clock();
            return true;
        }
        if self.date_job.as_ref().is_some_and(|j| j.is_finished()) {
            self.date = self.date_job.take().unwrap().join().unwrap();
            return true;
        }
        false
    }
    pub fn refresh_wifi(&mut self) -> io::Result<()> {
        if !self.radio_on {
            self.state = "Wi-Fi off".into();
            self.address = "-".into();
            self.networks.clear();
            self.connected_id = None;
            if self.view == View::Wifi {
                self.selected = 0;
            }
            return Ok(());
        }
        self.address = system::ip();
        if let Some(w) = &self.wifi {
            (self.state, self.connected_id) = w.status()?;
            if self.view == View::Wifi {
                let action = self.selected.checked_sub(1 + self.networks.len());
                let old = self
                    .selected
                    .checked_sub(1)
                    .and_then(|i| self.networks.get(i))
                    .map(|n| n.ssid.clone());
                self.networks = w.networks()?;
                self.selected = old
                    .and_then(|s| self.networks.iter().position(|n| n.ssid == s))
                    .map(|i| i + 1)
                    .unwrap_or_else(|| action.map_or(0, |i| self.networks.len() + 1 + i));
            }
        }
        Ok(())
    }
    pub fn monitor(&mut self) {
        self.sample = self.readings.monitor()
    }
    fn directory(&mut self, p: PathBuf) -> io::Result<()> {
        self.entries = self.readings.entries(&p)?;
        self.path = p;
        self.view = View::Files;
        self.selected = 0;
        Ok(())
    }
    fn page(&mut self, p: PathBuf, offset: u64) -> io::Result<bool> {
        let (rows, next) = self.readings.page(&p, offset)?;
        if rows.is_empty() && offset > 0 {
            return Ok(false);
        }
        self.rows = rows;
        self.next = next;
        self.file = p;
        self.view = View::Text;
        Ok(true)
    }
    pub fn draw(&self, f: &mut Frame, palette: ui::Palette) {
        use ui::{Canvas, body_width, fit};
        if let Some(editor) = &self.editor {
            editor.draw(f);
            return;
        }
        if self.view == View::Media {
            self.media.draw(f, palette);
            return;
        }
        if self.view == View::Diagnostic
            && let Some(output) = &self.output
        {
            output
                .screen
                .draw_colors(f, Some((palette.ink, palette.paper)))
                .unwrap();
            return;
        }
        let mut c = Canvas(f, palette);
        c.clear();
        if let Some(change) = &self.change {
            change.draw(&mut c);
            return;
        }
        if let Some(scan) = &self.scan {
            crate::vpn::qr::draw_preview(f, palette, scan.preview.lock().unwrap().as_ref());
            return;
        }
        if let Some(d) = &self.dialog {
            let mask;
            let detail_text;
            let slot_title;
            let (title, detail, input, action) = match d {
                Dialog::Ssid => (
                    "Add network",
                    "Network name (SSID)",
                    Some(self.input.as_str()),
                    "Enter  Next",
                ),
                Dialog::Security(p) => {
                    c.context(&format!("Security  -  {}", p.ssid));
                    for (i, mode) in Security::PRESETS.into_iter().enumerate() {
                        let y = 24 + i as i32 * 36;
                        let active = mode == p.security;
                        c.row(y, 33, active);
                        c.text(
                            15,
                            y + 9,
                            mode.form_name(),
                            if active {
                                palette.focus_ink
                            } else {
                                palette.ink
                            },
                            true,
                        );
                    }
                    return;
                }
                Dialog::Hidden(p) => (
                    "Hidden network?",
                    &*p.ssid,
                    Some(if p.hidden { "Yes" } else { "No" }),
                    "Enter  Next",
                ),
                Dialog::Confirm(p) => {
                    detail_text = format!(
                        "{}{}",
                        p.security.form_name(),
                        if p.hidden { "  Hidden" } else { "" }
                    );
                    (
                        "Save and join?",
                        &*p.ssid,
                        Some(detail_text.as_str()),
                        if matches!(d, Dialog::Passphrase(_)) {
                            "Enter  Next"
                        } else {
                            "Enter  Join"
                        },
                    )
                }
                Dialog::Password(Network { ssid, .. })
                | Dialog::Passphrase(Profile { ssid, .. }) => {
                    mask = if self.reveal {
                        self.input.clone()
                    } else {
                        "*".repeat(self.input.chars().count().min(31))
                    };
                    (
                        "Wi-Fi passphrase",
                        ssid.as_str(),
                        Some(mask.as_str()),
                        "Enter  Join",
                    )
                }
                Dialog::Date => (
                    "Local date and time",
                    "YYYY-MM-DD HH:MM",
                    Some(self.input.as_str()),
                    "Enter  Save",
                ),
                Dialog::Timezone => (
                    "Timezone",
                    "POSIX timezone",
                    Some(self.input.as_str()),
                    "Enter  Save",
                ),
                Dialog::Forget(n) => ("Forget network?", n.ssid.as_str(), None, "Enter  Forget"),
                Dialog::Power(true) => (
                    "Restart zerodeck?",
                    "The system will reboot.",
                    None,
                    "Enter  Restart",
                ),
                Dialog::Power(false) => (
                    "Shut down zerodeck?",
                    "The system will power off.",
                    None,
                    "Enter  Shut down",
                ),
                Dialog::BootSlot(slots) => {
                    slot_title = format!("Boot slot {}?", slots.other.to_ascii_uppercase());
                    (
                        slot_title.as_str(),
                        slots.other_version.as_str(),
                        None,
                        "Enter  Restart",
                    )
                }
            };
            let hint = match (d, self.reveal) {
                (Dialog::Password(_) | Dialog::Passphrase(_), false) => Some("Tab  Show"),
                (Dialog::Password(_) | Dialog::Passphrase(_), true) => Some("Tab  Hide"),
                (Dialog::Hidden(_), _) => Some("Left / Right"),
                _ => None,
            };
            c.dialog_hint(
                title,
                if self.notice.is_empty() {
                    detail
                } else {
                    &self.notice
                },
                input,
                hint,
                action,
            );
            return;
        }
        if !self.notice.is_empty() {
            c.context(&self.notice);
        }
        let top = if self.notice.is_empty() { 4 } else { 24 };
        match self.view {
            View::Terminal | View::CodeDeck | View::Media => (),
            View::Home if self.notice.is_empty() => c.launcher(
                self.home,
                self.date.split_whitespace().nth(1).unwrap_or("--:--"),
                &self.state,
                &self.battery,
            ),
            View::Home => c.text(8, 32, "Press a key to continue", palette.ink, false),
            View::Vpn => self.vpn.draw(f),
            View::Moonlight => self.moon.draw(&mut c),
            View::IpSettings => self.ip_page.as_ref().unwrap().draw(f, palette),
            View::WifiActions => {
                if self.notice.is_empty()
                    && let Some(n) = &self.action_network
                {
                    c.context(&fit(&n.ssid, 295, false));
                }
                for (i, name) in ["Disconnect", "IP settings", "Forget"]
                    .into_iter()
                    .enumerate()
                {
                    let y = 28 + 34 * i as i32;
                    let active = self.selected == i;
                    c.row(y, 31, active);
                    c.text(
                        15,
                        y + 8,
                        name,
                        if active {
                            palette.focus_ink
                        } else {
                            palette.ink
                        },
                        true,
                    );
                }
            }
            View::Wifi => {
                if self.notice.is_empty() {
                    c.context(&format!(
                        "{}  {}",
                        fit(&self.state, 292 - body_width(&self.address), false),
                        self.address
                    ));
                }
                let active = self.selected == 0;
                c.row(23, 26, active);
                let ink = if active {
                    palette.focus_ink
                } else {
                    palette.ink
                };
                c.text(14, 28, "Wi-Fi radio", ink, false);
                c.text(
                    274,
                    28,
                    if self.radio_on { "On" } else { "Off" },
                    ink,
                    false,
                );
                if !self.radio_on {
                    return;
                }
                if self.networks.is_empty() {
                    let scanning = self.state == "SCANNING";
                    c.text(
                        20,
                        134,
                        if scanning {
                            "Scanning for networks"
                        } else {
                            "No networks listed"
                        },
                        palette.ink,
                        true,
                    );
                    c.text(
                        20,
                        153,
                        if scanning {
                            "Waiting for scan results"
                        } else {
                            "Press R to scan"
                        },
                        palette.muted,
                        false,
                    );
                }
                let start = self.selected.saturating_sub(3);
                for (offset, label) in ["Add network", "Scan QR"]
                    .into_iter()
                    .take(1 + usize::from(self.camera_available))
                    .enumerate()
                {
                    let i = self.networks.len() + offset;
                    if (start..start + 3).contains(&i) {
                        let y = 53 + (i - start) as i32 * 38;
                        let active = self.selected == i + 1;
                        c.row(y, 34, active);
                        c.text(
                            15,
                            y + 9,
                            label,
                            if active {
                                palette.focus_ink
                            } else {
                                palette.ink
                            },
                            true,
                        );
                    }
                }
                for (i, n) in self.networks.iter().enumerate().skip(start).take(3) {
                    let y = 53 + (i - start) as i32 * 38;
                    let active = i + 1 == self.selected;
                    c.row(y, 34, active);
                    c.signal(14, y + 10, n.signal, active);
                    c.text(
                        45,
                        y + 9,
                        &fit(&n.ssid, 182, true),
                        if active {
                            palette.focus_ink
                        } else {
                            palette.ink
                        },
                        true,
                    );
                    let detail = if active {
                        palette.focus_detail
                    } else {
                        palette.muted
                    };
                    c.text(
                        235,
                        y + if n.saved.is_some() { 2 } else { 10 },
                        n.security.name(),
                        detail,
                        false,
                    );
                    if n.saved.is_some() {
                        c.text(
                            235,
                            y + 17,
                            if n.saved == self.connected_id {
                                "Connected"
                            } else {
                                "Saved"
                            },
                            detail,
                            false,
                        );
                    }
                }
            }
            View::Settings => {
                let s = &self.settings;
                let rows = Row::list(self.group);
                let height = if self.group.is_none() { 18 } else { 21 };
                let visible =
                    ((170 - top - if self.group.is_none() { 4 } else { 0 }) / height) as usize;
                let first = self.selected.saturating_sub(visible - 1);
                for (i, &row) in rows.iter().enumerate().skip(first).take(visible) {
                    let group_row = matches!(row, Row::Group(_));
                    let y = top + (i - first) as i32 * height + if group_row { 4 } else { 0 };
                    if row == Row::Group(Group::Display) {
                        c.box_at(13, y - 3, 293, 1, 0, palette.track);
                    }
                    c.row(y, height as u32, i == self.selected);
                    let name = row.label();
                    let value = match row {
                        Row::Bluetooth => self.bt_status.label(),
                        Row::Output => self.output_status.label(),
                        Row::Mic => self.mic_status.label(),
                        Row::Vpn => self.vpn_status.label(),
                        Row::Pin => self.pin_status.label(),
                        Row::Adjust(Brightness) => format!("{}%", s.brightness),
                        Row::Adjust(Volume) => format!("{}%", s.volume),
                        Row::Adjust(Dim) => format!("{} s", s.dim),
                        Row::Adjust(Blank) => format!("{} s", s.blank),
                        Row::Adjust(AutoLock) => ui::device::timeout_label(s.auto_lock),
                        Row::Adjust(Sleep) => ui::device::timeout_label(s.sleep),
                        Row::Adjust(RepeatDelay) => ui::device::repeat_delay_label(s.repeat_delay),
                        Row::Adjust(RepeatRate) => ui::device::repeat_rate_label(s.repeat_rate),
                        Row::Hdmi => s.hdmi.label(),
                        Row::Date => self.date.clone(),
                        Row::Timezone => s.tz.clone(),
                        Row::BootSlot => self.slots.as_ref().map_or_else(
                            || "...".into(),
                            |s| format!("Slot {}", s.running.to_ascii_uppercase()),
                        ),
                        _ => String::new(),
                    };
                    let detail = if i == self.selected {
                        palette.focus_detail
                    } else {
                        palette.muted
                    };
                    let end = if matches!(row, Row::Hdmi | Row::Adjust(_)) {
                        306
                    } else {
                        for offset in 0i32..4 {
                            c.box_at(301 + offset, y + 5 + offset, 2, 1, 0, detail);
                            c.box_at(301 + offset, y + 11 - offset, 2, 1, 0, detail);
                        }
                        295
                    };
                    let value = fit(&value, end - 21 - body_width(name), false);
                    c.text(
                        13,
                        y + 3,
                        name,
                        if i == self.selected {
                            palette.focus_ink
                        } else {
                            palette.ink
                        },
                        false,
                    );
                    c.text(end - body_width(&value), y + 3, &value, detail, false);
                }
            }
            View::Diagnostic => c.dialog(
                self.diagnostic.label(),
                if self.notice.is_empty() {
                    "Host or IP address"
                } else {
                    &self.notice
                },
                Some(&self.input),
                "Enter  Run",
            ),
            View::Tools | View::Power => {
                let names = if self.view == View::Tools {
                    ["Files", "Monitor", "Ping", "Traceroute"]
                } else {
                    ["Lock", "Sleep", "Restart", "Shut down"]
                };
                for (i, name) in names.iter().enumerate() {
                    let y = top + 4 + i as i32 * 35;
                    c.panel(6, y, 308, 32, i == self.selected);
                    let fg = if i == self.selected {
                        palette.focus_detail
                    } else {
                        palette.ink
                    };
                    c.text(20, y + 13, name, fg, true);
                    c.text(288, y + 13, ">", fg, true);
                }
            }
            View::Files | View::Text => {
                if self.notice.is_empty() {
                    c.context(
                        &if self.view == View::Files {
                            &self.path
                        } else {
                            &self.file
                        }
                        .display()
                        .to_string(),
                    );
                }
                if self.view == View::Files {
                    let start = self.selected.saturating_sub(6);
                    for (i, (p, dir)) in self.entries.iter().enumerate().skip(start).take(7) {
                        let y = 23 + (i - start) as i32 * 21;
                        c.row(y, 20, i == self.selected);
                        c.text(
                            12,
                            y + 3,
                            &fit(
                                &p.file_name().unwrap_or_default().to_string_lossy(),
                                275,
                                false,
                            ),
                            if i == self.selected {
                                palette.focus_ink
                            } else {
                                palette.ink
                            },
                            false,
                        );
                        if *dir {
                            c.text(
                                294,
                                y + 3,
                                ">",
                                if i == self.selected {
                                    palette.focus_ink
                                } else {
                                    palette.ink
                                },
                                false,
                            );
                        }
                    }
                    if self.entries.is_empty() {
                        c.text(12, 70, "Empty folder", palette.muted, true);
                    }
                } else {
                    for (i, s) in self.rows.iter().enumerate() {
                        c.text(
                            8,
                            24 + i as i32 * 20,
                            &fit(s, 304, false),
                            palette.ink,
                            false,
                        );
                    }
                }
            }
            View::About => {
                for (i, s) in self.rows.iter().enumerate() {
                    let y = top + 5 + i as i32 * 23;
                    if let Some((key, value)) = s.split_once("  ") {
                        c.text(12, y, key, palette.muted, false);
                        c.text(124, y, &fit(value, 188, false), palette.ink, false);
                    } else {
                        c.text(
                            12,
                            y,
                            s,
                            if i == 0 { palette.accent } else { palette.ink },
                            i == 0,
                        );
                    }
                }
            }
            View::Monitor => {
                let m = &self.sample;
                let y = top;
                c.panel(6, y, 151, 58, false);
                c.panel(162, y, 152, 58, false);
                c.text(14, y + 3, "CPU", palette.accent, true);
                for (i, v) in m.cores.iter().take(4).enumerate() {
                    let x = 14 + i as i32 * 35;
                    c.text(
                        x,
                        y + 23,
                        &v.map_or("--".into(), |v| format!("{v}%")),
                        palette.ink,
                        false,
                    );
                    c.box_at(x, y + 44, 29, 4, 2, palette.track);
                    if let Some(v) = v {
                        c.box_at(
                            x,
                            y + 44,
                            (29 * v.min(&100)).div_ceil(100) as u32,
                            4,
                            2,
                            palette.accent,
                        );
                    }
                }
                c.text(172, y + 3, "RAM", palette.accent, true);
                c.text(
                    172,
                    y + 23,
                    &format!("{} / {} MiB", m.used, m.total),
                    palette.ink,
                    false,
                );
                c.box_at(172, y + 44, 132, 4, 2, palette.track);
                if let Some(width) = (132 * m.used.min(m.total)).checked_div(m.total) {
                    c.box_at(172, y + 44, width as u32, 4, 2, palette.accent);
                }
                c.text(
                    10,
                    y + 65,
                    &format!(
                        "SoC {} C   Bat {}   Up {}",
                        m.temperature, m.battery, m.uptime
                    ),
                    palette.muted,
                    false,
                );
                let step = if top == 4 { 22 } else { 18 };
                for (i, (rss, name)) in m.processes.iter().enumerate() {
                    let yy = y + 84 + i as i32 * step;
                    let value = format!("{rss} KiB");
                    c.text(
                        12,
                        yy,
                        &fit(name, 286 - body_width(&value), false),
                        palette.ink,
                        false,
                    );
                    c.text(306 - body_width(&value), yy, &value, palette.muted, false);
                }
            }
        }
    }
    pub fn poll_settings(&mut self) -> bool {
        if let Some(done) = self.editor.as_mut().and_then(desk_lock::Editor::poll) {
            if done {
                self.editor = None;
                self.pin_status.refresh();
            }
            return true;
        }
        match self.group {
            None => {
                self.bt_status.poll(settings_menu::bluetooth)
                    | self.output_status.poll(|| settings_menu::route(false))
                    | self.mic_status.poll(|| settings_menu::route(true))
                    | self.vpn_status.poll(crate::vpn::summary)
            }
            Some(Group::Security) => self.pin_status.poll(|| {
                Ok(if desk_lock::pin::configured()? {
                    "Set"
                } else {
                    "No passcode set"
                }
                .into())
            }),
            _ => false,
        }
    }
    fn refresh_summary(&mut self) {
        self.bt_status.refresh();
        self.output_status.refresh();
        self.mic_status.refresh();
        self.vpn_status.refresh();
    }
    pub fn select_setting(&mut self, row: Row) {
        self.selected = Row::list(self.group)
            .iter()
            .position(|r| *r == row)
            .unwrap();
    }
    fn adjust(&mut self, row: Row, up: bool) -> io::Result<()> {
        if row == Row::Hdmi {
            let choices = desk_lock::resolutions()?;
            let n = choices.len();
            let current = choices.iter().position(|v| *v == self.settings.hdmi);
            let i = current.map_or(0, |i| (i + if up { 1 } else { n - 1 }) % n);
            self.settings.hdmi = choices[i];
            return self.settings.save();
        }
        if let Row::Adjust(setting) = row {
            self.settings.adjust(setting, up)?;
        }
        Ok(())
    }
    fn return_to_wifi(&mut self) -> io::Result<()> {
        self.view = View::Wifi;
        self.selected = 0;
        self.refresh_wifi()?;
        if let Some(n) = self.action_network.take() {
            self.selected = self
                .networks
                .iter()
                .position(|row| row.ssid == n.ssid)
                .map_or(0, |i| i + 1);
        }
        Ok(())
    }
    fn open_vpn(&mut self, return_to: View) {
        self.vpn_return = return_to;
        self.view = View::Vpn;
        self.vpn.open();
    }
    pub fn open(&mut self, i: usize) -> io::Result<()> {
        self.home = i;
        self.selected = 0;
        self.view = [
            View::CodeDeck,
            View::Moonlight,
            View::Terminal,
            View::Wifi,
            View::Tools,
            View::Vpn,
            View::Settings,
            View::Power,
        ][i];
        match self.view {
            View::Wifi if self.radio_on => {
                self.camera_available = crate::vpn::qr::available();
                if self.wifi.is_none() {
                    self.wifi = Some(Wifi::open()?)
                }
                self.refresh_wifi()?;
                self.wifi.as_ref().unwrap().scan()?
            }
            View::Vpn => self.open_vpn(View::Home),
            View::Settings => {
                self.group = None;
                self.refresh_summary();
                self.clock();
                if let Some(v) = ui::device::output_volume() {
                    self.settings.volume = v;
                }
            }
            View::Moonlight => self.moon.refresh(),
            _ => {}
        }
        Ok(())
    }
    fn connection(&self) -> io::Result<&Wifi> {
        self.wifi
            .as_ref()
            .ok_or_else(|| io::Error::other("R to reconnect"))
    }
    fn dialog_key(&mut self, key: Key) -> io::Result<()> {
        if key == Key::Escape {
            self.dialog = None;
            self.input.clear();
            self.reveal = false;
            return Ok(());
        }
        let d = self.dialog.as_mut().unwrap();
        match (d, key) {
            (Dialog::Security(p), Key::Up | Key::Down) => {
                let modes = Security::PRESETS;
                let index = modes.iter().position(|v| *v == p.security).unwrap();
                let next = if key == Key::Up {
                    index.saturating_sub(1)
                } else {
                    (index + 1).min(modes.len() - 1)
                };
                p.security = modes[next];
            }
            (Dialog::Hidden(p), Key::Left | Key::Right) => p.hidden = !p.hidden,
            _ => {}
        }
        let d = self.dialog.as_ref().unwrap();
        if key == Key::Enter {
            match d {
                Dialog::Ssid => {
                    self.dialog = Some(Dialog::Security(Profile::new(self.input.clone())?));
                    self.input.clear();
                    return Ok(());
                }
                Dialog::Security(_) | Dialog::Hidden(_) | Dialog::Passphrase(_) => {
                    self.dialog = Some(match self.dialog.take().unwrap() {
                        Dialog::Security(p) => Dialog::Hidden(p),
                        Dialog::Hidden(p) if p.security == Security::Open => Dialog::Confirm(p),
                        Dialog::Hidden(p) => Dialog::Passphrase(p),
                        Dialog::Passphrase(mut p) => {
                            p.password = self.input.clone();
                            if let Err(e) = p.validate() {
                                p.password.clear();
                                self.dialog = Some(Dialog::Passphrase(p));
                                return Err(e);
                            }
                            self.input.clear();
                            self.reveal = false;
                            Dialog::Confirm(p)
                        }
                        _ => unreachable!(),
                    });
                    return Ok(());
                }
                Dialog::Confirm(p) => self.connection()?.add(p)?,
                Dialog::Date => {
                    let date = self.input.clone();
                    let tz = self.settings.tz.clone();
                    if self.set_date_job.is_none() {
                        self.set_date_job =
                            Some(std::thread::spawn(move || system::set_date(&date, &tz)));
                    }
                }
                Dialog::Timezone => {
                    if self.input.is_empty() || self.input.contains(['\n', '\r']) {
                        return Err(io::Error::other("Enter a POSIX timezone"));
                    }
                    self.settings.tz = self.input.clone();
                    self.settings.save()?
                }
                Dialog::Forget(n) => self.connection()?.forget(n.saved.unwrap())?,
                Dialog::Password(n) => self.connection()?.join(n, &self.input)?,
                Dialog::Power(restart) => system::power(*restart)?,
                Dialog::BootSlot(_) => system::switch_slot()?,
            }
            self.dialog = None;
            self.input.clear();
            self.reveal = false;
            self.clock();
            if self.view == View::Wifi {
                self.refresh_wifi()?
            }
        } else if matches!(
            d,
            Dialog::Password(_)
                | Dialog::Passphrase(_)
                | Dialog::Ssid
                | Dialog::Timezone
                | Dialog::Date
        ) {
            match key {
                Key::Backspace => {
                    self.input.pop();
                }
                Key::Tab if matches!(d, Dialog::Password(_) | Dialog::Passphrase(_)) => {
                    self.reveal = !self.reveal
                }
                Key::Text(c) if self.input.len() < 255 => self.input.push(c),
                _ => {}
            }
        }
        Ok(())
    }
    pub fn cancel_scan(&mut self) {
        if let Some(scan) = self.scan.take() {
            scan.cancel
                .store(true, std::sync::atomic::Ordering::Relaxed);
        }
        self.scan_job = None;
    }
    pub fn poll_scan(&mut self) -> bool {
        if self.scan_job.as_ref().is_some_and(|job| job.is_finished()) {
            self.scan = None;
            match self
                .scan_job
                .take()
                .unwrap()
                .join()
                .unwrap_or_else(|_| Err(io::Error::other("Camera failed")))
            {
                Ok(p) => self.dialog = Some(Dialog::Confirm(p)),
                Err(e) => self.notice = e.to_string(),
            }
            return true;
        }
        self.scan.is_some()
    }
    pub fn key(&mut self, key: Key) -> io::Result<()> {
        if let Some(scan) = &self.scan {
            if key == Key::Escape {
                self.cancel_scan();
            } else if key == Key::Tab {
                scan.switch
                    .store(true, std::sync::atomic::Ordering::Relaxed);
            }
            return Ok(());
        }
        if let Some(editor) = &mut self.editor {
            if editor.key(key)? {
                self.editor = None;
                self.pin_status.refresh();
            }
            return Ok(());
        }
        if let Some(change) = &mut self.change {
            if change.key(key) {
                self.change = None;
            }
            return Ok(());
        }
        if self.view == View::IpSettings {
            let page = self.ip_page.as_mut().unwrap();
            if page.key(key) {
                if page.wireless {
                    self.view = View::WifiActions;
                    self.selected = 1;
                } else {
                    self.view = View::Settings;
                    self.select_setting(Row::Ethernet);
                }
                self.ip_page = None;
            }
            return Ok(());
        }
        if self.view == View::Diagnostic {
            if key == Key::Escape {
                self.output = None;
                self.notice.clear();
                self.view = View::Tools;
            } else if self.output.is_none() {
                self.notice.clear();
                match key {
                    Key::Enter => match self.diagnostic.start(&self.input) {
                        Ok(output) => self.output = Some(output),
                        Err(e) => self.notice = e.to_string(),
                    },
                    Key::Text(c) if self.input.len() < 253 && c.is_ascii_graphic() => {
                        self.input.push(c)
                    }
                    Key::Backspace => {
                        self.input.pop();
                    }
                    _ => {}
                }
            }
            return Ok(());
        }
        if self.view == View::Vpn {
            if self.vpn.key(key) {
                self.view = self.vpn_return;
                if self.view == View::Settings {
                    self.refresh_summary();
                } else {
                    self.clock();
                }
            }
            return Ok(());
        }
        if self.view == View::Moonlight {
            if self.moon.key(key) {
                self.view = View::Home;
                self.clock();
            }
            return Ok(());
        }
        if self.view == View::Media {
            match self.media.key(key) {
                Ok(true) => {
                    self.refresh_summary();
                    self.view = View::Settings
                }
                Err(e) => self.media.notice = e.to_string(),
                _ => {}
            }
            return Ok(());
        }
        let key = navigation_key(self.view, self.dialog.as_ref(), key);
        self.notice.clear();
        if self.dialog.is_some() {
            return self.dialog_key(key);
        }
        if self.view == View::Home {
            match key {
                Key::Left => self.home &= !1,
                Key::Right => self.home = (self.home | 1).min(7),
                Key::Up if self.home >= 2 => self.home -= 2,
                Key::Down => self.home = (self.home + 2).min(7),
                Key::Tab => self.home = (self.home + 1) % 8,
                Key::Enter => self.open(self.home)?,
                Key::Text(c) => {
                    if let Some(i) = "dgtwovsp".find(c.to_ascii_lowercase()) {
                        self.open(i)?
                    }
                }
                _ => {}
            }
            return Ok(());
        }
        if key == Key::Escape {
            match self.view {
                View::WifiActions => self.return_to_wifi()?,
                View::About => {
                    self.view = View::Settings;
                    self.select_setting(Row::About)
                }
                View::Settings if self.group.is_some() => {
                    let group = self.group.take().unwrap();
                    self.select_setting(Row::Group(group));
                    self.refresh_summary();
                }
                View::Text => self.view = View::Files,
                View::Files if self.path.parent().is_some() => {
                    self.directory(self.path.parent().unwrap().into())?
                }
                View::Files | View::Monitor => {
                    self.selected = usize::from(self.view == View::Monitor);
                    self.view = View::Tools;
                }
                _ => {
                    self.view = View::Home;
                    self.clock()
                }
            }
            return Ok(());
        }
        if self.view == View::Text {
            match key {
                Key::Down | Key::PageDown if self.next > *self.offsets.last().unwrap() => {
                    let start = self.next;
                    if self.page(self.file.clone(), start)? {
                        self.offsets.push(start)
                    }
                }
                Key::Up | Key::PageUp if self.offsets.len() > 1 => {
                    let prev = self.offsets[self.offsets.len() - 2];
                    self.page(self.file.clone(), prev)?;
                    self.offsets.pop();
                }
                _ => {}
            }
            return Ok(());
        }
        let len = match self.view {
            View::Wifi if self.radio_on => {
                2 + self.networks.len() + usize::from(self.camera_available)
            }
            View::Wifi => 1,
            View::WifiActions => 3,
            View::Power | View::Tools => 4,
            View::Settings => Row::list(self.group).len(),
            View::Files => self.entries.len(),
            _ => 0,
        };
        match key {
            Key::Up => self.selected = self.selected.saturating_sub(1),
            Key::Down => self.selected = (self.selected + 1).min(len.saturating_sub(1)),
            Key::Left | Key::Right if self.view == View::Settings => {
                self.adjust(Row::list(self.group)[self.selected], key == Key::Right)?
            }
            Key::Text('r' | 'R') if self.view == View::Wifi && self.radio_on => {
                self.wifi = Some(Wifi::open()?);
                self.refresh_wifi()?;
                self.connection()?.scan()?
            }
            Key::Backspace | Key::Delete if self.view == View::Wifi && self.selected > 0 => {
                if let Some(n) = self
                    .networks
                    .get(self.selected.saturating_sub(1))
                    .filter(|n| n.saved.is_some())
                {
                    self.dialog = Some(Dialog::Forget(n.clone()))
                }
            }
            Key::Enter if len > 0 => match self.view {
                View::Tools => match self.selected {
                    0 => self.directory("/".into())?,
                    1 => {
                        self.monitor();
                        self.view = View::Monitor;
                    }
                    i => {
                        self.diagnostic = if i == 2 {
                            Diagnostic::Ping
                        } else {
                            Diagnostic::Traceroute
                        };
                        self.input.clear();
                        self.view = View::Diagnostic;
                    }
                },
                View::WifiActions => {
                    let n = self.action_network.as_ref().unwrap().clone();
                    match self.selected {
                        0 => {
                            if self.connection()?.status()?.1 != n.saved {
                                return Err(io::Error::other("Network is no longer connected"));
                            }
                            self.connection()?.disconnect()?;
                            self.return_to_wifi()?;
                        }
                        1 => {
                            self.ip_page = Some(crate::ip_settings::Page::open(Some(&n.ssid))?);
                            self.view = View::IpSettings;
                        }
                        _ => {
                            self.return_to_wifi()?;
                            self.dialog = Some(Dialog::Forget(n));
                        }
                    }
                }
                View::Wifi if self.selected == 0 => {
                    let on = !self.radio_on;
                    let status = std::process::Command::new("/etc/init.d/S41wifi")
                        .arg(if on { "on" } else { "off" })
                        .status()?;
                    if !status.success() {
                        return Err(io::Error::other("Could not switch Wi-Fi radio"));
                    }
                    self.radio_on = on;
                    self.wifi = None;
                    if on {
                        self.camera_available = crate::vpn::qr::available();
                        self.wifi = Some(Wifi::open()?);
                        self.connection()?.scan()?;
                    }
                    self.refresh_wifi()?;
                }
                View::Wifi if self.selected > self.networks.len() => {
                    if self.selected == self.networks.len() + 1 {
                        self.input.clear();
                        self.reveal = false;
                        self.dialog = Some(Dialog::Ssid);
                    } else {
                        let scan = crate::vpn::qr::Scan::default();
                        self.scan = Some(scan.clone());
                        self.scan_job = Some(std::thread::spawn(move || {
                            Profile::from_qr(&crate::vpn::qr::scan(scan)?)
                        }));
                    }
                }
                View::Wifi => {
                    let n = &self.networks[self.selected - 1];
                    if n.saved.is_some() && self.connected_id == n.saved {
                        self.action_network = Some(n.clone());
                        self.selected = 0;
                        self.view = View::WifiActions;
                        return Ok(());
                    }
                    if n.saved.is_some()
                        || matches!(n.security, Security::Open | Security::Unsupported)
                    {
                        self.wifi
                            .as_ref()
                            .ok_or_else(|| io::Error::other("R to reconnect"))?
                            .join(n, "")?
                    } else {
                        self.input.clear();
                        self.dialog = Some(Dialog::Password(n.clone()))
                    }
                }
                View::Settings => match Row::list(self.group)[self.selected] {
                    Row::Group(group) => {
                        self.group = Some(group);
                        self.selected = 0;
                        self.pin_status.refresh();
                        if group == Group::System {
                            self.slots = self.readings.slots().ok();
                        }
                    }
                    Row::Date => {
                        self.input = self.date.clone();
                        self.dialog = Some(Dialog::Date)
                    }
                    Row::Timezone => {
                        self.input = self.settings.tz.clone();
                        self.dialog = Some(Dialog::Timezone)
                    }
                    Row::Passphrase => self.change = Some(Default::default()),
                    Row::Pin => self.editor = Some(desk_lock::Editor::open()?),
                    Row::Ethernet => {
                        self.ip_page = Some(crate::ip_settings::Page::open(None)?);
                        self.view = View::IpSettings;
                    }
                    Row::Vpn => self.open_vpn(View::Settings),
                    row @ (Row::Bluetooth | Row::Output | Row::Mic) => {
                        use crate::media::Page;
                        self.view = View::Media;
                        if let Err(e) = self.media.open(match row {
                            Row::Bluetooth => Page::Bluetooth,
                            Row::Output => Page::Output,
                            _ => Page::Mic,
                        }) {
                            self.media.notice = e.to_string();
                        }
                    }
                    Row::BootSlot => {
                        let slots = self.readings.slots()?;
                        if slots.other_version == "-" {
                            return Err(io::Error::other(format!(
                                "Slot {} has no system installed",
                                slots.other.to_ascii_uppercase()
                            )));
                        }
                        self.slots = Some(slots.clone());
                        self.dialog = Some(Dialog::BootSlot(slots));
                    }
                    Row::About => {
                        self.rows = self.readings.about();
                        self.view = View::About
                    }
                    _ => {}
                },
                View::Files => {
                    let (p, d) = self.entries[self.selected].clone();
                    if d {
                        self.directory(p)?
                    } else {
                        self.page(p, 0)?;
                        self.offsets = vec![0]
                    }
                }
                View::Power => {
                    if self.selected == 0 {
                        self.lock = true;
                    } else if self.selected == 1 {
                        self.asleep = true
                    } else {
                        self.dialog = Some(Dialog::Power(self.selected == 2))
                    }
                }
                _ => {}
            },
            _ => {}
        }
        Ok(())
    }
}

#[test]
fn navigation_letters_follow_the_active_context() {
    let network = Network {
        ssid: "Test".into(),
        signal: None,
        saved: Some(0),
        security: Security::Mixed,
    };
    for (letter, arrow) in [
        ('f', Key::Up),
        ('z', Key::Left),
        ('x', Key::Down),
        ('c', Key::Right),
    ] {
        let key = Key::Text(letter);
        for view in [
            View::Home,
            View::Settings,
            View::Wifi,
            View::Files,
            View::Text,
            View::Monitor,
            View::Power,
            View::About,
        ] {
            assert_eq!(navigation_key(view, None, key), arrow);
        }
        for dialog in [
            Dialog::Password(network.clone()),
            Dialog::Date,
            Dialog::Timezone,
        ] {
            assert_eq!(navigation_key(View::Wifi, Some(&dialog), key), key);
        }
        for dialog in [Dialog::Forget(network.clone()), Dialog::Power(true)] {
            assert_eq!(navigation_key(View::Power, Some(&dialog), key), arrow);
        }
        assert_eq!(navigation_key(View::Terminal, None, key), key);
    }
    for (letter, page) in [('l', Key::PageUp), ('m', Key::PageDown)] {
        assert_eq!(navigation_key(View::Text, None, Key::Text(letter)), page);
        assert_eq!(
            navigation_key(View::Home, None, Key::Text(letter)),
            Key::Text(letter)
        );
    }
}
