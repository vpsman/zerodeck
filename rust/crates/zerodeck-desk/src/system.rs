use std::{
    ffi::CStr,
    fs, io,
    net::Ipv4Addr,
    path::{Path, PathBuf},
    process::Command,
};
pub use ui::device::{Settings, audio, blank, light};
fn read(path: &str) -> String {
    fs::read_to_string(path)
        .unwrap_or_default()
        .trim()
        .to_string()
}
fn command(cmd: &mut Command) -> io::Result<String> {
    let out = cmd.output()?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim().into())
    } else {
        Err(io::Error::other(
            String::from_utf8_lossy(&out.stderr).trim().to_string(),
        ))
    }
}
pub fn set_date(value: &str, tz: &str) -> io::Result<()> {
    command(
        ui::device::timed("date", "3")
            .env("TZ", tz)
            .args(["-s", value]),
    )?;
    command(ui::device::timed("hwclock", "5").args(["-w", "-u", "-f", "/dev/rtc0"])).map(drop)
}
pub fn power(restart: bool) -> io::Result<()> {
    unsafe {
        libc::sync();
        libc::reboot(if restart {
            libc::RB_AUTOBOOT
        } else {
            libc::RB_POWER_OFF
        });
    }
    Err(io::Error::last_os_error())
}
/// The A/B boot slots, from `zerodeck-update status`.
#[derive(Clone, Debug, PartialEq)]
pub struct Slots {
    pub running: char,
    pub other: char,
    /// The other slot's release, or "-" when nothing is installed there.
    pub other_version: String,
}
impl Slots {
    pub fn parse(status: &str) -> Option<Slots> {
        let get = |key: &str| {
            status
                .lines()
                .find_map(|l| l.strip_prefix(key)?.strip_prefix('='))
                .map(str::trim)
        };
        let running = get("running")?.chars().next()?;
        let other = match running {
            'a' => 'b',
            'b' => 'a',
            _ => return None,
        };
        let other_version = get(&format!("slot_{other}"))?.to_string();
        Some(Slots {
            running,
            other,
            other_version,
        })
    }
}
fn slots() -> io::Result<Slots> {
    let status = command(ui::device::timed("zerodeck-update", "10").arg("status"))?;
    Slots::parse(&status).ok_or_else(|| io::Error::other("Cannot read boot slots"))
}
/// Boot the other slot from now on; `zerodeck-update` reboots the device.
/// It is never killed: a switch that has started changing the boot
/// partition must finish. It prints "rebooting ..." only once the switch
/// is on the card and init has accepted the reboot, then doesn't return;
/// anything else ends with it exiting and an error on stderr (to a file, so the
/// child never writes to a closed pipe; in /run, which only root can write,
/// since the desk runs as root and /tmp would let anyone plant a symlink).
pub fn switch_slot() -> io::Result<()> {
    use io::BufRead;
    let errors = Path::new("/run/zerodeck-switch.err");
    let mut child = Command::new("zerodeck-update")
        .arg("switch")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(fs::File::create(errors)?)
        .spawn()?;
    let mut line = String::new();
    if let Some(out) = child.stdout.take() {
        io::BufReader::new(out).read_line(&mut line)?;
    }
    if line.starts_with("rebooting") {
        return Ok(());
    }
    // No acknowledgement means no reboot was accepted (zerodeck-update holds
    // off shutdown's SIGTERM until it has printed it).
    let status = child.wait()?;
    let msg = fs::read_to_string(errors).unwrap_or_default();
    let msg = msg.trim().trim_start_matches("zerodeck-update: ");
    Err(io::Error::other(if !msg.is_empty() {
        msg.to_string()
    } else if status.success() {
        "The switch didn't restart the device".to_string()
    } else {
        format!("The switch failed ({status})")
    }))
}
pub fn ip() -> String {
    interface_ip("wlan0")
}
pub fn interface_ip(iface: &str) -> String {
    let mut first = std::ptr::null_mut();
    unsafe {
        if libc::getifaddrs(&mut first) != 0 {
            return "-".into();
        }
        let mut cur = first;
        let mut result = "-".into();
        while let Some(a) = cur.as_ref() {
            if !a.ifa_addr.is_null()
                && (*a.ifa_addr).sa_family == libc::AF_INET as libc::sa_family_t
                && CStr::from_ptr(a.ifa_name).to_bytes() == iface.as_bytes()
            {
                let addr = &*a.ifa_addr.cast::<libc::sockaddr_in>();
                result = Ipv4Addr::from(addr.sin_addr.s_addr.to_ne_bytes()).to_string();
                break;
            }
            cur = a.ifa_next;
        }
        libc::freeifaddrs(first);
        result
    }
}
fn uptime() -> String {
    let secs = read("/proc/uptime")
        .split('.')
        .next()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(0);
    format!("{}h {:02}m", secs / 3600, secs / 60 % 60)
}
#[derive(Default)]
pub struct Monitor {
    pub cores: Vec<Option<u64>>,
    pub used: u64,
    pub total: u64,
    pub temperature: i32,
    pub battery: String,
    pub uptime: String,
    pub processes: Vec<(u64, String)>,
}
pub enum Date {
    Ready(String),
    Reading(std::thread::JoinHandle<String>),
}
pub trait Readings {
    fn date(&self, tz: &str) -> Date;
    fn battery(&self) -> String;
    fn about(&self) -> Vec<String>;
    fn slots(&self) -> io::Result<Slots>;
    fn monitor(&mut self) -> Monitor;
    fn entries(&self, path: &Path) -> io::Result<Vec<(PathBuf, bool)>>;
    fn page(&self, path: &Path, start: u64) -> io::Result<(Vec<String>, u64)>;
}
#[derive(Default)]
pub struct Device {
    previous: Vec<(u64, u64)>,
}
impl Readings for Device {
    fn date(&self, tz: &str) -> Date {
        let tz = tz.to_owned();
        Date::Reading(std::thread::spawn(move || {
            command(
                ui::device::timed("date", "3")
                    .env("TZ", tz)
                    .arg("+%Y-%m-%d %H:%M"),
            )
            .unwrap_or_default()
        }))
    }
    fn battery(&self) -> String {
        let base = "/sys/class/power_supply/bq27220-0";
        format!(
            "{}%{}",
            read(&format!("{base}/capacity")),
            if read(&format!("{base}/status")) == "Charging" {
                "+"
            } else {
                ""
            }
        )
    }
    fn slots(&self) -> io::Result<Slots> {
        slots()
    }
    fn about(&self) -> Vec<String> {
        let release = read("/etc/zerodeck-release");
        let version = release
            .lines()
            .find_map(|l| l.strip_prefix("VERSION="))
            .unwrap_or("?")
            .trim_matches('"');
        let mut s = std::mem::MaybeUninit::uninit();
        let space = unsafe {
            if libc::statvfs(c"/".as_ptr(), s.as_mut_ptr()) == 0 {
                let s = s.assume_init();
                format!("{} MiB", s.f_bavail * s.f_frsize / 1048576)
            } else {
                "?".into()
            }
        };
        vec![
            format!("zerodeck {version}"),
            read("/proc/sys/kernel/hostname"),
            format!("Linux {}", read("/proc/sys/kernel/osrelease")),
            format!("wlan0  {}", ip()),
            format!("Uptime  {}", uptime()),
            format!("Root free  {space}"),
        ]
    }
    fn monitor(&mut self) -> Monitor {
        let mut usage = Vec::new();
        let mut samples = Vec::new();
        for l in read("/proc/stat")
            .lines()
            .filter(|l| l.as_bytes().get(3).is_some_and(u8::is_ascii_digit))
        {
            let times: Vec<u64> = l
                .split_whitespace()
                .skip(1)
                .take(8)
                .filter_map(|x| x.parse().ok())
                .collect();
            if times.len() < 5 {
                continue;
            }
            let total = times.iter().sum::<u64>();
            let idle = times[3] + times[4];
            let percent = self.previous.get(samples.len()).and_then(|&(t, i)| {
                let dt = total.saturating_sub(t);
                (dt > 0).then(|| 100 * dt.saturating_sub(idle.saturating_sub(i)) / dt)
            });
            usage.push(percent);
            samples.push((total, idle));
        }
        self.previous = samples;
        let mem = read("/proc/meminfo");
        let kb = |key: &str| {
            mem.lines()
                .find_map(|l| l.strip_prefix(key))
                .and_then(|s| s.split_whitespace().next()?.parse::<u64>().ok())
                .unwrap_or(0)
        };
        let total = kb("MemTotal:");
        let temp = read("/sys/class/thermal/thermal_zone0/temp")
            .parse::<i32>()
            .unwrap_or(0)
            / 1000;
        let mut procs = Vec::new();
        if let Ok(entries) = fs::read_dir("/proc") {
            for e in entries.flatten() {
                if e.file_name().to_string_lossy().parse::<u32>().is_err() {
                    continue;
                }
                let s = fs::read_to_string(e.path().join("status")).unwrap_or_default();
                if let Some(rss) = s
                    .lines()
                    .find_map(|l| l.strip_prefix("VmRSS:"))
                    .and_then(|v| v.split_whitespace().next()?.parse::<u64>().ok())
                {
                    let name = s
                        .lines()
                        .find_map(|l| l.strip_prefix("Name:"))
                        .unwrap_or("")
                        .trim();
                    procs.push((rss, name.to_owned()));
                }
            }
        }
        procs.sort_unstable_by(|a, b| b.cmp(a));
        procs.truncate(3);
        Monitor {
            cores: usage,
            used: total.saturating_sub(kb("MemAvailable:")) / 1024,
            total: total / 1024,
            temperature: temp,
            battery: self.battery(),
            uptime: uptime(),
            processes: procs,
        }
    }
    fn entries(&self, path: &Path) -> io::Result<Vec<(PathBuf, bool)>> {
        let mut files = Vec::new();
        for e in fs::read_dir(path)? {
            let p = e?.path();
            files.push((p.clone(), p.is_dir()));
        }
        files.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        Ok(files)
    }
    fn page(&self, path: &Path, start: u64) -> io::Result<(Vec<String>, u64)> {
        use std::io::{Read, Seek, SeekFrom};
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(path)?;
        if !f.metadata()?.is_file() {
            return Err(io::Error::other("Choose a regular file"));
        }
        if start > 0 {
            f.seek(SeekFrom::Start(start))?;
        }
        let mut buf = [0; 512];
        let n = f.read(&mut buf)?;
        let mut rows = Vec::new();
        let mut used = 0;
        let mut row = String::new();
        for &b in &buf[..n] {
            if row.len() == 38 && b != b'\n' {
                rows.push(std::mem::take(&mut row));
                if rows.len() == 7 {
                    break;
                }
            }
            used += 1;
            match b {
                b'\n' => {
                    rows.push(std::mem::take(&mut row));
                    if rows.len() == 7 {
                        break;
                    }
                }
                b'\r' => {}
                32..=126 => row.push(b as char),
                _ => row.push('.'),
            }
        }
        if !row.is_empty() {
            rows.push(row)
        }
        Ok((rows, start + used))
    }
}

#[test]
fn slots_parse_the_updater_status() {
    let status = "running=a\ncommitted=a\ntryboot=0\npending=-\nversion=x\nslot_a=x\nslot_b=9bebf5c-20261201T223429Z\n";
    assert_eq!(
        Slots::parse(status),
        Some(Slots {
            running: 'a',
            other: 'b',
            other_version: "9bebf5c-20261201T223429Z".into(),
        })
    );
    assert_eq!(Slots::parse("committed=a\n"), None);
}
