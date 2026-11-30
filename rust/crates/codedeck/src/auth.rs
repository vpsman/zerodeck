//! Pairing with a server and the credentials CodeDeck keeps for it.
//!
//! A pairing code (from `t3 pair` or the server's "pair a device" screen) is
//! exchanged once for a bearer session, which lasts 30 days. Each WebSocket
//! connection then needs a short-lived ticket bought with that session.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use crate::http::{self, BaseUrl, invalid};

const TOKEN_EXCHANGE: &str = "urn:ietf:params:oauth:grant-type:token-exchange";
const BOOTSTRAP_TOKEN: &str = "urn:t3:params:oauth:token-type:environment-bootstrap";
const ACCESS_TOKEN: &str = "urn:ietf:params:oauth:token-type:access_token";

/// One paired server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Host {
    /// The server's own name for itself (its environment label).
    pub name: String,
    pub url: String,
    pub token: String,
    /// Unix seconds.
    pub expires: u64,
}

impl Host {
    pub fn base(&self) -> io::Result<BaseUrl> {
        BaseUrl::parse(&self.url)
    }
}

/// A pairing URL (`http://host:port/pair#token=CODE`) holds both halves.
pub fn split_pairing_url(url: &str) -> Option<(String, String)> {
    let (base, fragment) = url.trim().split_once('#')?;
    let code = fragment
        .split('&')
        .find_map(|kv| kv.strip_prefix("token="))?;
    Some((base.to_string(), code.to_string()))
}

pub fn pair(url: &str, code: &str, label: &str) -> io::Result<Host> {
    let base = BaseUrl::parse(url)?;
    let name = describe(&base).unwrap_or_else(|_| base.host.clone());
    let body = http::form(&[
        ("grant_type", TOKEN_EXCHANGE),
        ("subject_token", code.trim()),
        ("subject_token_type", BOOTSTRAP_TOKEN),
        ("requested_token_type", ACCESS_TOKEN),
        ("client_label", label),
        ("client_device_type", "mobile"),
        ("client_os", "linux"),
    ]);
    let res = http::post(
        &base,
        "/oauth/token",
        &[],
        Some("application/x-www-form-urlencoded"),
        body.as_bytes(),
    )?;
    let json = res.json().unwrap_or_default();
    if res.status != 200 {
        let why = json["error_description"]
            .as_str()
            .or(json["error"].as_str())
            .unwrap_or("refused");
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("pairing failed ({}): {why}", res.status),
        ));
    }
    let token = json["access_token"]
        .as_str()
        .ok_or_else(|| invalid("no access token in reply"))?;
    let lifetime = json["expires_in"].as_u64().unwrap_or(0);
    Ok(Host {
        name,
        url: base.http(),
        token: token.to_string(),
        expires: now() + lifetime,
    })
}

/// The server's environment label, from its public descriptor.
fn describe(base: &BaseUrl) -> io::Result<String> {
    use std::io::Read;
    let mut stream = base.connect()?;
    stream.set_read_timeout(Some(http::TIMEOUT))?;
    write!(
        stream,
        "GET {}/.well-known/t3/environment HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n",
        base.prefix,
        base.authority()
    )?;
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw)?;
    let body_at = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| invalid("bad reply"))?
        + 4;
    let json: serde_json::Value =
        serde_json::from_slice(&raw[body_at..]).map_err(|e| invalid(&e.to_string()))?;
    json["label"]
        .as_str()
        .map(str::to_string)
        .ok_or_else(|| invalid("no label"))
}

/// A one-use ticket for opening the RPC WebSocket.
pub fn websocket_ticket(host: &Host) -> io::Result<String> {
    ticket(host, "/api/auth/websocket-ticket")
}
pub fn voice_status(host: &Host) -> io::Result<serde_json::Value> {
    let bearer = format!("Bearer {}", host.token);
    let res = http::get(
        &host.base()?,
        "/api/voice/status",
        &[("Authorization", &bearer)],
    )?;
    if res.status != 200 {
        return Err(invalid(&format!(
            "Voice status unavailable ({})",
            res.status
        )));
    }
    res.json()
}
pub fn media_ticket(host: &Host) -> io::Result<String> {
    ticket(host, "/api/auth/websocket-ticket/media")
}
fn ticket(host: &Host, path: &str) -> io::Result<String> {
    let base = host.base()?;
    let auth = format!("Bearer {}", host.token);
    let res = http::post(&base, path, &[("Authorization", &auth)], None, b"")?;
    match res.status {
        200 => {}
        401 | 403 => {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "the server no longer accepts this device; pair it again",
            ));
        }
        s => return Err(invalid(&format!("ticket request failed ({s})"))),
    }
    res.json()?["ticket"]
        .as_str()
        .map(str::to_string)
        .ok_or_else(|| invalid("no ticket in reply"))
}

pub fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Paired hosts, one per line: `name<TAB>url<TAB>expires<TAB>token`.
/// The file holds bearer tokens, so it is written 0600.
pub struct Store {
    path: PathBuf,
}

impl Store {
    pub fn new(path: impl Into<PathBuf>) -> Store {
        Store { path: path.into() }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn root(&self) -> &Path {
        self.path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."))
    }

    pub fn environments(&self) -> io::Result<Vec<Host>> {
        let mut hosts = crate::ssh::hosts(self.root())?;
        hosts.extend(self.load()?);
        Ok(hosts)
    }

    pub fn load(&self) -> io::Result<Vec<Host>> {
        let text = match fs::read_to_string(&self.path) {
            Ok(t) => t,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e),
        };
        Ok(text
            .lines()
            .filter_map(|line| {
                let mut f = line.splitn(4, '\t');
                let name = f.next()?.to_string();
                let url = f.next()?.to_string();
                let expires = f.next()?.parse().ok()?;
                let token = f.next()?.to_string();
                Some(Host {
                    name,
                    url,
                    token,
                    expires,
                })
            })
            .collect())
    }

    /// Adds `host`, replacing any earlier pairing with the same URL.
    pub fn add(&self, host: &Host) -> io::Result<()> {
        let mut hosts = self.load()?;
        hosts.retain(|h| h.url != host.url);
        hosts.push(host.clone());
        self.save(&hosts)
    }

    pub fn remove(&self, url: &str) -> io::Result<()> {
        let mut hosts = self.load()?;
        hosts.retain(|h| h.url != url);
        self.save(&hosts)
    }

    fn save(&self, hosts: &[Host]) -> io::Result<()> {
        use std::os::unix::fs::OpenOptionsExt;
        if let Some(dir) = self.path.parent() {
            fs::create_dir_all(dir)?;
        }
        let tmp = self.path.with_extension("tmp");
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)?;
        for h in hosts {
            let clean = |s: &str| s.replace(['\t', '\n'], " ");
            writeln!(
                f,
                "{}\t{}\t{}\t{}",
                clean(&h.name),
                clean(&h.url),
                h.expires,
                clean(&h.token)
            )?;
        }
        f.sync_all()?;
        fs::rename(&tmp, &self.path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_pairing_urls() {
        assert_eq!(
            split_pairing_url("http://10.0.0.2:3773/pair#token=8NALKDTVK24T"),
            Some(("http://10.0.0.2:3773/pair".into(), "8NALKDTVK24T".into()))
        );
        assert_eq!(split_pairing_url("http://x/pair"), None);
    }

    #[test]
    fn store_round_trips() {
        let dir = std::env::temp_dir().join(format!("codedeck-store-{}", std::process::id()));
        let store = Store::new(dir.join("hosts"));
        let a = Host {
            name: "box".into(),
            url: "http://a:1".into(),
            token: "t1".into(),
            expires: 5,
        };
        let b = Host {
            name: "laptop".into(),
            url: "http://b:2".into(),
            token: "t2".into(),
            expires: 6,
        };
        store.add(&a).unwrap();
        store.add(&b).unwrap();
        store
            .add(&Host {
                token: "t3".into(),
                ..a.clone()
            })
            .unwrap();
        let hosts = store.load().unwrap();
        assert_eq!(hosts.len(), 2);
        assert_eq!(hosts[1].token, "t3");
        store.remove("http://b:2").unwrap();
        assert_eq!(store.load().unwrap().len(), 1);
        fs::remove_dir_all(dir).unwrap();
    }
}
