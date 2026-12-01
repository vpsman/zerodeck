//! Paired hosts and the client identity, kept on /data on the device so they
//! survive updates. Each host line is `address\tname\tserver-cert-hex`, where
//! the certificate (PEM) pins the host for every HTTPS call.

use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use crate::xml::{hex, unhex};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Host {
    /// Hostname or IP, as typed.
    pub address: String,
    /// The host's own name (from serverinfo).
    pub name: String,
    /// The host's certificate, PEM.
    pub cert: Vec<u8>,
    /// Client certificate and key for this pairing. Older records use the device identity.
    pub identity: Option<(Vec<u8>, Vec<u8>)>,
}

pub fn dir() -> PathBuf {
    if let Some(p) = std::env::var_os("ZERODECK_STREAM_DIR") {
        return p.into();
    }
    if cfg!(all(target_arch = "aarch64", target_os = "linux")) {
        return "/data/zerodeck/moonlight".into();
    }
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| ".".into());
    home.join(".config/zerodeck-stream")
}

pub struct Store {
    dir: PathBuf,
}

impl Store {
    pub fn new(dir: impl Into<PathBuf>) -> Store {
        Store { dir: dir.into() }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn hosts_path(&self) -> PathBuf {
        self.dir.join("hosts")
    }

    pub fn load(&self) -> io::Result<Vec<Host>> {
        let text = match fs::read_to_string(self.hosts_path()) {
            Ok(t) => t,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e),
        };
        Ok(text
            .lines()
            .filter_map(|l| {
                let mut f = l.split('\t');
                let address = f.next()?.to_string();
                let name = f.next()?.to_string();
                let cert = unhex(f.next()?)?;
                let identity = match f.next() {
                    Some(c) => Some((unhex(c)?, unhex(f.next()?)?)),
                    None => None,
                };
                (!address.is_empty()).then_some(Host {
                    address,
                    name,
                    cert,
                    identity,
                })
            })
            .collect())
    }

    /// Add or replace (by address).
    pub fn add(&self, host: &Host) -> io::Result<()> {
        let mut hosts = self.load()?;
        hosts.retain(|h| h.address != host.address);
        hosts.push(host.clone());
        self.save(&hosts)
    }

    pub fn change_address(&self, old: &str, new: &str) -> io::Result<()> {
        if new.is_empty() || new.chars().any(|c| c.is_control() || c.is_whitespace()) {
            return Err(io::Error::other("Invalid host address"));
        }
        let mut hosts = self.load()?;
        if old != new && hosts.iter().any(|h| h.address == new) {
            return Err(io::Error::other("Address already saved"));
        }
        let host = hosts
            .iter_mut()
            .find(|h| h.address == old)
            .ok_or_else(|| io::Error::other("Host no longer saved"))?;
        host.address = new.into();
        self.save(&hosts)
    }

    pub fn remove(&self, address: &str) -> io::Result<()> {
        let mut hosts = self.load()?;
        hosts.retain(|h| h.address != address);
        self.save(&hosts)
    }

    fn save(&self, hosts: &[Host]) -> io::Result<()> {
        let clean = |s: &str| s.replace(['\t', '\n', '\r'], " ");
        let text: String = hosts
            .iter()
            .map(|h| {
                let mut line = format!(
                    "{}\t{}\t{}",
                    clean(&h.address),
                    clean(&h.name),
                    hex(&h.cert)
                );
                if let Some((cert, key)) = &h.identity {
                    line.push_str(&format!("\t{}\t{}", hex(cert), hex(key)));
                }
                line.push('\n');
                line
            })
            .collect();
        write_private(&self.dir, &self.hosts_path(), text.as_bytes())
    }
}

/// Write `data` to `path` (mode 0600, directory 0700) via a temporary file.
pub fn write_private(dir: &Path, path: &Path, data: &[u8]) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    let tmp = path.with_extension("new");
    let mut f = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&tmp)?;
    f.write_all(data)?;
    f.sync_all()?;
    drop(f);
    fs::rename(&tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts_round_trip() {
        let dir = std::env::temp_dir().join(format!("zerodeck-stream-test-{}", std::process::id()));
        let store = Store::new(&dir);
        assert!(store.load().unwrap().is_empty());
        let a = Host {
            address: "10.0.0.2".into(),
            name: "box".into(),
            identity: None,
            cert: b"-----BEGIN".to_vec(),
        };
        let b = Host {
            address: "studio".into(),
            name: "studio\tpc".into(),
            identity: Some((vec![3], vec![4])),
            cert: vec![1, 2],
        };
        store.add(&a).unwrap();
        store.add(&b).unwrap();
        store
            .add(&Host {
                name: "renamed".into(),
                ..a.clone()
            })
            .unwrap();
        let hosts = store.load().unwrap();
        assert_eq!(hosts.len(), 2);
        assert_eq!(hosts[0].identity, b.identity);
        assert_eq!(hosts[0].name, "studio pc");
        assert_eq!(hosts[1].name, "renamed");
        assert!(
            store
                .change_address(&hosts[0].address, &hosts[1].address)
                .is_err()
        );
        assert_eq!(store.load().unwrap(), hosts);
        store
            .change_address(&hosts[0].address, "192.0.2.1")
            .unwrap();
        let mut expected = hosts;
        expected[0].address = "192.0.2.1".into();
        assert_eq!(store.load().unwrap(), expected);
        store.remove("192.0.2.1").unwrap();
        assert_eq!(store.load().unwrap().len(), 1);
        let mode = fs::metadata(dir.join("hosts"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
        fs::remove_dir_all(dir).unwrap();
    }
}
