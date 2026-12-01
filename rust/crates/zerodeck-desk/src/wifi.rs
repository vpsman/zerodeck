mod profile;
pub use profile::Profile;
use std::{
    fs, io,
    os::{
        fd::{AsRawFd, RawFd},
        unix::{fs::DirBuilderExt, net::UnixDatagram},
    },
    path::PathBuf,
    time::Duration,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Security {
    Open,
    Psk,
    Sae,
    Mixed,
    Unsupported,
}
impl Security {
    pub const PRESETS: [Self; 4] = [Self::Sae, Self::Mixed, Self::Psk, Self::Open];

    pub fn name(self) -> &'static str {
        match self {
            Self::Open => "Open",
            Self::Psk => "WPA",
            Self::Sae => "WPA3",
            Self::Mixed => "WPA2/3",
            Self::Unsupported => "Other",
        }
    }
    pub fn form_name(self) -> &'static str {
        match self {
            Self::Psk => "WPA2",
            Self::Mixed => "WPA2/WPA3",
            s => s.name(),
        }
    }
    fn parse(flags: &str) -> Self {
        match (flags.contains("PSK"), flags.contains("SAE")) {
            (true, true) => Self::Mixed,
            (true, false) => Self::Psk,
            (false, true) => Self::Sae,
            _ if flags.split(']').all(|f| matches!(f, "" | "[ESS" | "[WPS")) => Self::Open,
            _ => Self::Unsupported,
        }
    }
}
#[derive(Clone)]
pub struct Network {
    pub ssid: String,
    pub security: Security,
    pub signal: Option<i32>,
    pub saved: Option<u32>,
}
pub struct Wifi {
    request: UnixDatagram,
    events: UnixDatagram,
    dir: PathBuf,
}
impl Drop for Wifi {
    fn drop(&mut self) {
        cleanup(&self.dir)
    }
}
fn cleanup(dir: &std::path::Path) {
    for name in ["cmd", "events"] {
        let _ = fs::remove_file(dir.join(name));
    }
    let _ = fs::remove_dir(dir);
}
/// How long to wait for wpa_supplicant. It answers in milliseconds, but it
/// is single-threaded and can stall for a second or more while the driver
/// starts or scans.
const REPLY_TIMEOUT: Duration = Duration::from_secs(3);

fn exchange(sock: &UnixDatagram, cmd: &str) -> io::Result<String> {
    let mut buf = vec![0; 65536];
    // A reply that arrived after an earlier request timed out would
    // otherwise be read as the answer to this one.
    sock.set_nonblocking(true)?;
    while sock.recv(&mut buf).is_ok() {}
    sock.set_nonblocking(false)?;
    sock.send(cmd.as_bytes())?;
    let n = match sock.recv(&mut buf) {
        Ok(n) => n,
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
            ) =>
        {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "Wi-Fi is busy, try again",
            ));
        }
        Err(e) => return Err(e),
    };
    let reply = String::from_utf8_lossy(&buf[..n])
        .trim_end_matches('\n')
        .to_string();
    if reply == "FAIL" || reply.starts_with("FAIL-") || reply == "UNKNOWN COMMAND" {
        Err(io::Error::other("Supplicant rejected request"))
    } else {
        Ok(reply)
    }
}
impl Wifi {
    pub fn open() -> io::Result<Self> {
        Self::connect(std::path::Path::new("/var/run/wpa_supplicant/wlan0"))
    }
    fn connect(server: &std::path::Path) -> io::Result<Self> {
        let mut index = 0;
        let dir = loop {
            let path = PathBuf::from(format!("/tmp/zerodeck-wifi-{}-{index}", std::process::id()));
            match fs::DirBuilder::new().mode(0o700).create(&path) {
                Ok(()) => break path,
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => index += 1,
                Err(e) => return Err(e),
            }
        };
        let socket = |name: &str| -> io::Result<UnixDatagram> {
            let s = UnixDatagram::bind(dir.join(name))?;
            s.connect(server)?;
            s.set_read_timeout(Some(REPLY_TIMEOUT))?;
            s.set_write_timeout(Some(REPLY_TIMEOUT))?;
            Ok(s)
        };
        let result = (|| {
            let request = socket("cmd")?;
            let events = socket("events")?;
            exchange(&events, "ATTACH")?;
            events.set_nonblocking(true)?;
            Ok(Self {
                request,
                events,
                dir: dir.clone(),
            })
        })();
        if result.is_err() {
            cleanup(&dir)
        }
        result
    }
    pub fn fd(&self) -> RawFd {
        self.events.as_raw_fd()
    }
    pub fn drain(&self) -> io::Result<bool> {
        let mut buf = [0; 4096];
        let mut dirty = false;
        loop {
            match self.events.recv(&mut buf) {
                Ok(n) => dirty |= String::from_utf8_lossy(&buf[..n]).contains("CTRL-EVENT-"),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(dirty),
                Err(e) => return Err(e),
            }
        }
    }
    fn cmd(&self, cmd: &str) -> io::Result<String> {
        exchange(&self.request, cmd)
    }
    pub fn disconnect(&self) -> io::Result<()> {
        self.cmd("DISCONNECT").map(drop)
    }
    pub fn scan(&self) -> io::Result<()> {
        self.cmd("SCAN").map(drop)
    }
    pub fn status(&self) -> io::Result<(String, Option<u32>)> {
        let s = self.cmd("STATUS")?;
        let val = |key: &str| s.lines().find_map(|l| l.strip_prefix(key));
        let connected_id = if val("wpa_state=") == Some("COMPLETED") {
            val("id=").and_then(|v| v.parse().ok())
        } else {
            None
        };
        Ok((
            match val("wpa_state=") {
                Some("COMPLETED") => val("ssid=").unwrap_or("Connected"),
                v => v.unwrap_or("Offline"),
            }
            .to_string(),
            connected_id,
        ))
    }
    pub fn networks(&self) -> io::Result<Vec<Network>> {
        let mut rows = Vec::<Network>::new();
        for l in self.cmd("SCAN_RESULTS")?.lines().skip(1) {
            let f: Vec<_> = l.splitn(5, '\t').collect();
            if f.len() != 5 || f[4].is_empty() {
                continue;
            }
            rows.push(Network {
                ssid: f[4].into(),
                signal: f[2].parse().ok(),
                security: Security::parse(f[3]),
                saved: None,
            });
        }
        rows.sort_by_key(|n| std::cmp::Reverse(n.signal));
        let mut seen = std::collections::HashSet::new();
        rows.retain(|n| seen.insert(n.ssid.clone()));
        for l in self.cmd("LIST_NETWORKS")?.lines().skip(1) {
            let mut f = l.split('\t');
            if let (Some(id), Some(ssid)) = (f.next().and_then(|v| v.parse().ok()), f.next()) {
                if let Some(n) = rows.iter_mut().find(|n| n.ssid == ssid) {
                    n.saved = Some(id)
                } else {
                    rows.push(Network {
                        ssid: ssid.into(),
                        signal: None,
                        security: Security::Unsupported,
                        saved: Some(id),
                    })
                }
            }
        }
        Ok(rows)
    }
    fn persist(&self) -> io::Result<()> {
        self.cmd("SAVE_CONFIG")
            .map(drop)
            .map_err(|_| io::Error::other("Changed, but save failed"))
    }
    pub fn forget(&self, id: u32) -> io::Result<()> {
        self.cmd(&format!("REMOVE_NETWORK {id}"))?;
        self.persist()
    }
    pub fn join(&self, n: &Network, password: &str) -> io::Result<()> {
        if let Some(id) = n.saved {
            self.cmd(&format!("SELECT_NETWORK {id}"))?;
            return self.persist();
        }
        self.configure(n.security, password, &format!("P\"{}\"", n.ssid), None)
    }
    pub fn add(&self, p: &Profile) -> io::Result<()> {
        p.validate()?;
        self.configure(p.security, &p.password, &p.encoded_ssid(), Some(p.hidden))
    }
    fn configure(
        &self,
        security: Security,
        password: &str,
        ssid: &str,
        hidden: Option<bool>,
    ) -> io::Result<()> {
        if security == Security::Unsupported {
            return Err(io::Error::other("Unsupported network security"));
        }
        if matches!(security, Security::Psk | Security::Mixed)
            && !(8..=63).contains(&password.len())
        {
            return Err(io::Error::other("Enter 8 to 63 characters"));
        }
        if security == Security::Sae && password.is_empty() {
            return Err(io::Error::other("Enter a passphrase"));
        }
        // WPA3 needs SAE in both wpa_supplicant and the driver. Without it,
        // mixed networks join as WPA2. Drivers whose firmware handles the
        // association (brcmfmac) report SAE in their driver flags, not in
        // the key management capability.
        let sae = matches!(security, Security::Sae | Security::Mixed)
            && (self
                .cmd("GET_CAPABILITY key_mgmt")?
                .split_whitespace()
                .any(|m| m == "SAE")
                || self.cmd("DRIVER_FLAGS")?.lines().any(|f| f == "SAE"));
        let security = match security {
            Security::Sae if !sae => {
                return Err(io::Error::other("WPA3-only networks are not supported"));
            }
            Security::Mixed if !sae => Security::Psk,
            s => s,
        };
        let id = self
            .cmd("ADD_NETWORK")?
            .parse::<u32>()
            .map_err(io::Error::other)?;
        let set = |key: &str, value: &str| self.cmd(&format!("SET_NETWORK {id} {key} {value}"));
        let setup = (|| {
            set("ssid", ssid)?;
            if hidden.is_some() && security != Security::Open {
                set("proto", "RSN")?;
            }
            if hidden == Some(true) {
                set("scan_ssid", "1")?;
            }
            let mode = match security {
                Security::Open => "NONE",
                Security::Sae => "SAE",
                Security::Mixed => "WPA-PSK SAE",
                _ => "WPA-PSK",
            };
            set("key_mgmt", mode)?;
            if matches!(security, Security::Sae | Security::Mixed) {
                set(
                    "ieee80211w",
                    if security == Security::Sae { "2" } else { "1" },
                )?;
            }
            if security != Security::Open {
                set(
                    if security == Security::Sae {
                        "sae_password"
                    } else {
                        "psk"
                    },
                    &format!("\"{password}\""),
                )?;
            }
            self.cmd(&format!("SELECT_NETWORK {id}")).map(drop)
        })();
        if let Err(e) = setup {
            let _ = self.cmd(&format!("REMOVE_NETWORK {id}"));
            return Err(e);
        }
        self.persist()
    }
}

#[test]
fn personal_network_transaction_and_events() {
    let path = std::env::temp_dir().join(format!("zerodeck-test-wpa-{}", std::process::id()));
    let server = UnixDatagram::bind(&path).unwrap();
    server
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let worker = std::thread::spawn(move || {
        let commands = [
            ("ATTACH", "OK"),
            ("SCAN", "OK"),
            ("STATUS", "ssid=Field\nid=9\nwpa_state=COMPLETED"),
            (
                "SCAN_RESULTS",
                "bssid / frequency / signal / flags / ssid\n00:11:22:33:44:55\t2437\t-53\t[WPA2-SAE-CCMP][ESS]\tField",
            ),
            (
                "LIST_NETWORKS",
                "network id / ssid / bssid / flags\n4\tHome\tany\t[DISABLED]",
            ),
            ("GET_CAPABILITY key_mgmt", "NONE WPA-PSK"),
            ("DRIVER_FLAGS", "0000000000000040:\nAP\nSAE"),
            ("ADD_NETWORK", "9"),
            ("SET_NETWORK 9 ssid P\"Field\"", "OK"),
            ("SET_NETWORK 9 key_mgmt SAE", "OK"),
            ("SET_NETWORK 9 ieee80211w 2", "OK"),
            ("SET_NETWORK 9 sae_password \"example pass\"", "OK"),
            ("SELECT_NETWORK 9", "OK"),
            ("SAVE_CONFIG", "OK"),
            ("DISCONNECT", "OK"),
            ("SELECT_NETWORK 4", "OK"),
            ("SAVE_CONFIG", "OK"),
            ("REMOVE_NETWORK 4", "OK"),
            ("SAVE_CONFIG", "OK"),
            ("GET_CAPABILITY key_mgmt", "NONE WPA-PSK SAE"),
            ("ADD_NETWORK", "12"),
            ("SET_NETWORK 12 ssid P\"Field\"", "FAIL"),
            ("REMOVE_NETWORK 12", "OK"),
            ("GET_CAPABILITY key_mgmt", "NONE WPA-PSK"),
            ("DRIVER_FLAGS", "0000000000000001:\nAP"),
            ("ADD_NETWORK", "13"),
            ("SET_NETWORK 13 ssid 4d69786564", "OK"),
            ("SET_NETWORK 13 proto RSN", "OK"),
            ("SET_NETWORK 13 scan_ssid 1", "OK"),
            ("SET_NETWORK 13 key_mgmt WPA-PSK", "OK"),
            ("SET_NETWORK 13 psk \"example pass\"", "OK"),
            ("SELECT_NETWORK 13", "OK"),
            ("SAVE_CONFIG", "OK"),
            ("GET_CAPABILITY key_mgmt", "NONE WPA-PSK"),
            ("DRIVER_FLAGS", "0000000000000001:\nAP"),
        ];
        let mut events = None;
        for (expected, reply) in commands {
            let mut buf = [0; 256];
            let (n, from) = server.recv_from(&mut buf).unwrap();
            assert_eq!(std::str::from_utf8(&buf[..n]).unwrap(), expected);
            let peer = from.as_pathname().unwrap();
            if expected == "ATTACH" {
                events = Some(peer.to_owned());
            }
            if expected == "SCAN" {
                server
                    .send_to(b"<3>CTRL-EVENT-SCAN-RESULTS", events.as_ref().unwrap())
                    .unwrap();
            }
            server.send_to(reply.as_bytes(), peer).unwrap();
        }
    });
    let wifi = Wifi::connect(&path).unwrap();
    wifi.scan().unwrap();
    assert!(wifi.drain().unwrap());
    assert_eq!(wifi.status().unwrap(), ("Field".into(), Some(9)));
    let rows = wifi.networks().unwrap();
    assert_eq!(rows.len(), 2);
    assert!(rows[0].security == Security::Sae);
    wifi.join(&rows[0], "example pass").unwrap();
    wifi.disconnect().unwrap();
    wifi.join(&rows[1], "").unwrap();
    wifi.forget(rows[1].saved.unwrap()).unwrap();
    assert!(wifi.join(&rows[0], "example pass").is_err());
    let mixed = Profile {
        ssid: "Mixed".into(),
        security: Security::Mixed,
        password: "example pass".into(),
        hidden: true,
    };
    wifi.add(&mixed).unwrap();
    assert!(wifi.join(&rows[0], "example pass").is_err());
    worker.join().unwrap();
    fs::remove_file(path).unwrap();
}
