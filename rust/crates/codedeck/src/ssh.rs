//! SSH environments are local records. Their bearer sessions are separate so
//! rotating one environment cannot overwrite another environment's session.
use crate::{Host, Store, auth};
use serde::{Deserialize, Serialize};
use std::{
    fs, io,
    net::{Ipv4Addr, TcpListener},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

#[derive(Serialize, Deserialize)]
struct Config {
    id: String,
    addresses: Vec<String>,
    jump: Option<String>,
}

fn private_dir(dir: &Path) -> io::Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

fn destination(s: &str) -> bool {
    let s = s.strip_prefix("ssh://").unwrap_or(s);
    !s.is_empty()
        && !s.starts_with('-')
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"@._-:[]".contains(&c))
}

pub fn add(
    root: &Path,
    name: &str,
    addresses: Vec<String>,
    jump: Option<String>,
) -> io::Result<()> {
    if name.is_empty()
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
    {
        return Err(invalid(
            "use letters, digits, hyphens or underscores for the environment name",
        ));
    }
    if addresses.is_empty()
        || !addresses.iter().all(|a| destination(a))
        || jump.as_deref().is_some_and(|s| !destination(s))
    {
        return Err(invalid("expected an SSH destination"));
    }
    let dir = root.join("environments");
    private_dir(&dir)?;
    let data = serde_json::to_vec(&Config {
        id: crate::commands::uuid(),
        addresses,
        jump,
    })?;
    let path = dir.join(name);
    let temp = root.join(crate::commands::uuid());
    fs::write(&temp, data)?;
    let result = fs::hard_link(&temp, path);
    fs::remove_file(temp)?;
    result
}

pub fn forget(path: &Path) -> io::Result<()> {
    let config: Config = serde_json::from_slice(&fs::read(path)?)?;
    let root = path
        .parent()
        .and_then(Path::parent)
        .ok_or_else(|| invalid("bad environment path"))?;
    fs::remove_file(path)?;
    let record = root.join("sessions").join(config.id);
    for file in [record.with_extension("retire"), record] {
        match fs::remove_file(file) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            result => result?,
        }
    }
    Ok(())
}

pub fn hosts(root: &Path) -> io::Result<Vec<Host>> {
    let entries = match fs::read_dir(root.join("environments")) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(vec![]),
        other => other?,
    };
    let mut hosts = Vec::new();
    for entry in entries {
        let entry = entry?;
        hosts.push(Host {
            name: entry.file_name().to_string_lossy().into_owned(),
            url: format!("env:{}", entry.path().display()),
            token: String::new(),
            expires: 0,
        });
    }
    hosts.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(hosts)
}

pub fn key(root: &Path) -> io::Result<String> {
    private_dir(root)?;
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .open(root.join("key.lock"))?;
    lock.lock()?;
    let path = root.join("id_ed25519");
    if !path.exists() {
        let status = Command::new("ssh-keygen")
            .args(["-q", "-t", "ed25519", "-N", "", "-C", "codedeck", "-f"])
            .arg(&path)
            .stdin(Stdio::null())
            .status()?;
        if !status.success() {
            return Err(io::Error::other("key generation failed"));
        }
    }
    fs::read_to_string(path.with_extension("pub"))
}

pub struct Tunnel {
    child: Child,
    control: PathBuf,
    address: String,
    store: Store,
    url: String,
}

impl Drop for Tunnel {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = fs::remove_file(&self.control);
    }
}

impl Tunnel {
    pub fn open(path: &Path) -> io::Result<Self> {
        let config: Config = serde_json::from_slice(&fs::read(path)?)?;
        let root = path
            .parent()
            .and_then(Path::parent)
            .ok_or_else(|| invalid("bad environment path"))?;
        key(root)?;
        // ProxyJump starts another ssh process, which inherits -F but not -o.
        let settings = root.join("ssh_config");
        let temp = root.join(crate::commands::uuid());
        let escaped = root
            .to_str()
            .filter(|s| !s.contains(['"', '\n', '\r', '%', '\\']))
            .ok_or_else(|| invalid("invalid data directory"))?;
        fs::write(
            &temp,
            format!(
                "Host *\n BatchMode yes\n IdentitiesOnly yes\n IdentityFile \"{escaped}/id_ed25519\"\n UserKnownHostsFile \"{escaped}/known_hosts\"\n StrictHostKeyChecking accept-new\n ConnectTimeout 5\n ServerAliveInterval 10\n ServerAliveCountMax 2\n ExitOnForwardFailure yes\n"
            ),
        )?;
        fs::rename(temp, &settings)?;
        let sessions = root.join("sessions");
        private_dir(&sessions)?;
        for address in config.addresses {
            let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?
                .local_addr()?
                .port();
            let control = root.join(format!("ctl-{}", crate::commands::uuid()));
            let mut cmd = Command::new("ssh");
            cmd.arg("-F")
                .arg(&settings)
                .arg("-MS")
                .arg(&control)
                .arg("-N")
                .arg("-L")
                .arg(format!("{0}:{port}:{0}:3773", Ipv4Addr::LOCALHOST));
            if let Some(jump) = &config.jump {
                cmd.arg("-J").arg(jump);
            }
            use std::os::unix::process::CommandExt;
            let parent = std::process::id();
            // A short-lived CLI can exit before its network worker is scheduled.
            unsafe {
                cmd.pre_exec(move || {
                    if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM) != 0
                        || libc::getppid() as u32 != parent
                    {
                        return Err(io::Error::other("tunnel owner exited"));
                    }
                    Ok(())
                });
            }
            let child = cmd.arg("--").arg(&address).stdin(Stdio::null()).spawn()?;
            let mut tunnel = Self {
                child,
                control,
                address,
                store: Store::new(sessions.join(&config.id)),
                url: format!("http://{}:{port}", Ipv4Addr::LOCALHOST),
            };
            let deadline = Instant::now() + Duration::from_secs(14);
            while Instant::now() < deadline && tunnel.child.try_wait()?.is_none() {
                if tunnel.control.exists() {
                    return Ok(tunnel);
                }
                thread::sleep(Duration::from_millis(50));
            }
        }
        Err(io::Error::other("all SSH addresses are offline"))
    }

    pub fn credentials(&self, force: Option<&str>) -> io::Result<Host> {
        let lock = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(self.store.path().with_extension("lock"))?;
        lock.lock()?;
        // Sessions are no longer revoked by the deck (that needed
        // access:write); drop a marker an older build may have left.
        let _ = fs::remove_file(self.store.path().with_extension("retire"));
        let previous = self.store.load()?.pop();
        if let Some(mut h) = previous
            && h.expires > auth::now() + 7 * 86400
            && force != Some(h.token.as_str())
        {
            h.url = self.url.clone();
            return Ok(h);
        }
        let reply = Command::new("timeout")
            .arg("20")
            .arg("ssh")
            .arg("-S")
            .arg(&self.control)
            .args(["-o", "ProxyCommand=false", "--", &self.address, "pair"])
            .stdin(Stdio::null())
            .output()?;
        if !reply.status.success() {
            return Err(io::Error::other("pair gate refused or timed out"));
        }
        let code = std::str::from_utf8(&reply.stdout)
            .map_err(|_| invalid("bad gate response"))?
            .trim();
        let host = auth::pair(&self.url, code, "CodeDeck")?;
        // The previous session isn't revoked: the deck holds no
        // access:write. Its token is replaced below, and re-pairing happens
        // only in its last 7 days, so it lapses within a week.
        // The port belongs to this connection. Use a stable identity on disk.
        self.store.add(&Host {
            url: "local".into(),
            ..host.clone()
        })?;
        Ok(host)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_options_and_shell_syntax_in_destinations() {
        for input in ["-V", "laptop;exit", "build box", ""] {
            assert!(!destination(input));
        }
        for input in ["laptop", "ssh://build-box:2222", "lab"] {
            assert!(destination(input));
        }
    }
}
