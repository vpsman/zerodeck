use super::{
    apps::{Apps, View},
    settings_menu::{Group, Row},
    system::{Monitor, Readings, Settings},
    wifi::{Network, Security},
};
use input::Key;
use linux_display::Frame;
use std::{
    io,
    path::{Path, PathBuf},
};
struct Fixture;
impl Readings for Fixture {
    fn date(&self, _: &str) -> crate::system::Date {
        crate::system::Date::Ready("2026-11-29 09:41".into())
    }
    fn battery(&self) -> String {
        "83%+".into()
    }
    fn about(&self) -> Vec<String> {
        [
            "zerodeck 0.3",
            "cardputer",
            "Linux 6.18",
            "wlan0  192.168.1.17",
            "Uptime  2h 14m",
            "Root free  182 MiB",
        ]
        .map(String::from)
        .into()
    }
    fn slots(&self) -> io::Result<crate::system::Slots> {
        Ok(crate::system::Slots {
            running: 'a',
            other: 'b',
            other_version: "9bebf5c-20261201T223429Z".into(),
        })
    }
    fn monitor(&mut self) -> Monitor {
        Monitor {
            cores: [4, 2, 8, 3].map(Some).into(),
            used: 61,
            total: 465,
            temperature: 42,
            battery: self.battery(),
            uptime: "2h 14m".into(),
            processes: vec![
                (2252, "zerodeck-desk".into()),
                (2016, "wpa_supplicant".into()),
                (1120, "sshd".into()),
            ],
        }
    }
    fn entries(&self, path: &Path) -> io::Result<Vec<(PathBuf, bool)>> {
        if path != Path::new("/") {
            return Ok(vec![]);
        }
        Ok(["bin", "data", "dev", "etc", "proc", "sys", "notes.txt"]
            .map(|n| (Path::new("/").join(n), n != "notes.txt"))
            .into())
    }
    fn page(&self, _: &Path, _: u64) -> io::Result<(Vec<String>, u64)> {
        Ok((
            [
                "Field notes",
                "",
                "Serial console: 115200 8N1",
                "USB network: 10.55.0.1",
            ]
            .map(String::from)
            .into(),
            64,
        ))
    }
}
pub const NAMES: &[&str] = &[
    "bt-devices",
    "bt-forget",
    "bt-pair",
    "audio-output",
    "audio-output-recovered",
    "audio-output-priority",
    "mic-priority",
    "microphone",
    "mic-host",
    "mic-port",
    "mic-name",
    "moon-hosts",
    "vpn",
    "vpn-actions",
    "vpn-confirm",
    "vpn-import",
    "vpn-form",
    "vpn-advanced",
    "vpn-field",
    "vpn-public",
    "vpn-edit",
    "vpn-reconnect",
    "vpn-no-camera",
    "moon-settings",
    "moon-controls",
    "moon-add",
    "moon-edit",
    "moon-pin",
    "moon-forget",
    "moon-loading",
    "moon-apps",
    "moon-running",
    "moon-start",
    "moon-background",
    "moon-error",
    "launcher",
    "launcher-focused",
    "wifi-empty",
    "wifi-scanning",
    "wifi",
    "wifi-add-menu",
    "wifi-add-security",
    "wifi-confirm",
    "wifi-actions",
    "wifi-off",
    "ethernet",
    "ethernet-lease",
    "wifi-static",
    "wifi-password",
    "wifi-forget",
    "settings",
    "settings-display",
    "settings-system",
    "settings-security",
    "disk-current",
    "disk-new",
    "disk-confirm",
    "disk-wrong",
    "disk-busy",
    "disk-done",
    "disk-failed",
    "date",
    "timezone",
    "boot-slot",
    "about",
    "tools",
    "ping-host",
    "monitor",
    "files",
    "files-empty",
    "text",
    "power",
    "power-confirm",
    "shutdown-confirm",
];
pub fn capture(dir: &Path, frame: &mut Frame, palette: ui::Palette) -> io::Result<()> {
    let mut app = Apps::new(Fixture, Settings::default());
    app.clock();
    app.state = "Workshop".into();
    app.address = "192.168.1.17".into();
    for &name in NAMES {
        match name {
            "bt-pair" => {
                let mut screen = terminal::Screen::default();
                screen.feed(b"[agent] Confirm passkey 348291 (yes/no): ");
                screen
                    .draw_colors(frame, Some((palette.ink, palette.paper)))
                    .unwrap();
                frame.png(&dir.join("bt-pair.png"))?;
                continue;
            }
            name if name.starts_with("bt-")
                || name.starts_with("mic")
                || name.starts_with("audio-output") =>
            {
                app.view = View::Media;
                app.media.fixture(name);
            }
            name if name.starts_with("vpn") => {
                app.view = View::Vpn;
                app.vpn.fixture(name);
            }
            name if name.starts_with("moon-") => {
                app.view = View::Moonlight;
                app.moon.fixture(&name[5..]);
            }
            "launcher" => app.view = View::Home,
            "launcher-focused" => app.home = 1,
            "wifi-empty" | "wifi-scanning" => {
                app.view = View::Wifi;
                app.state = if name == "wifi-empty" {
                    "Offline"
                } else {
                    "SCANNING"
                }
                .into();
                app.address = "-".into();
            }
            "wifi" => {
                app.state = "Workshop".into();
                app.address = "192.0.2.17".into();
                app.connected_id = Some(0);
                app.view = View::Wifi;
                app.networks = [
                    ("Workshop", Security::Mixed, -43, Some(0)),
                    ("Studio", Security::Sae, -61, None),
                    ("Guest", Security::Open, -72, None),
                ]
                .map(|(s, security, v, saved)| Network {
                    ssid: s.into(),
                    security,
                    signal: Some(v),
                    saved,
                })
                .into()
            }
            "wifi-add-menu" => {
                app.camera_available = true;
                app.selected = app.networks.len() + 2;
            }
            "wifi-add-security" => {
                app.selected -= 1;
                app.key(Key::Enter)?;
                for c in "Paper Lantern".chars() {
                    app.key(Key::Text(c))?;
                }
                app.key(Key::Enter)?;
            }
            "wifi-confirm" => {
                for _ in 0..3 {
                    app.key(Key::Down)?;
                }
                app.key(Key::Enter)?;
                app.key(Key::Right)?;
                app.key(Key::Enter)?;
            }
            "wifi-actions" => {
                app.key(Key::Escape)?;
                app.selected = 1;
                app.connected_id = Some(0);
                app.key(Key::Enter)?;
            }
            "wifi-off" => {
                app.view = View::Wifi;
                app.radio_on = false;
                app.selected = 0;
                app.state = "Wi-Fi off".into();
            }
            "ethernet" | "ethernet-lease" | "wifi-static" => {
                app.view = View::IpSettings;
                app.ip_page = Some(crate::ip_settings::Page::fixture(name));
            }
            "wifi-password" => {
                app.ip_page = None;
                app.view = View::Wifi;
                app.radio_on = true;
                app.state = "Workshop".into();
                app.selected = 2;
                app.key(Key::Enter)?;
                for c in "secret".chars() {
                    app.key(Key::Text(c))?
                }
            }
            "wifi-forget" => {
                app.key(Key::Escape)?;
                app.selected = 1;
                app.key(Key::Backspace)?
            }
            "settings" => {
                app.key(Key::Escape)?;
                app.open(6)?;
                app.bt_status.value = Some("Not connected".into());
                app.output_status.value = Some("Speaker".into());
                app.mic_status.value = Some("Built-in mic".into());
                app.vpn_status.value = Some("2 connected".into());
            }
            "settings-display" | "settings-security" | "settings-system" => {
                if app.group.is_some() {
                    app.key(Key::Escape)?;
                }
                app.select_setting(Row::Group(match name {
                    "settings-display" => Group::Display,
                    "settings-system" => Group::System,
                    _ => Group::Security,
                }));
                app.key(Key::Enter)?;
            }
            "disk-current" => {
                app.select_setting(Row::Passphrase);
                app.key(Key::Enter)?;
                for ch in "sample words".chars() {
                    app.key(Key::Text(ch))?;
                }
            }
            "disk-new" | "disk-confirm" => {
                app.key(Key::Enter)?;
                for ch in "example phrase".chars() {
                    app.key(Key::Text(ch))?;
                }
                if name == "disk-new" {
                    app.key(Key::Tab)?;
                }
            }
            "disk-wrong" | "disk-busy" | "disk-done" | "disk-failed" => {
                use crate::passphrase::Step;
                let mut change = crate::passphrase::Change::default();
                change.step = match name {
                    "disk-busy" => Step::Busy,
                    "disk-done" => Step::Done,
                    "disk-wrong" => {
                        change.message = "Incorrect current passphrase.".into();
                        Step::Current
                    }
                    _ => {
                        change.message = "Cannot open encrypted device".into();
                        Step::Failed
                    }
                };
                app.change = Some(change);
            }
            "date" | "timezone" | "about" => {
                app.change = None;
                if name != "date" {
                    app.key(Key::Escape)?
                }
                if name == "date" {
                    app.key(Key::Escape)?;
                    app.select_setting(Row::Group(Group::System));
                    app.key(Key::Enter)?;
                }
                app.select_setting(match name {
                    "date" => Row::Date,
                    "timezone" => Row::Timezone,
                    _ => Row::About,
                });
                app.key(Key::Enter)?
            }
            "boot-slot" => {
                app.key(Key::Escape)?;
                app.select_setting(Row::BootSlot);
                app.key(Key::Enter)?
            }
            "tools" => app.open(4)?,
            "ping-host" => {
                app.selected = 2;
                app.key(Key::Enter)?;
            }
            "monitor" => {
                app.key(Key::Escape)?;
                app.selected = 1;
                app.key(Key::Enter)?;
            }
            "files" => {
                app.key(Key::Escape)?;
                app.selected = 0;
                app.key(Key::Enter)?;
            }
            "files-empty" => app.key(Key::Enter)?,
            "text" => {
                app.key(Key::Escape)?;
                app.selected = 6;
                app.key(Key::Enter)?
            }
            "power" => app.open(7)?,
            "power-confirm" => {
                app.selected = 2;
                app.key(Key::Enter)?
            }
            "shutdown-confirm" => {
                app.key(Key::Escape)?;
                app.selected = 3;
                app.key(Key::Enter)?;
            }
            _ => unreachable!(),
        }
        app.draw(frame, palette);
        frame.png(&dir.join(format!("{name}.png")))?;
    }
    Ok(())
}

#[test]
fn launcher_and_settings_return_to_the_selected_item() -> io::Result<()> {
    let mut app = Apps::new(Fixture, Settings::default());
    for (shortcut, slot, view) in [('V', 5, View::Vpn), ('p', 7, View::Power)] {
        app.key(Key::Text(shortcut))?;
        assert!(app.view == view);
        if view == View::Vpn {
            app.vpn.fixture("vpn");
        }
        app.key(Key::Escape)?;
        assert!(app.view == View::Home);
        assert_eq!(app.home, slot);
    }

    app.key(Key::Text('s'))?;
    app.select_setting(Row::Vpn);
    app.key(Key::Enter)?;
    assert!(app.view == View::Vpn);
    app.vpn.fixture("vpn");
    app.key(Key::Escape)?;
    assert!(app.view == View::Settings && Row::list(app.group)[app.selected] == Row::Vpn);

    app.key(Key::Escape)?;
    app.key(Key::Text('o'))?;
    for (index, view) in [
        View::Files,
        View::Monitor,
        View::Diagnostic,
        View::Diagnostic,
    ]
    .into_iter()
    .enumerate()
    {
        assert!(app.view == View::Tools);
        app.selected = index;
        app.key(Key::Enter)?;
        assert!(app.view == view);
        app.key(Key::Escape)?;
        assert!(app.view == View::Tools);
        assert_eq!(app.selected, index);
    }
    app.key(Key::Escape)?;
    assert!(app.view == View::Home && app.home == 4);
    Ok(())
}
