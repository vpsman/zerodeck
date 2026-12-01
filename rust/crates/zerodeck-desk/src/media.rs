use crate::{
    bluetooth::{Bluetooth, Device},
    sound::{self, Node},
};
use input::Key;
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::{
    io,
    time::{Duration, Instant},
};
use zerodeck_stream::vban::Config;
#[derive(Clone, Copy, PartialEq)]
pub enum Page {
    Bluetooth,
    Output,
    Mic,
}
#[derive(Clone, Copy)]
enum Field {
    Host,
    Port,
    Name,
}
impl Field {
    fn label(self) -> &'static str {
        match self {
            Self::Host => "Destination host",
            Self::Port => "UDP port",
            Self::Name => "Stream name",
        }
    }
}
pub struct Media {
    pub page: Page,
    routing: zerodeck_stream::route_settings::Settings,
    ordering: bool,
    bt: Bluetooth,
    pair_screen: terminal::Screen,
    nodes: Vec<Node>,
    nodes_job: Option<std::thread::JoinHandle<io::Result<Vec<Node>>>>,
    action: Option<std::thread::JoinHandle<io::Result<()>>>,
    bt_job: Option<std::thread::JoinHandle<(Bluetooth, io::Result<()>)>>,

    cfg: Config,
    vban: Option<SyncSender<(Config, bool)>>,
    vban_result: Option<Receiver<io::Result<Config>>>,
    saving: bool,
    edit: Option<(Field, String)>,
    forget: Option<Device>,
    selected: usize,
    refresh: Instant,
    pub notice: String,
}
impl Default for Media {
    fn default() -> Self {
        Self {
            page: Page::Output,
            routing: Default::default(),
            ordering: false,
            bt: Default::default(),
            pair_screen: Default::default(),
            nodes: vec![],
            nodes_job: None,
            action: None,
            bt_job: None,
            cfg: Config::default(),
            vban: None,
            vban_result: None,
            saving: false,
            edit: None,
            forget: None,
            selected: 0,
            refresh: Instant::now(),
            notice: String::new(),
        }
    }
}
impl Media {
    pub fn init(&mut self) -> io::Result<()> {
        self.cfg = Config::load()?;
        let (request, jobs) = mpsc::sync_channel::<(Config, bool)>(1);
        let (send, results) = mpsc::channel();
        std::thread::Builder::new()
            .name("vban".into())
            .spawn(move || {
                let mut sender = None;
                for (cfg, save) in jobs {
                    let result = cfg.start(None).and_then(|next| {
                        if save {
                            cfg.save()?;
                        }
                        sender = next;
                        Ok(cfg)
                    });
                    if send.send(result).is_err() {
                        break;
                    }
                }
                drop(sender);
            })?;
        request
            .try_send((self.cfg.clone(), false))
            .map_err(io::Error::other)?;
        self.vban = Some(request);
        self.vban_result = Some(results);
        self.saving = true;
        Ok(())
    }
    pub fn open(&mut self, page: Page) -> io::Result<()> {
        self.routing = zerodeck_stream::route_settings::Settings::load()?;
        self.ordering = false;
        self.page = page;
        self.selected = 0;
        self.notice.clear();
        self.forget = None;
        self.edit = None;
        self.nodes_job = None;
        self.nodes.clear();
        self.update()
    }
    fn update(&mut self) -> io::Result<()> {
        self.refresh = Instant::now() + Duration::from_secs(2);
        if self.page == Page::Bluetooth {
            self.bluetooth_job(|_| Ok(()));
        } else if self.nodes_job.is_none() {
            let input = self.page == Page::Mic;
            self.nodes_job = Some(std::thread::spawn(move || sound::nodes(input)));
        }
        Ok(())
    }
    fn bluetooth_job(&mut self, f: impl FnOnce(&mut Bluetooth) -> io::Result<()> + Send + 'static) {
        if self.bt_job.is_some() {
            return;
        }
        let mut bt = std::mem::take(&mut self.bt);
        self.bt.devices.clone_from(&bt.devices);
        self.bt.powered = bt.powered;
        self.bt_job = Some(std::thread::spawn(move || {
            let result = f(&mut bt).and_then(|_| bt.refresh());
            (bt, result)
        }));
    }
    fn audio_job(&mut self, f: impl FnOnce() -> io::Result<()> + Send + 'static) {
        if self.action.is_none() {
            self.action = Some(std::thread::spawn(f));
        }
    }
    pub fn tick(&mut self) -> bool {
        let mut changed = false;
        if let Some(result) = self.vban_result.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.saving = false;
            match result {
                Ok(cfg) => self.cfg = cfg,
                Err(e) => self.notice = e.to_string(),
            }
            changed = true;
        }
        if self.action.as_ref().is_some_and(|job| job.is_finished()) {
            if let Err(e) = self.action.take().unwrap().join().unwrap() {
                self.notice = e.to_string();
            }
            self.refresh = Instant::now();
            changed = true;
        }
        if self.nodes_job.as_ref().is_some_and(|job| job.is_finished()) {
            ui::device::output_volume();
            match self.nodes_job.take().unwrap().join().unwrap() {
                Ok(nodes) => self.nodes = nodes,
                Err(e) => self.notice = e.to_string(),
            }
            changed = true;
        }
        if self.bt_job.as_ref().is_some_and(|job| job.is_finished()) {
            let (bt, result) = self.bt_job.take().unwrap().join().unwrap();
            if self.page == Page::Bluetooth {
                if let Some(d) = self
                    .selected
                    .checked_sub(3)
                    .and_then(|i| self.bt.devices.get(i))
                {
                    self.selected = bt
                        .devices
                        .iter()
                        .position(|x| x.path == d.path)
                        .map_or(1, |i| i + 3);
                }
                if bt.pairing.is_some() {
                    self.pair_screen = Default::default();
                }
                self.bt = bt;
            }
            if let Err(e) = result {
                self.notice = e.to_string();
            }
            changed = true;
        }
        self.selected = self.selected.min(self.rows().len().saturating_sub(1));
        if self.bt.pairing.is_some() {
            match self.bt.pair_tick(&mut self.pair_screen) {
                Ok(Some(path)) => self.bluetooth_job(move |bt| bt.finish_pair(&path)),
                Ok(None) => (),
                Err(e) => {
                    self.notice = e.to_string();
                    self.bt.pairing = None;
                }
            }
            return true;
        }
        if Instant::now() < self.refresh || self.edit.is_some() || self.forget.is_some() {
            return changed;
        }
        if let Err(e) = self.update() {
            self.notice = e.to_string()
        }
        true
    }
    fn rows(&self) -> Vec<String> {
        if self.ordering {
            let input = self.page == Page::Mic;
            let order = if input {
                self.routing.microphone
            } else {
                self.routing.playback
            };
            let mut rows: Vec<_> = order
                .iter()
                .enumerate()
                .map(|(i, r)| format!("{}. {}", i + 1, r.label(input)))
                .collect();
            if !input {
                rows.push(format!(
                    "Speaker fallback   {}",
                    if self.routing.speaker_enabled {
                        "On"
                    } else {
                        "Off"
                    }
                ));
            }
            return rows;
        }
        if self.page == Page::Bluetooth {
            return [
                format!("Power   {}", if self.bt.powered { "On" } else { "Off" }),
                if self.bt.scan.is_some() {
                    "Scanning..."
                } else {
                    "Scan nearby"
                }
                .into(),
                "Reset Bluetooth".into(),
            ]
            .into_iter()
            .chain(self.bt.devices.iter().map(|d| {
                format!(
                    "{}   {}",
                    d.name,
                    if d.connected {
                        "Connected"
                    } else if d.paired {
                        "Paired"
                    } else {
                        "Pair"
                    }
                )
            }))
            .collect();
        }
        let mut rows = if self.page == Page::Output {
            vec!["Automatic output".into(), "Test sound".into()]
        } else {
            vec![
                format!(
                    "VBAN send   {}",
                    if self.cfg.enabled { "On" } else { "Off" }
                ),
                format!(
                    "Host   {}",
                    if self.cfg.host.is_empty() {
                        "Moonlight host"
                    } else {
                        &self.cfg.host
                    }
                ),
                format!("Port   {}", self.cfg.port),
                format!("Stream   {}", self.cfg.name),
                "Automatic input".into(),
            ]
        };
        rows.extend(self.nodes.iter().map(|n| {
            format!(
                "{}{}   {}",
                if n.active { "* " } else { "" },
                n.label,
                n.volume
            )
        }));
        if self.page == Page::Output {
            for n in &self.nodes {
                if let Some(profile) = &n.profile {
                    rows.push(format!(
                        "{}: {} ({})",
                        n.label,
                        profile.label(),
                        profile.active
                    ));
                }
            }
        }
        rows.push("Stream priority".into());
        rows
    }
    pub fn draw(&self, f: &mut linux_display::Frame, p: ui::Palette) {
        if self.bt.pairing.is_some() {
            self.pair_screen
                .draw_colors(f, Some((p.ink, p.paper)))
                .unwrap();
            return;
        }
        let mut c = ui::Canvas(f, p);
        c.clear();
        if let Some((field, value)) = &self.edit {
            c.dialog(
                field.label(),
                if !self.notice.is_empty() {
                    &self.notice
                } else if matches!(field, Field::Host) {
                    "Blank follows Moonlight"
                } else {
                    ""
                },
                Some(value),
                "Enter  Save",
            );
            return;
        }
        if let Some(d) = &self.forget {
            c.dialog("Forget Bluetooth device?", &d.name, None, "Enter  Forget");
            return;
        }
        c.context(&ui::fit(
            if self.notice.is_empty() {
                match self.page {
                    _ if self.ordering => "Stream priority   Left/Right moves",
                    Page::Output | Page::Mic if self.nodes.iter().any(|n| n.pinned_usb) => {
                        "USB-C may glitch while streaming"
                    }
                    Page::Output => "Audio output",
                    Page::Mic => "Microphone",
                    Page::Bluetooth => "Bluetooth",
                }
            } else {
                &self.notice
            },
            300,
            false,
        ));
        let first = self.selected.saturating_sub(6);
        for (i, text) in self.rows().iter().enumerate().skip(first).take(7) {
            let y = 24 + (i - first) as i32 * 21;
            let active = self.selected == i;
            c.row(y, 20, active);
            c.text(
                12,
                y + 3,
                &ui::fit(text, 296, false),
                if active { p.focus_ink } else { p.ink },
                false,
            );
        }
    }
    fn save(&mut self, cfg: Config) -> io::Result<()> {
        if self.saving {
            return Err(io::Error::other("Microphone setting is being applied"));
        }
        self.vban
            .as_ref()
            .ok_or_else(|| io::Error::other("VBAN worker unavailable"))?
            .try_send((cfg, true))
            .map_err(io::Error::other)?;
        self.saving = true;
        Ok(())
    }
    pub fn key(&mut self, key: Key) -> io::Result<bool> {
        self.notice.clear();
        if let Some(pair) = &mut self.bt.pairing {
            if key == Key::Escape {
                self.bt.pairing = None;
            } else {
                pair.key(key)?
            }
            return Ok(false);
        }
        if let Some(d) = &self.forget {
            if key == Key::Enter {
                let d = d.clone();
                self.bluetooth_job(move |_| Bluetooth::forget(&d));
            }
            if matches!(key, Key::Enter | Key::Escape) {
                self.forget = None;
                self.update()?;
            }
            return Ok(false);
        }
        if let Some((field, value)) = &mut self.edit {
            match key {
                Key::Text(c) if c.is_ascii_graphic() || c == ' ' => {
                    if value.len() < 253 {
                        value.push(c)
                    }
                }
                Key::Backspace => {
                    value.pop();
                }
                Key::Escape => self.edit = None,
                Key::Enter => {
                    let mut cfg = self.cfg.clone();
                    match field {
                        Field::Host => cfg.host = value.trim().into(),
                        Field::Port => cfg.port = value.parse().map_err(io::Error::other)?,
                        Field::Name => cfg.name = value.clone(),
                    }
                    self.save(cfg)?;
                    self.edit = None;
                }
                _ => {}
            }
            return Ok(false);
        }
        let arrow = key.menu_arrow();
        if self.ordering {
            let input = self.page == Page::Mic;
            let mut next = self.routing.clone();
            let order = if input {
                &mut next.microphone
            } else {
                &mut next.playback
            };
            let mut position = self.selected;
            match arrow {
                Key::Escape => {
                    self.ordering = false;
                    self.selected = self.rows().len() - 1;
                }
                Key::Up => self.selected = self.selected.saturating_sub(1),
                Key::Down => self.selected = (self.selected + 1).min(self.rows().len() - 1),
                Key::Enter | Key::Left | Key::Right if position == order.len() && !input => {
                    next.speaker_enabled = !next.speaker_enabled;
                    next.save()?;
                    self.routing = next;
                }
                Key::Left | Key::Right => {
                    if arrow == Key::Left {
                        position = position.saturating_sub(1);
                    } else {
                        position = (position + 1).min(order.len() - 1);
                    }
                    order.swap(self.selected, position);
                    next.save()?;
                    self.routing = next;
                    self.selected = position;
                }
                _ => {}
            }
            return Ok(false);
        }
        if arrow == Key::Enter
            && self.page != Page::Bluetooth
            && self.selected + 1 == self.rows().len()
        {
            self.ordering = true;
            self.selected = 0;
            return Ok(false);
        }
        match key.menu_arrow() {
            Key::Escape => {
                self.bt_job = None;
                self.bt = Bluetooth::default();
                return Ok(true);
            }
            Key::Up => self.selected = self.selected.saturating_sub(1),
            Key::Down => self.selected = (self.selected + 1).min(self.rows().len() - 1),
            Key::Enter | Key::Delete | Key::Backspace if self.page == Page::Bluetooth => {
                let dev = self
                    .selected
                    .checked_sub(3)
                    .and_then(|i| self.bt.devices.get(i))
                    .cloned();
                if key == Key::Enter {
                    match self.selected {
                        0 => self.bluetooth_job(|bt| bt.power()),
                        1 => self.bluetooth_job(|bt| bt.scan()),
                        2 => self.bluetooth_job(|_| {
                            let status = std::process::Command::new("zerodeck-bt-recovery")
                                .arg("reset")
                                .status()?;
                            if status.success() {
                                Ok(())
                            } else {
                                Err(io::Error::other("Bluetooth reset failed"))
                            }
                        }),
                        _ => {
                            if let Some(d) = dev {
                                self.bluetooth_job(move |bt| bt.action(&d))
                            }
                        }
                    }
                } else {
                    self.forget = dev.filter(|d| d.paired);
                }
                self.update()?;
            }
            Key::Enter if self.page == Page::Mic && self.selected < 4 => match self.selected {
                0 => {
                    let mut cfg = self.cfg.clone();
                    cfg.enabled = !cfg.enabled;
                    self.save(cfg)?
                }
                1 => self.edit = Some((Field::Host, self.cfg.host.clone())),
                2 => self.edit = Some((Field::Port, self.cfg.port.to_string())),
                _ => self.edit = Some((Field::Name, self.cfg.name.clone())),
            },
            Key::Enter
                if (self.page == Page::Output && self.selected == 0)
                    || (self.page == Page::Mic && self.selected == 4) =>
            {
                let kind = if self.page == Page::Mic { "1" } else { "0" };
                self.audio_job(move || sound::run("wpctl", &["clear-default", kind]).map(drop));
                self.update()?;
            }
            Key::Enter if self.page == Page::Output && self.selected == 1 => {
                self.audio_job(sound::test_sound)
            }
            Key::Enter if self.page == Page::Output && self.selected >= 2 + self.nodes.len() => {
                if let Some(profile) = self
                    .nodes
                    .iter()
                    .filter_map(|n| n.profile.clone())
                    .nth(self.selected - 2 - self.nodes.len())
                {
                    self.audio_job(move || profile.next());
                }
            }
            Key::Enter | Key::Left | Key::Right if self.page != Page::Bluetooth => {
                let top = if self.page == Page::Mic { 5 } else { 2 };
                if let Some(n) = self
                    .selected
                    .checked_sub(top)
                    .and_then(|i| self.nodes.get_mut(i))
                {
                    let id = n.id.to_string();
                    if key == Key::Enter {
                        let jack = n.codec_jack;
                        let input = self.page == Page::Mic;
                        self.audio_job(move || {
                            if let Some(jack) = jack {
                                zerodeck_stream::route_settings::remember_codec_port(input, jack)?;
                            }
                            sound::run("wpctl", &["set-default", &id]).map(drop)
                        });
                    } else {
                        let delta = if key.menu_arrow() == Key::Right {
                            5
                        } else {
                            -5
                        };
                        n.level = (n.level + delta).clamp(0, 100);
                        if n.volume != "Muted" {
                            n.volume = format!("{}%", n.level);
                        }
                        ui::device::node_volume(&id, n.level);
                        self.nodes_job = None;
                        self.refresh = Instant::now() + Duration::from_secs(2);
                    }
                }
            }
            _ => {}
        }
        Ok(false)
    }
    pub fn fixture(&mut self, name: &str) {
        *self = Self::default();
        self.page = if name.starts_with("bt-") {
            Page::Bluetooth
        } else if name.starts_with("audio-output") {
            Page::Output
        } else {
            Page::Mic
        };
        self.ordering = name.ends_with("-priority");
        self.bt.powered = true;
        self.bt.devices = vec![Device {
            name: "Studio headset".into(),
            paired: true,
            connected: true,
            ..Default::default()
        }];
        self.nodes = if self.page == Page::Mic {
            vec![("Built-in mic", "80%"), ("USB Studio mic", "65%")]
        } else {
            vec![
                ("Built-in: headphones", "40%"),
                ("HDMI", "60%"),
                ("USB Studio DAC", "35%"),
                ("Travel headset", "50%"),
            ]
        }
        .into_iter()
        .enumerate()
        .map(|(i, (s, v))| Node {
            id: i as u32,
            label: s.into(),
            codec_jack: None,
            profile: (s == "Travel headset").then(|| sound::Profile {
                card: "fixture".into(),
                mode: if name == "audio-output-recovered" {
                    "recovered"
                } else {
                    "music"
                }
                .into(),
                active: "A2DP SBC".into(),
            }),
            active: i == 0,
            pinned_usb: false,
            level: v.trim_end_matches('%').parse().unwrap(),
            volume: v.into(),
        })
        .collect();
        match name {
            "bt-forget" => self.forget = Some(self.bt.devices[0].clone()),
            "mic-host" => self.edit = Some((Field::Host, String::new())),
            "mic-port" => self.edit = Some((Field::Port, "6980".into())),
            "mic-name" => self.edit = Some((Field::Name, "zerodeck".into())),
            _ => {}
        }
    }
}
