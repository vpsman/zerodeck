//! One PipeWire client owns the module for the lifetime of the microphone session.
use std::{
    fs, io,
    net::ToSocketAddrs,
    path::Path,
    process::{Child, Command, Stdio},
};
const CONFIG: &str = "/data/zerodeck/vban.conf";
#[derive(Clone)]
pub struct Config {
    pub enabled: bool,
    pub host: String,
    pub port: u16,
    pub name: String,
}
impl Default for Config {
    fn default() -> Self {
        Self {
            enabled: false,
            host: String::new(),
            port: 6980,
            name: "zerodeck".into(),
        }
    }
}
impl Config {
    pub fn load() -> io::Result<Self> {
        let mut c = Self::default();
        match fs::read_to_string(CONFIG) {
            Ok(text) => {
                for (k, v) in text.lines().filter_map(|l| l.split_once('=')) {
                    match k {
                        "enabled" => c.enabled = v == "yes",
                        "host" => c.host = v.into(),
                        "port" => c.port = v.parse().map_err(io::Error::other)?,
                        "name" => c.name = v.into(),
                        _ => {}
                    }
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        c.validate()?;
        Ok(c)
    }
    fn validate(&self) -> io::Result<()> {
        if self.port == 0
            || self.name.is_empty()
            || self.name.len() > 15
            || !self
                .name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_- ".contains(&b))
        {
            return Err(io::Error::other(
                "Use port 1-65535 and 1-15 stream name characters",
            ));
        }
        if !self
            .host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".:-".contains(&b))
        {
            return Err(io::Error::other("Enter a hostname or IP address"));
        }
        Ok(())
    }
    pub fn save(&self) -> io::Result<()> {
        self.validate()?;
        fs::create_dir_all(Path::new(CONFIG).parent().unwrap())?;
        let tmp = format!("{CONFIG}.new");
        fs::write(
            &tmp,
            format!(
                "enabled={}\nhost={}\nport={}\nname={}\n",
                if self.enabled { "yes" } else { "no" },
                self.host,
                self.port,
                self.name
            ),
        )?;
        fs::rename(tmp, CONFIG)
    }
    /// With an explicit destination the desk owns the sender. In automatic
    /// mode the streaming process owns it and drops it on disconnect or lock.
    pub fn start(&self, moon: Option<&str>) -> io::Result<Option<Sender>> {
        self.validate()?;
        if !self.enabled || self.host.is_empty() != moon.is_some() {
            return Ok(None);
        }
        let addr = (moon.unwrap_or(&self.host), self.port)
            .to_socket_addrs()?
            .find(|a| a.is_ipv4())
            .ok_or_else(|| io::Error::other("No IPv4 address for VBAN host"))?;
        let props = format!(
            "{{ destination.ip = {} destination.port = {} sess.name = \"{}\" audio.format = S16LE audio.rate = 48000 audio.channels = 1 audio.position = [ MONO ] stream.props = {{ media.class = Stream/Input/Audio media.role = Communication node.name = zerodeck.vban node.autoconnect = true }} }}",
            addr.ip(),
            addr.port(),
            self.name
        );
        let mut cmd = Command::new("pw-cli");
        cmd.env("PIPEWIRE_RUNTIME_DIR", "/run/pipewire")
            .args(["-m", "load-module", "libpipewire-module-vban-send", &props])
            .stdin(Stdio::null())
            .stdout(Stdio::null());
        // The local module must also disappear if its owner dies abruptly.
        use std::os::unix::process::CommandExt;
        let owner = unsafe { libc::getpid() };
        unsafe {
            cmd.pre_exec(move || {
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) < 0
                    || libc::getppid() != owner
                {
                    return Err(io::Error::other("Sender owner exited"));
                }
                Ok(())
            });
        }
        Ok(Some(Sender(cmd.spawn()?)))
    }
}
pub struct Sender(Child);
impl Drop for Sender {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
