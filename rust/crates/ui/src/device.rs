use std::{fs, io, path::Path};
const CONFIG: &str = "/data/zerodeck";
const LIGHT: &str = "/sys/class/backlight/backlight";
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HdmiResolution {
    Auto,
    Size(u16, u16),
}

impl HdmiResolution {
    pub const FALLBACK: [Self; 7] = [
        Self::Auto,
        Self::Size(1920, 1080),
        Self::Size(1280, 720),
        Self::Size(1024, 768),
        Self::Size(1280, 1024),
        Self::Size(1680, 1050),
        Self::Size(1600, 900),
    ];
    pub fn label(self) -> String {
        match self {
            Self::Auto => "Auto".into(),
            Self::Size(w, h) => format!("{w}x{h}"),
        }
    }
    fn parse(s: &str) -> Option<Self> {
        let (w, h) = s.split_once('x')?;
        Some(Self::Size(w.parse().ok()?, h.parse().ok()?))
    }
}

#[derive(Clone)]
pub struct Settings {
    pub brightness: i32,
    pub volume: i32,
    pub dim: i32,
    pub blank: i32,
    pub auto_lock: i32,
    pub sleep: i32,
    pub tz: String,
    pub hdmi: HdmiResolution,
    /// Held-key repeat: milliseconds before the first repeat, and repeats
    /// per second after it (0 turns repeat off).
    pub repeat_delay: i32,
    pub repeat_rate: i32,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            brightness: 75,
            volume: 65,
            dim: 45,
            blank: 120,
            auto_lock: 300,
            sleep: 900,
            tz: "UTC0".into(),
            hdmi: HdmiResolution::Auto,
            repeat_delay: 400,
            repeat_rate: 25,
        }
    }
}
impl Settings {
    pub fn load() -> Self {
        let mut s = Self::default();
        for (k, v) in fs::read_to_string(format!("{CONFIG}/desk.conf"))
            .unwrap_or_default()
            .lines()
            .filter_map(|l| l.split_once('='))
        {
            if k == "hdmi" {
                s.hdmi = HdmiResolution::parse(v).unwrap_or(HdmiResolution::Auto);
                continue;
            }
            if k == "TZ" {
                s.tz = v.into();
                continue;
            }
            if let Ok(n) = v.parse::<i32>() {
                match k {
                    "brightness" => s.brightness = n.clamp(1, 100),
                    "volume" => s.volume = n.clamp(0, 100),
                    "auto_lock" => s.auto_lock = n.clamp(0, 86400),
                    "sleep" => s.sleep = n.clamp(0, 86400),
                    "dim" => s.dim = n.clamp(5, 3600),
                    "blank" => s.blank = n.clamp(10, 7200),
                    "repeat_delay" => s.repeat_delay = n.clamp(REPEAT_DELAY.0, REPEAT_DELAY.1),
                    "repeat_rate" => s.repeat_rate = n.clamp(0, REPEAT_RATE_MAX),
                    _ => {}
                }
            }
        }
        s.blank = s.blank.max(s.dim + 5);
        s
    }
    pub fn save(&self) -> io::Result<()> {
        fs::create_dir_all(CONFIG)?;
        for (file, contents) in [
            ("TZ", format!("{}\n", self.tz)),
            (
                "desk.conf",
                format!(
                    "brightness={}\nvolume={}\ndim={}\nblank={}\nauto_lock={}\nsleep={}\nTZ={}\nhdmi={}\nrepeat_delay={}\nrepeat_rate={}\n",
                    self.brightness,
                    self.volume,
                    self.dim,
                    self.blank,
                    self.auto_lock,
                    self.sleep,
                    self.tz,
                    self.hdmi.label(),
                    self.repeat_delay,
                    self.repeat_rate
                ),
            ),
        ] {
            let dest = Path::new(CONFIG).join(file);
            let tmp = dest.with_extension("new");
            fs::write(&tmp, contents)?;
            fs::rename(tmp, dest)?;
        }
        Ok(())
    }
}
pub fn light(level: i32) -> io::Result<()> {
    fs::write(format!("{LIGHT}/brightness"), level.to_string())
}
pub fn blank(off: bool) -> io::Result<()> {
    fs::write(format!("{LIGHT}/bl_power"), if off { "4" } else { "0" })
}
pub fn timed(tool: &str, seconds: &str) -> std::process::Command {
    let mut cmd = std::process::Command::new("timeout");
    cmd.args(["-s", "KILL", seconds, tool]);
    cmd
}

#[derive(Default)]
struct PendingAudio {
    volumes: std::collections::BTreeMap<String, i32>,
    mute: bool,
    refresh: bool,
    cached: Option<i32>,
}

fn mixer() -> &'static (std::sync::Mutex<PendingAudio>, std::sync::Condvar) {
    static STATE: std::sync::OnceLock<(std::sync::Mutex<PendingAudio>, std::sync::Condvar)> =
        std::sync::OnceLock::new();
    static WORKER: std::sync::Once = std::sync::Once::new();
    let state = STATE.get_or_init(Default::default);
    WORKER.call_once(|| {
        std::thread::spawn(move || {
            // The ALSA PipeWire control plugin follows the current default sink.
            let mut connection = None;
            loop {
                let (mut p, _) = state
                    .1
                    .wait_timeout_while(
                        state.0.lock().unwrap(),
                        std::time::Duration::from_millis(500),
                        |p| p.volumes.is_empty() && !p.mute && !p.refresh,
                    )
                    .unwrap();
                let mut volumes = std::mem::take(&mut p.volumes);
                let mute = std::mem::take(&mut p.mute);
                p.refresh = false;
                drop(p);

                let level = volumes.remove("@DEFAULT_AUDIO_SINK@");
                let result = default_mixer(&mut connection, level, mute);
                match result {
                    Ok(actual) => {
                        let mut p = state.0.lock().unwrap();
                        if !p.volumes.contains_key("@DEFAULT_AUDIO_SINK@") {
                            p.cached = Some(level.unwrap_or(actual));
                        }
                    }
                    Err(e) => {
                        connection = None;
                        if level.is_some() || mute {
                            eprintln!("Default output: {e}");
                        }
                    }
                }
                for (target, level) in volumes {
                    if !timed("wpctl", "3")
                        .args(["set-volume", &target, &format!("{level}%")])
                        .env("PIPEWIRE_RUNTIME_DIR", "/run/pipewire")
                        .status()
                        .is_ok_and(|status| status.success())
                    {
                        eprintln!("Could not set output volume");
                    }
                }
            }
        });
    });
    state
}

#[cfg(all(target_arch = "aarch64", target_os = "linux"))]
fn default_mixer(
    connection: &mut Option<alsa::Mixer>,
    level: Option<i32>,
    mute: bool,
) -> io::Result<i32> {
    use alsa::mixer::{SelemChannelId, SelemId};
    if connection.is_none() {
        *connection = Some(alsa::Mixer::new("pipewire", true).map_err(io::Error::other)?);
    }
    let mixer = connection.as_ref().unwrap();
    mixer.handle_events().map_err(io::Error::other)?;
    let master = mixer
        .find_selem(&SelemId::new("Master", 0))
        .ok_or_else(|| io::Error::other("No default sink"))?;
    let (min, max) = master.get_playback_volume_range();
    if max <= min {
        return Err(io::Error::other("Invalid volume range"));
    }
    if let Some(level) = level {
        master
            .set_playback_volume_all(min + (i64::from(level) * (max - min) + 50) / 100)
            .map_err(io::Error::other)?;
    }
    if mute {
        let on = master
            .get_playback_switch(SelemChannelId::FrontLeft)
            .map_err(io::Error::other)?;
        master
            .set_playback_switch_all(i32::from(on == 0))
            .map_err(io::Error::other)?;
    }
    let raw = master
        .get_playback_volume(SelemChannelId::FrontLeft)
        .map_err(io::Error::other)?;
    Ok((((raw - min) * 100 + (max - min) / 2) / (max - min)) as i32)
}

#[cfg(not(all(target_arch = "aarch64", target_os = "linux")))]
fn default_mixer(_: &mut Option<()>, level: Option<i32>, _: bool) -> io::Result<i32> {
    level.ok_or_else(|| io::ErrorKind::Unsupported.into())
}

pub fn output_volume_cache() -> Option<i32> {
    mixer().0.lock().unwrap().cached
}

pub fn output_volume() -> Option<i32> {
    let (pending, wake) = mixer();
    let mut p = pending.lock().unwrap();
    p.refresh = true;
    wake.notify_one();
    p.cached
}

pub fn node_volume(target: &str, volume: i32) {
    let (pending, wake) = mixer();
    let mut p = pending.lock().unwrap();
    if target == "@DEFAULT_AUDIO_SINK@" {
        p.cached = Some(volume);
    }
    p.volumes.insert(target.to_string(), volume);
    wake.notify_one();
}

pub fn audio(volume: Option<i32>) -> io::Result<()> {
    if let Some(v) = volume {
        node_volume("@DEFAULT_AUDIO_SINK@", v.clamp(0, 100));
    } else {
        let (pending, wake) = mixer();
        let mut p = pending.lock().unwrap();
        p.mute = !p.mute;
        wake.notify_one();
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Adjustment {
    Brightness,
    Volume,
    Dim,
    Blank,
    AutoLock,
    Sleep,
    RepeatDelay,
    RepeatRate,
}

/// Key repeat delay range in milliseconds, and the fastest repeat rate.
const REPEAT_DELAY: (i32, i32) = (150, 1000);
const REPEAT_RATE_MAX: i32 = 50;

/// How the key repeat settings read in Settings.
pub fn repeat_delay_label(ms: i32) -> String {
    format!("{ms} ms")
}
pub fn repeat_rate_label(rate: i32) -> String {
    if rate == 0 {
        "Off".into()
    } else {
        format!("{rate}/s")
    }
}

impl Settings {
    pub fn adjust(&mut self, setting: Adjustment, up: bool) -> io::Result<()> {
        let delta = if up { 5 } else { -5 };
        let mut s = self.clone();
        match setting {
            Adjustment::Brightness => {
                s.brightness = (s.brightness + delta).clamp(1, 100);
                light(s.brightness)?
            }
            Adjustment::Volume => {
                s.volume =
                    (mixer().0.lock().unwrap().cached.unwrap_or(s.volume) + delta).clamp(0, 100);
                audio(Some(s.volume))?
            }
            Adjustment::AutoLock => s.auto_lock = (s.auto_lock + delta * 12).clamp(0, 86400),
            Adjustment::Sleep => s.sleep = (s.sleep + delta * 12).clamp(0, 86400),
            Adjustment::Dim => s.dim = (s.dim + delta).clamp(5, (s.blank - 5).min(3600)),
            Adjustment::Blank => s.blank = (s.blank + delta).clamp(s.dim + 5, 7200),
            Adjustment::RepeatDelay => {
                s.repeat_delay = (s.repeat_delay + delta * 10).clamp(REPEAT_DELAY.0, REPEAT_DELAY.1)
            }
            Adjustment::RepeatRate => {
                s.repeat_rate = (s.repeat_rate + delta).clamp(0, REPEAT_RATE_MAX)
            }
        }
        *self = s;
        self.save()
    }
}

/// Zero disables the idle action. Sleep takes priority when both are due.
/// Neither is due while a stream plays on a monitor in the background:
/// someone is watching it, and sleep would take the network from under it.
pub fn idle_lock(settings: &Settings, last: std::time::Instant) -> Option<bool> {
    let elapsed = last.elapsed().as_secs();
    let due = if settings.sleep > 0 && elapsed >= settings.sleep as u64 {
        Some(true)
    } else if settings.auto_lock > 0 && elapsed >= settings.auto_lock as u64 {
        Some(false)
    } else {
        None
    };
    due.filter(|_| !background_stream())
}

const BACKGROUND_STREAM: &str = "/run/zerodeck-stream.background";

/// Held by a stream for as long as it plays on an HDMI monitor while the desk
/// has the LCD and the built-in keyboard. It is a file lock, so a stream that
/// dies takes its claim with it.
pub struct BackgroundStream(#[allow(dead_code)] fs::File);
impl BackgroundStream {
    pub fn hold() -> io::Result<Self> {
        Self::hold_at(Path::new(BACKGROUND_STREAM))
    }
    fn hold_at(path: &Path) -> io::Result<Self> {
        use std::os::fd::AsRawFd;
        let file = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(path)?;
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(file))
    }
}

/// Whether a background stream is playing on the monitor right now.
pub fn background_stream() -> bool {
    held(Path::new(BACKGROUND_STREAM))
}
fn held(path: &Path) -> bool {
    use std::os::fd::AsRawFd;
    let Ok(file) = fs::File::open(path) else {
        return false;
    };
    // The probe's own lock goes when `file` closes.
    unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_SH | libc::LOCK_NB) < 0 }
}

#[test]
fn a_background_stream_holds_its_claim_only_while_it_lives() {
    let path = std::env::temp_dir().join(format!("zerodeck-background-{}", std::process::id()));
    assert!(!held(&path));
    let stream = BackgroundStream::hold_at(&path).unwrap();
    assert!(held(&path));
    assert!(BackgroundStream::hold_at(&path).is_err());
    drop(stream);
    assert!(!held(&path));
    fs::remove_file(path).unwrap();
}

pub fn timeout_label(seconds: i32) -> String {
    match seconds {
        0 => "Never".into(),
        n if n % 60 == 0 => format!("{} min", n / 60),
        n => format!("{n} s"),
    }
}

#[test]
fn blank_lock_and_sleep_are_independent() {
    use std::time::{Duration, Instant};
    let mut settings = Settings::default();
    let idle = |seconds| Instant::now() - Duration::from_secs(seconds);
    assert_eq!(idle_lock(&settings, idle(120)), None);
    assert_eq!(idle_lock(&settings, idle(300)), Some(false));
    assert_eq!(idle_lock(&settings, idle(900)), Some(true));
    settings.auto_lock = 0;
    assert_eq!(idle_lock(&settings, idle(300)), None);
    settings.sleep = 60;
    assert_eq!(idle_lock(&settings, idle(60)), Some(true));
    settings.sleep = 0;
    assert_eq!(idle_lock(&settings, idle(3600)), None);
}
