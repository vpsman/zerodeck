//! zdctl: flash, update and inspect a zerodeck device from a PC.
//!
//! The device is reached with the system `ssh` (an alias in an ssh_config),
//! over the USB gadget's network link. A full flash goes to the running
//! device, which rewrites its own card; a device that does not boot is
//! flashed through rpiboot on the machine it is plugged into.
//!
//! Settings come from `~/.config/zerodeck/zdctl.conf` (`key = value`) and
//! the environment (`ZD_DEVICE`, `ZD_SSH_CONFIG`, `ZD_USB_HOST`,
//! `ZD_RPIBOOT_DIR`); nothing machine-specific lives in the repository.

mod audio;
mod png;

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::process::{Command, ExitCode, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

type Result<T> = std::result::Result<T, String>;

const USAGE: &str = "usage: zdctl <command>
  status                     slots, versions and trial state
  update BUNDLE [--no-commit] [--check CMD]...
                             install BUNDLE into the inactive slot, boot it once,
                             check it, then commit it or roll back
  rollback                   reboot into the committed slot
  wait [SECS]                wait until the device answers over ssh
  logs                       kernel log, syslog and the boot record (slots, initramfs, guard)
  mem                        memory use, largest processes first
  screenshot OUT.png         capture the LCD framebuffer
  audio [--save REC.wav]     speaker-to-microphone loopback test
  flash IMAGE [--yes SERIAL] [--usb-boot]
                             write a full sdcard.img: the running device
                             rewrites its own card; a device in Boot mode
                             (or --usb-boot) is written through rpiboot.
                             Without --yes, only identifies the device

settings (~/.config/zerodeck/zdctl.conf or environment):
  device      ssh alias of the device              (ZD_DEVICE, default zd)
  lan_device  ssh alias of the device over wired Ethernet (ZD_LAN_DEVICE);
              with the USB switch at Host the USB link is gone, so zdctl
              uses whichever of the two answers
  ssh_config  ssh_config with that alias           (ZD_SSH_CONFIG,
                                                    default ~/.config/zerodeck/ssh_config)
  usb_host    ssh target the device is plugged into (ZD_USB_HOST; flash only)
  rpiboot_dir usbboot checkout on usb_host          (ZD_RPIBOOT_DIR, default usbboot)
  passphrase_file  file holding a test image's disk passphrase (ZD_PASSPHRASE_FILE);
                   while the device waits at its unlock screen, zdctl types it
                   over USB serial (first boot: sets it, and saves the recovery
                   key next to it as FILE.recovery)";

struct Config {
    /// The alias in use now: `device` (USB link) or `lan_device` (Ethernet),
    /// whichever answered last.
    active: std::cell::RefCell<String>,
    device: String,
    lan_device: Option<String>,
    ssh_config: PathBuf,
    usb_host: Option<String>,
    rpiboot_dir: String,
    passphrase_file: Option<PathBuf>,
}

fn home() -> PathBuf {
    PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| ".".into()))
}

impl Config {
    fn load() -> Config {
        let mut file = BTreeMap::new();
        let path = home().join(".config/zerodeck/zdctl.conf");
        if let Ok(text) = std::fs::read_to_string(&path) {
            for line in text.lines() {
                let line = line.trim();
                if line.starts_with('#') {
                    continue;
                }
                if let Some((k, v)) = line.split_once('=') {
                    file.insert(k.trim().to_string(), v.trim().to_string());
                }
            }
        }
        let get = |env: &str, key: &str| std::env::var(env).ok().or_else(|| file.get(key).cloned());
        Config {
            active: std::cell::RefCell::new(
                get("ZD_DEVICE", "device").unwrap_or_else(|| "zd".into()),
            ),
            device: get("ZD_DEVICE", "device").unwrap_or_else(|| "zd".into()),
            lan_device: get("ZD_LAN_DEVICE", "lan_device"),
            ssh_config: get("ZD_SSH_CONFIG", "ssh_config")
                .map(PathBuf::from)
                .unwrap_or_else(|| home().join(".config/zerodeck/ssh_config")),
            usb_host: get("ZD_USB_HOST", "usb_host"),
            rpiboot_dir: get("ZD_RPIBOOT_DIR", "rpiboot_dir").unwrap_or_else(|| "usbboot".into()),
            passphrase_file: get("ZD_PASSPHRASE_FILE", "passphrase_file").map(PathBuf::from),
        }
    }

    fn ssh(&self, target: &str) -> Command {
        let mut c = Command::new("ssh");
        c.arg("-F").arg(&self.ssh_config).args([
            "-o",
            "BatchMode=yes",
            "-o",
            "ServerAliveInterval=5",
        ]);
        c.arg(target);
        c
    }

    /// Run a shell command on the device and return its stdout.
    fn device(&self, cmd: &str) -> Result<String> {
        let out = self
            .ssh(&self.target())
            .arg(as_root(cmd))
            .stderr(Stdio::inherit())
            .output()
            .map_err(|e| format!("ssh: {e}"))?;
        if !out.status.success() {
            return Err(format!("device: `{cmd}` failed ({})", out.status));
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    /// The ssh alias in use now.
    fn target(&self) -> String {
        self.active.borrow().clone()
    }

    fn answers(&self, alias: &str) -> bool {
        self.ssh(alias)
            .args(["-o", "ConnectTimeout=4", "true"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    }

    /// Whether the device answers over either link; switches to the one
    /// that does.
    fn reachable(&self) -> bool {
        let current = self.target();
        if self.answers(&current) {
            return true;
        }
        for alias in [Some(&self.device), self.lan_device.as_ref()]
            .into_iter()
            .flatten()
        {
            if *alias != current && self.answers(alias) {
                eprintln!("(reaching the device as {alias})");
                *self.active.borrow_mut() = alias.clone();
                return true;
            }
        }
        false
    }

    fn usb_host(&self) -> Result<&str> {
        self.usb_host.as_deref().ok_or_else(|| {
            "set usb_host (ZD_USB_HOST): the ssh target the device is plugged into".into()
        })
    }

    fn on_usb_host(&self, cmd: &str) -> Result<String> {
        let out = self
            .ssh(self.usb_host()?)
            .arg(cmd)
            .stderr(Stdio::inherit())
            .output()
            .map_err(|e| format!("ssh: {e}"))?;
        if !out.status.success() {
            return Err(format!("usb host: `{cmd}` failed ({})", out.status));
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }
}

/// Run `cmd` as root on the device: directly if the ssh login is root
/// (older images), else through passwordless sudo (the zdtest account on
/// test images; root cannot log in over SSH).
fn as_root(cmd: &str) -> String {
    let q = format!("'{}'", cmd.replace('\'', "'\\''"));
    format!("if [ \"$(id -u)\" = 0 ]; then exec sh -c {q}; else exec sudo -n sh -c {q}; fi")
}

/// `zerodeck-update status` as a map.
fn status(cfg: &Config) -> Result<BTreeMap<String, String>> {
    let text = cfg.device("zerodeck-update status")?;
    Ok(text
        .lines()
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect())
}

fn field<'a>(st: &'a BTreeMap<String, String>, key: &str) -> &'a str {
    st.get(key).map_or("?", String::as_str)
}

fn wait_up(cfg: &Config, timeout: Duration) -> bool {
    let start = Instant::now();
    let mut unlock = cfg.passphrase_file.is_some() && cfg.usb_host.is_some();
    // After an unlock the device is booting, not asking: only check that it
    // answers for a while (usb_unlock itself waits up to 20 s for a prompt).
    let mut unlocked = None::<Instant>;
    while start.elapsed() < timeout {
        if cfg.reachable() {
            return true;
        }
        if unlock && unlocked.is_none_or(|t| t.elapsed() > Duration::from_secs(60)) {
            let asked = Instant::now();
            match usb_unlock(cfg) {
                // It waited for a prompt; check again straight away (unless
                // it gave up at once, e.g. the USB host is unreachable).
                Unlock::NotWaiting if asked.elapsed() > Duration::from_secs(5) => continue,
                Unlock::NotWaiting => {}
                Unlock::Done => {
                    eprintln!("unlocked remotely");
                    unlocked = Some(Instant::now());
                }
                Unlock::Stop(why) => {
                    eprintln!("USB unlock: {why}");
                    unlock = false;
                }
            }
        }
        sleep(Duration::from_secs(2));
    }
    false
}

enum Unlock {
    NotWaiting,
    Done,
    Stop(String),
}

/// The USB host's half of zerodeck-unlock's serial protocol (test images):
/// wait for `zerodeck-unlock: passphrase?`, send the passphrase, read the
/// verdict. The passphrase is the first line of stdin, read by the login
/// shell before bash reads the rest as this script, so it never appears in a
/// command line.
const USB_UNLOCK: &str = r#"# In a subshell: the login shell is a session leader, and opening the tty
# there would make it the controlling terminal, so reads from it stop.
(
# Open fd 3 to the device on the first transport where it is asking for
# the passphrase: the gadget's serial port, then TCP 7476 on its Ethernet
# address ($ZD_NET), then TCP over the USB network link.
asked() {
	local until=$((SECONDS + 3))
	while [ $SECONDS -lt $until ]; do
		IFS= read -r -t 2 line <&3 || continue
		case "$line" in *"zerodeck-unlock: passphrase?"*) return 0 ;; esac
	done
	return 1
}
# Keep watching every transport for up to 20 s, so a prompt is answered
# within a second or so of the device starting to ask.
ok=
end=$((SECONDS + 20))
while [ -z "$ok" ] && [ $SECONDS -lt $end ]; do
	t=$(ls /dev/serial/by-id/*zerodeck* 2>/dev/null | head -n1)
	# -hupcl: closing the port must not drop DTR, which hangs up the
	# device's end; it reopens a moment later, and a passphrase sent in
	# that gap is lost. clocal: opening must not wait for carrier.
	if [ -n "$t" ] && timeout 2 stty -F "$t" raw -echo clocal -hupcl 2>/dev/null; then
		exec 3<>"$t" && asked && ok=1
	fi
	for a in $ZD_NET 10.55.0.1; do
		[ -n "$ok" ] && break
		exec 3<&- 3>&-
		# Bound the connect: an address that drops packets would otherwise
		# hold up the other transports for the OS connect timeout.
		timeout 1 bash -c ": <>/dev/tcp/$a/7476" 2>/dev/null || continue
		{ exec 3<>"/dev/tcp/$a/7476"; } 2>/dev/null && asked && ok=1
	done
	[ -n "$ok" ] || sleep 0.5
done
[ -n "$ok" ] || exit 3
# The leading newline ends any partial line on the device: bytes echoed
# back before stty made the port raw would otherwise prefix "unlock".
printf '\nunlock %s\n' "$pass" >&3
end=$((SECONDS + 30))
while [ $SECONDS -lt $end ]; do
	IFS= read -r -t 5 line <&3 || continue
	line=${line%$'\r'}
	case "$line" in
	*"zerodeck-unlock: ok"*) exit 0 ;;
	*"zerodeck-unlock: recovery "*) echo "${line##*recovery }"; exit 0 ;;
	*"zerodeck-unlock: wrong"*) exit 5 ;;
	*"zerodeck-unlock: failed"*) echo "${line#*failed }" >&2; exit 6 ;;
	esac
done
exit 7
)
"#;

/// The device's address on the USB gadget link.
const USB_DEVICE_ADDRESS: &str = "10.55.0.1";

/// The address an ssh alias resolves to (`ssh -G`).
fn device_address(cfg: &Config, alias: &str) -> Option<String> {
    let out = Command::new("ssh")
        .arg("-F")
        .arg(&cfg.ssh_config)
        .arg("-G")
        .arg(alias)
        .output()
        .ok()?;
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .find_map(|l| l.strip_prefix("hostname ").map(|h| h.trim().to_string()))
        // Goes into a shell command: plain hostnames and addresses only.
        .filter(|h| {
            !h.is_empty()
                && h.chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':'))
        })
}

fn usb_unlock(cfg: &Config) -> Unlock {
    let Some(path) = &cfg.passphrase_file else {
        return Unlock::NotWaiting;
    };
    let pass = match std::fs::read_to_string(path) {
        Ok(p) => p.trim_end_matches(['\r', '\n']).to_string(),
        Err(e) => return Unlock::Stop(format!("{}: {e}", path.display())),
    };
    let Ok(host) = cfg.usb_host() else {
        return Unlock::NotWaiting;
    };
    // Try the USB serial port first, then TCP to the device's Ethernet
    // address (lan_device), then TCP over the USB network link: the USB
    // switch may be anywhere, and may move.
    let net: Vec<String> = [Some(cfg.device.as_str()), cfg.lan_device.as_deref()]
        .into_iter()
        .flatten()
        .filter_map(|a| device_address(cfg, a))
        .filter(|a| a != USB_DEVICE_ADDRESS)
        .collect();
    let net = net.join(" ");
    let mut child = match cfg
        .ssh(host)
        .arg(format!(
            "IFS= read -r pass && export pass && export ZD_NET='{net}' && exec timeout 60 bash -s"
        ))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(c) => c,
        Err(e) => return Unlock::Stop(format!("ssh: {e}")),
    };
    let input = format!("{pass}\n{USB_UNLOCK}");
    let _ = child.stdin.take().unwrap().write_all(input.as_bytes());
    let out = match child.wait_with_output() {
        Ok(o) => o,
        Err(e) => return Unlock::Stop(format!("ssh: {e}")),
    };
    match out.status.code() {
        Some(0) => {
            let recovery = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !recovery.is_empty() {
                let file = path.with_extension("recovery");
                match std::fs::write(&file, format!("{recovery}\n")) {
                    Ok(()) => eprintln!(
                        "encrypting the card; recovery key saved in {}",
                        file.display()
                    ),
                    Err(e) => eprintln!(
                        "encrypting the card; could not save the recovery key to {}: {e}",
                        file.display()
                    ),
                }
            }
            Unlock::Done
        }
        Some(5) => Unlock::Stop(format!("the passphrase in {} is wrong", path.display())),
        Some(6) => Unlock::Stop(String::from_utf8_lossy(&out.stderr).trim().to_string()),
        _ => Unlock::NotWaiting,
    }
}

fn wait_down(cfg: &Config, timeout: Duration) {
    let start = Instant::now();
    while start.elapsed() < timeout && cfg.reachable() {
        sleep(Duration::from_secs(1));
    }
}

fn boot_id(cfg: &Config) -> Result<String> {
    Ok(cfg
        .device("cat /proc/sys/kernel/random/boot_id")?
        .trim()
        .to_string())
}

fn reboot_and_wait(cfg: &Config, cmd: &str) -> Result<()> {
    let before = boot_id(cfg)?;
    // On success the command doesn't return: the connection drops as the
    // device reboots (ssh exits 255). Any other failure is the command's
    // own, and its message has already gone to our stderr.
    let status = cfg
        .ssh(&cfg.target())
        .arg(as_root(cmd))
        .status()
        .map_err(|e| format!("ssh: {e}"))?;
    if let Some(code) = status.code().filter(|c| *c != 0 && *c != 255) {
        return Err(format!("device: `{cmd}` failed (exit {code})"));
    }
    wait_down(cfg, Duration::from_secs(60));
    eprintln!("waiting for the device to come back...");
    if !wait_up(cfg, Duration::from_secs(180)) {
        return Err("device did not come back within 3 minutes; power-cycle it (that always boots the committed slot)".into());
    }
    if boot_id(cfg)? == before {
        return Err(format!("device: `{cmd}` did not reboot it"));
    }
    Ok(())
}

/// The version in a bundle's manifest (its first entry).
fn bundle_version(path: &str) -> Result<String> {
    let mut f = File::open(path).map_err(|e| format!("{path}: {e}"))?;
    let mut h = [0u8; 512];
    f.read_exact(&mut h).map_err(|e| format!("{path}: {e}"))?;
    let name = String::from_utf8_lossy(&h[..100])
        .trim_end_matches('\0')
        .to_string();
    if name.trim_start_matches("./") != "manifest" {
        return Err(format!(
            "{path}: not an update bundle (first entry {name:?})"
        ));
    }
    let size = u64::from_str_radix(
        String::from_utf8_lossy(&h[124..136]).trim_matches(|c| c == '\0' || c == ' '),
        8,
    )
    .map_err(|e| format!("{path}: {e}"))?;
    let mut text = String::new();
    f.take(size)
        .read_to_string(&mut text)
        .map_err(|e| format!("{path}: {e}"))?;
    text.lines()
        .find_map(|l| l.strip_prefix("version "))
        .map(str::to_string)
        .ok_or_else(|| format!("{path}: manifest has no version"))
}

const DEFAULT_CHECKS: &[&str] = &[
    "test -e /dev/fb_lcd",
    "grep -q 'Name=\"tca8418' /proc/bus/input/devices",
    "mountpoint -q /data",
    "pidof zerodeck-desk",
    "test -d /sys/class/net/wlan0",
];

fn health(cfg: &Config, extra: &[String]) -> Vec<String> {
    let mut failed = Vec::new();
    for check in DEFAULT_CHECKS
        .iter()
        .map(|s| s.to_string())
        .chain(extra.iter().cloned())
    {
        let ok = cfg
            .ssh(&cfg.target())
            .arg(as_root(&check))
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        eprintln!("  {} {check}", if ok { "ok  " } else { "FAIL" });
        if !ok {
            failed.push(check);
        }
    }
    failed
}

fn cmd_update(cfg: &Config, args: &[String]) -> Result<()> {
    let mut bundle = None;
    let mut commit = true;
    let mut checks = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--no-commit" => commit = false,
            "--check" => checks.push(it.next().ok_or("--check needs a command")?.clone()),
            _ if bundle.is_none() => bundle = Some(a.clone()),
            _ => return Err(format!("unexpected argument {a}")),
        }
    }
    let bundle = bundle.ok_or("update needs a bundle (output/images/zerodeck-update.tar)")?;
    let version = bundle_version(&bundle)?;

    let before = status(cfg)?;
    let running = field(&before, "running").to_string();
    if field(&before, "committed") != running {
        return Err(format!(
            "slot {running} is on trial; commit or roll back first"
        ));
    }
    let target = if running == "a" { "b" } else { "a" };
    eprintln!(
        "installing {version} into slot {target} (running {running}, {})",
        field(&before, "version")
    );

    let start = Instant::now();
    let file = File::open(&bundle).map_err(|e| format!("{bundle}: {e}"))?;
    let st = cfg
        .ssh(&cfg.target())
        .arg("-C")
        .arg(as_root("zerodeck-update install"))
        .stdin(file)
        .status()
        .map_err(|e| format!("ssh: {e}"))?;
    if !st.success() {
        return Err("install failed; the running slot is untouched".into());
    }
    eprintln!(
        "installed in {:.0?}; booting slot {target} once",
        start.elapsed()
    );

    reboot_and_wait(cfg, "zerodeck-update try")?;
    let after = status(cfg)?;
    let mut problems = Vec::new();
    if field(&after, "running") != target {
        problems.push(format!(
            "booted slot {} instead of {target}",
            field(&after, "running")
        ));
    }
    if field(&after, "version") != version {
        problems.push(format!(
            "runs {} instead of {version}",
            field(&after, "version")
        ));
    }
    if problems.is_empty() {
        sleep(Duration::from_secs(8));
        eprintln!("health checks:");
        problems.extend(
            health(cfg, &checks)
                .into_iter()
                .map(|c| format!("check failed: {c}")),
        );
    }

    if !problems.is_empty() {
        for p in &problems {
            eprintln!("problem: {p}");
        }
        if field(&after, "running") == target {
            eprintln!("rolling back to slot {running}");
            reboot_and_wait(cfg, "zerodeck-update rollback")?;
        }
        let now = status(cfg)?;
        return Err(format!(
            "update not committed; device runs slot {} ({})",
            field(&now, "running"),
            field(&now, "version")
        ));
    }
    if !commit {
        println!(
            "slot {target} runs {version} on trial (not committed; the guard rolls back in 5 min)"
        );
        return Ok(());
    }
    cfg.device("zerodeck-update commit")?;
    let now = status(cfg)?;
    if field(&now, "committed") != target {
        return Err(format!(
            "commit did not take: committed={}",
            field(&now, "committed")
        ));
    }
    println!("committed slot {target}: {version}");
    Ok(())
}

fn cmd_screenshot(cfg: &Config, out: &str) -> Result<()> {
    let geom = cfg.device(
        "f=$(basename $(readlink -f /dev/fb_lcd)); d=/sys/class/graphics/$f; \
         echo $(cat $d/virtual_size) $(cat $d/bits_per_pixel) $(cat $d/stride)",
    )?;
    let nums: Vec<usize> = geom
        .replace(',', " ")
        .split_whitespace()
        .filter_map(|s| s.parse().ok())
        .collect();
    let [w, h, bpp, stride] = nums[..] else {
        return Err(format!("unexpected framebuffer geometry {geom:?}"));
    };
    if bpp != 16 {
        return Err(format!(
            "framebuffer is {bpp} bpp; only RGB565 is supported"
        ));
    }
    let raw = cfg
        .ssh(&cfg.target())
        .arg(as_root(&format!("head -c {} /dev/fb_lcd", stride * h)))
        .output()
        .map_err(|e| format!("ssh: {e}"))?
        .stdout;
    if raw.len() < stride * h {
        return Err(format!(
            "short framebuffer read: {} of {} bytes",
            raw.len(),
            stride * h
        ));
    }
    let mut rgb = Vec::with_capacity(w * h * 3);
    for y in 0..h {
        for x in 0..w {
            let i = y * stride + x * 2;
            let p = u16::from_le_bytes([raw[i], raw[i + 1]]);
            let (r, g, b) = ((p >> 11) & 0x1f, (p >> 5) & 0x3f, p & 0x1f);
            rgb.extend_from_slice(&[
                (r << 3 | r >> 2) as u8,
                (g << 2 | g >> 4) as u8,
                (b << 3 | b >> 2) as u8,
            ]);
        }
    }
    std::fs::write(out, png::encode_rgb(w as u32, h as u32, &rgb))
        .map_err(|e| format!("{out}: {e}"))?;
    println!("{out}: {w}x{h}");
    Ok(())
}

/// Play a 1 kHz tone on the speaker while recording the microphone, and
/// check the recording has it: strong during the tone, absent after it,
/// and well above neighbouring frequencies.
fn cmd_audio(cfg: &Config, args: &[String]) -> Result<()> {
    let save = match args {
        [] => None,
        [flag, path] if flag == "--save" => Some(path.clone()),
        _ => return Err("usage: zdctl audio [--save REC.wav]".into()),
    };
    const FREQ: f64 = 1000.0;
    let mut push = cfg
        .ssh(&cfg.target())
        .arg(as_root("cat > /tmp/zd-tone.wav"))
        .stdin(Stdio::piped())
        .spawn()
        .map_err(|e| format!("ssh: {e}"))?;
    push.stdin
        .take()
        .unwrap()
        .write_all(&audio::tone_wav(FREQ, 1.0))
        .map_err(|e| format!("sending the tone: {e}"))?;
    if !push.wait().map_err(|e| format!("ssh: {e}"))?.success() {
        return Err("could not copy the tone to the device".into());
    }
    // Record 3 s; the tone plays from about 0.7 s to 1.7 s.
    let out = cfg
        .ssh(&cfg.target())
        .arg(as_root(
            "export PIPEWIRE_RUNTIME_DIR=/run/pipewire; r=/tmp/zd-rec.wav; \
             v=$(wpctl get-volume @DEFAULT_AUDIO_SINK@ | awk '{print $2}'); \
             wpctl set-volume @DEFAULT_AUDIO_SINK@ 1.0; \
             arecord -q -D default -f S16_LE -r 48000 -c 2 -d 3 $r & sleep 0.7; \
             aplay -q -D default /tmp/zd-tone.wav; wait; \
             [ -n \"$v\" ] && wpctl set-volume @DEFAULT_AUDIO_SINK@ $v; \
             cat $r; rm -f $r /tmp/zd-tone.wav",
        ))
        .stderr(Stdio::inherit())
        .output()
        .map_err(|e| format!("ssh: {e}"))?;
    if !out.status.success() {
        return Err(format!("recording failed ({})", out.status));
    }
    if let Some(path) = &save {
        std::fs::write(path, &out.stdout).map_err(|e| format!("{path}: {e}"))?;
    }
    let mut pass = false;
    for (ch, name) in [(0, "left (mic)"), (1, "right")] {
        let x = audio::wav_channel(&out.stdout, ch)?;
        let during = audio::window(&x, 1.0, 0.4);
        let after = audio::window(&x, 2.3, 0.4);
        let tone = audio::level(during, FREQ);
        let quiet = audio::level(after, FREQ);
        let side = audio::level(during, 700.0).max(audio::level(during, 1500.0));
        let ok = tone >= 20.0 && tone >= 20.0 * quiet && tone >= 10.0 * side;
        println!(
            "{name:>11}: 1 kHz {tone:7.1} during the tone, {quiet:5.1} after; \
             neighbours {side:5.1}  {}",
            if ok { "ok" } else { "-" }
        );
        pass |= ok && ch == 0;
    }
    if pass {
        println!("audio loopback: ok");
        Ok(())
    } else {
        Err("audio loopback: the microphone did not hear the speaker".into())
    }
}

fn cmd_mem(cfg: &Config) -> Result<()> {
    print!("{}", cfg.device("free -k")?);
    let procs = cfg.device(
        "for s in /proc/[0-9]*/status; do awk '/^Name:/{n=$2} /^Pid:/{p=$2} /^VmRSS:/{r=$2} \
         END{if (r) print r, p, n}' $s 2>/dev/null; done",
    )?;
    let mut rows: Vec<(u64, String)> = procs
        .lines()
        .filter_map(|l| {
            let (rss, rest) = l.split_once(' ')?;
            Some((rss.parse().ok()?, rest.to_string()))
        })
        .collect();
    rows.sort_by_key(|a| std::cmp::Reverse(a.0));
    println!("\n  RSS kB  PID NAME");
    for (rss, rest) in rows.iter().take(15) {
        println!("{rss:>8}  {rest}");
    }
    Ok(())
}

/// The byte ranges of an image a fresh card needs: the MBR through slot a
/// (p1 boot, p2 rootfs a), and p4 (data). Slot b (p3) is filled by the first
/// update, so it is skipped.
fn image_ranges(path: &str) -> Result<Vec<(u64, u64)>> {
    let mut f = File::open(path).map_err(|e| format!("{path}: {e}"))?;
    let mut mbr = [0u8; 512];
    f.read_exact(&mut mbr).map_err(|e| format!("{path}: {e}"))?;
    if mbr[510..512] != [0x55, 0xAA] {
        return Err(format!("{path}: no MBR"));
    }
    let part = |i: usize| {
        let e = &mbr[446 + 16 * i..446 + 16 * (i + 1)];
        let start = u32::from_le_bytes(e[8..12].try_into().unwrap()) as u64 * 512;
        let len = u32::from_le_bytes(e[12..16].try_into().unwrap()) as u64 * 512;
        (start, len)
    };
    let image_len = f.metadata().map_err(|e| format!("{path}: {e}"))?.len();
    let (a_start, a_len) = part(1);
    let (d_start, d_len) = part(3);
    if a_len == 0 || d_len == 0 || d_start + d_len > image_len {
        return Err(format!(
            "{path}: not a zerodeck A/B image (needs partitions 2 and 4)"
        ));
    }
    Ok(vec![(0, a_start + a_len), (d_start, d_len)])
}

fn local_sha256(path: &str, offset: u64, len: u64) -> Result<String> {
    let mut child = Command::new("sha256sum")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|e| format!("sha256sum: {e}"))?;
    let mut f = File::open(path).map_err(|e| format!("{path}: {e}"))?;
    f.seek(SeekFrom::Start(offset))
        .map_err(|e| format!("{path}: {e}"))?;
    io::copy(&mut f.take(len), child.stdin.as_mut().unwrap())
        .map_err(|e| format!("sha256sum: {e}"))?;
    drop(child.stdin.take());
    let out = child
        .wait_with_output()
        .map_err(|e| format!("sha256sum: {e}"))?;
    Ok(String::from_utf8_lossy(&out.stdout)
        .split_whitespace()
        .next()
        .unwrap_or("")
        .to_string())
}

/// The board serial as rpiboot's mass-storage gadget reports it (16 hex digits).
fn board_serial(cfg: &Config) -> Result<String> {
    let s = cfg.device("tr -d '\\0' < /proc/device-tree/serial-number")?;
    Ok(format!("{:0>16}", s.trim()))
}

/// A full flash gives the device a fresh data partition and so a new SSH
/// host key; drop the old one from the known_hosts file the ssh_config uses.
fn forget_host_key(cfg: &Config) {
    let Ok(out) = Command::new("ssh")
        .arg("-F")
        .arg(&cfg.ssh_config)
        .arg("-G")
        .arg(&cfg.device)
        .output()
    else {
        return;
    };
    let conf = String::from_utf8_lossy(&out.stdout);
    let get = |k: &str| {
        conf.lines()
            .find_map(|l| l.strip_prefix(k).map(|v| v.trim().to_string()))
    };
    if let (Some(host), Some(files)) = (get("hostname "), get("userknownhostsfile ")) {
        for file in files.split_whitespace() {
            let file = file.replace('~', &home().to_string_lossy());
            let _ = Command::new("ssh-keygen")
                .args(["-q", "-R", &host, "-f", &file])
                .output();
        }
    }
}

const CARD_GLOB: &str = "/dev/disk/by-id/usb-mmcblk0_Raspberry_Pi_multi-function_USB_device_*-0:0";

/// Add the ROM (0a5c:2764) to usb-storage's ignore quirks, then unbind
/// usb-storage from any ROM interface it already holds. The quirk lasts
/// until the module reloads; `options usb-storage quirks=0a5c:2764:i` in
/// modprobe.d keeps it.
const ROM_RELEASE_USB_STORAGE: &str = r#"set -e
q=/sys/module/usb_storage/parameters/quirks
if [ -e $q ]; then
  cur=$(cat $q)
  case ",$cur," in *,0a5c:2764:i,*) ;; *) echo "${cur:+$cur,}0a5c:2764:i" | sudo -n tee $q >/dev/null ;; esac
fi
for i in /sys/bus/usb/drivers/usb-storage/*:*; do
  [ -e "$i" ] || continue
  d=$(readlink -f "$i/..")
  if [ "$(cat $d/idVendor)" = 0a5c ] && [ "$(cat $d/idProduct)" = 2764 ]; then
    echo "${i##*/}" | sudo -n tee /sys/bus/usb/drivers/usb-storage/unbind >/dev/null
  fi
done"#;

/// Stream the image ranges to `zerodeck-update reflash` on the running
/// device, which stages and verifies them in RAM before it writes the card.
fn flash_on_device(cfg: &Config, image: &str, ranges: &[(u64, u64)]) -> Result<()> {
    let mut header = String::from("zerodeck-reflash 1\n");
    for &(offset, len) in ranges {
        let sha = local_sha256(image, offset, len)?;
        header.push_str(&format!("range {offset} {len} {sha}\n"));
    }
    header.push_str("data\n");
    let start = Instant::now();
    let mut child = cfg
        .ssh(&cfg.target())
        .arg("-C")
        .arg(as_root("zerodeck-update reflash"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|e| format!("ssh: {e}"))?;
    let sent = (|| -> io::Result<u64> {
        let mut out = io::BufWriter::with_capacity(1 << 20, child.stdin.take().unwrap());
        out.write_all(header.as_bytes())?;
        let mut src = File::open(image)?;
        let mut buf = vec![0u8; 64 << 10];
        let mut data = 0;
        for &(offset, len) in ranges {
            src.seek(SeekFrom::Start(offset))?;
            let mut left = len;
            while left > 0 {
                let n = left.min(buf.len() as u64) as usize;
                src.read_exact(&mut buf[..n])?;
                if buf[..n].iter().all(|&b| b == 0) {
                    out.write_all(b"Z")?;
                } else {
                    out.write_all(b"D")?;
                    out.write_all(&buf[..n])?;
                    data += n as u64;
                }
                left -= n as u64;
            }
        }
        out.flush()?;
        Ok(data)
    })();
    let mut reply = String::new();
    let _ = child.stdout.take().unwrap().read_to_string(&mut reply);
    let _ = child.wait();
    let sent = sent.map_err(|e| format!("sending the image: {e}"))?;
    if !reply.contains("verified;") {
        return Err("the device did not accept the image; its card is untouched".into());
    }
    eprintln!(
        "sent {} MiB and verified on the device in {:.0?}; it is rewriting its card",
        sent >> 20,
        start.elapsed()
    );
    forget_host_key(cfg);
    sleep(Duration::from_secs(10));
    if !wait_up(cfg, Duration::from_secs(300)) {
        return Err(
            "device did not come back; check the serial console, or USB-boot it (zdctl flash --usb-boot)"
                .into(),
        );
    }
    let st = status(cfg)?;
    println!(
        "running slot {} ({})",
        field(&st, "running"),
        field(&st, "version")
    );
    Ok(())
}

fn cmd_flash(cfg: &Config, args: &[String]) -> Result<()> {
    const FLASH_USAGE: &str = "usage: zdctl flash IMAGE [--yes SERIAL] [--usb-boot]";
    let mut image = None;
    let mut confirm = None;
    let mut usb_boot = false;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--yes" => confirm = Some(it.next().ok_or(FLASH_USAGE)?.clone()),
            "--usb-boot" => usb_boot = true,
            _ if image.is_none() && !a.starts_with('-') => image = Some(a.clone()),
            _ => return Err(FLASH_USAGE.into()),
        }
    }
    let image = &image.ok_or("flash needs an image (output/images/sdcard.img)")?;
    let ranges = image_ranges(image)?;
    let len: u64 = ranges.iter().map(|r| r.1).sum();
    let end = ranges.iter().map(|r| r.0 + r.1).max().unwrap_or(0);

    let list = || -> Result<Vec<String>> {
        Ok(cfg
            .on_usb_host(&format!("ls {CARD_GLOB} 2>/dev/null || true"))?
            .lines()
            .map(str::to_string)
            .collect())
    };
    let check_serial = |want: &Option<String>| -> Result<bool> {
        let serial = board_serial(cfg)?;
        match want {
            None => {
                println!(
                    "device {serial} is up; to rewrite its card with {image} ({len} bytes), \
                     run again with --yes {serial}"
                );
                Ok(false)
            }
            Some(w) if w != &serial => Err(format!(
                "--yes {w} does not match the running device's serial {serial}"
            )),
            Some(_) => Ok(true),
        }
    };

    // The normal path: the running device rewrites its own card. USB boot
    // (rpiboot) is for a device that does not boot.
    if !usb_boot && cfg.reachable() {
        if !check_serial(&confirm)? {
            return Ok(());
        }
        return flash_on_device(cfg, image, &ranges);
    }

    let mut cards = list()?;
    if cards.is_empty()
        && cfg
            .on_usb_host("lsusb -d 0a5c:2764 || true")?
            .trim()
            .is_empty()
    {
        // Not in Boot mode. With --usb-boot and the device up, send it
        // there: without bootcode.bin on the card the ROM falls back to USB
        // boot (and stays there until the card is rewritten).
        if !usb_boot || !cfg.reachable() {
            return Err(
                "device is neither reachable over ssh nor in Boot mode: hold Boot while switching it on"
                    .into(),
            );
        }
        if !check_serial(&confirm)? {
            return Ok(());
        }
        eprintln!("sending the device to USB boot");
        let _ = cfg.device(
            "mkdir -p /boot && (mountpoint -q /boot || mount -t vfat /dev/mmcblk0p1 /boot) && \
             mount -o remount,rw /boot && mv /boot/bootcode.bin /boot/bootcode.bin.off && sync && umount /boot && \
             (sleep 1; reboot) >/dev/null 2>&1 &",
        )?;
        let start = Instant::now();
        while cfg
            .on_usb_host("lsusb -d 0a5c:2764 || true")?
            .trim()
            .is_empty()
        {
            if start.elapsed() > Duration::from_secs(90) {
                return Err(
                    "device did not reach USB boot; hold Boot while switching it on".into(),
                );
            }
            sleep(Duration::from_secs(2));
        }
    }
    if cards.is_empty() {
        // The BCM2837 ROM also offers a mass-storage interface. usb-storage
        // binds to it, and its probing resets the device while rpiboot is
        // sending the second stage, which then hangs until a power cycle.
        // Tell usb-storage to ignore the ROM and let go of it if bound.
        // rpiboot also never gets to wait forever on a device that has gone.
        eprintln!("device is in Boot mode; loading the mass-storage gadget");
        cfg.on_usb_host(ROM_RELEASE_USB_STORAGE)?;
        sleep(Duration::from_secs(1));
        if cfg
            .on_usb_host(&format!(
                "cd {} && timeout 60 sudo -n ./rpiboot -d mass-storage-gadget64 >/dev/null && echo ok || true",
                cfg.rpiboot_dir
            ))?
            .trim()
            != "ok"
        {
            return Err("rpiboot did not finish; switch the device off and on, then run again".into());
        }
        for _ in 0..20 {
            cards = list()?;
            if !cards.is_empty() {
                break;
            }
            sleep(Duration::from_secs(1));
        }
    }
    let [card] = &cards[..] else {
        return Err(format!(
            "expected exactly one card, found {}: {cards:?}",
            cards.len()
        ));
    };
    let serial = card
        .rsplit("USB_device_")
        .next()
        .and_then(|s| s.strip_suffix("-0:0"))
        .unwrap_or("")
        .to_string();
    let info = cfg.on_usb_host(&format!(
        "d=$(readlink -f {card}); echo $d $(sudo -n blockdev --getsize64 {card}) \
         $(cat /sys/block/$(basename $d)/removable); grep -c \"^$d\" /proc/mounts || true"
    ))?;
    let f: Vec<&str> = info.split_whitespace().collect();
    let [dev, size, removable, mounts] = f[..] else {
        return Err(format!("could not inspect {card}: {info:?}"));
    };
    let size: u64 = size.parse().map_err(|_| format!("bad size {size}"))?;
    println!(
        "card: {card}\n  {dev}, {:.1} GiB, removable={removable}, mounted partitions={mounts}",
        size as f64 / (1u64 << 30) as f64
    );
    if removable != "1" || mounts != "0" || size < end || size > (1u64 << 40) {
        return Err("refusing: not a removable, unmounted card of a plausible size".into());
    }
    match confirm {
        None => {
            println!("to erase it and write {image} ({len} bytes), run again with --yes {serial}");
            return Ok(());
        }
        Some(s) if s != serial => {
            return Err(format!(
                "--yes {s} does not match the card's serial {serial}"
            ));
        }
        Some(_) => {}
    }

    for &(offset, len) in &ranges {
        eprintln!("writing {len} bytes at {offset}...");
        let start = Instant::now();
        let mut child = cfg
            .ssh(cfg.usb_host()?)
            .arg("-C")
            .arg(format!(
                "sudo -n dd of={card} bs=4M seek={offset} iflag=fullblock oflag=seek_bytes,direct conv=fsync,notrunc status=none"
            ))
            .stdin(Stdio::piped())
            .spawn()
            .map_err(|e| format!("ssh: {e}"))?;
        let mut src = File::open(image).map_err(|e| format!("{image}: {e}"))?;
        src.seek(SeekFrom::Start(offset))
            .map_err(|e| format!("{image}: {e}"))?;
        io::copy(&mut src.take(len), child.stdin.as_mut().unwrap())
            .map_err(|e| format!("write: {e}"))?;
        drop(child.stdin.take());
        if !child.wait().map_err(|e| format!("ssh: {e}"))?.success() {
            return Err("dd failed".into());
        }
        let want = local_sha256(image, offset, len)?;
        let got = cfg.on_usb_host(&format!(
            "sudo -n dd if={card} bs=4M skip={offset} count={len} iflag=skip_bytes,count_bytes,direct status=none | sha256sum"
        ))?;
        let got = got.split_whitespace().next().unwrap_or("");
        if got != want {
            return Err(format!(
                "card reads back {got} at {offset}, image has {want}"
            ));
        }
        eprintln!("  written and verified in {:.0?}", start.elapsed());
    }
    // Reboot the rpiboot gadget (it has a root shell on its serial port) so
    // the device boots the new card.
    let tty = format!(
        "/dev/serial/by-id/usb-Raspberry_Pi_Raspberry_Pi_multi-function_USB_device_{serial}-if01"
    );
    let rebooted = cfg
        .on_usb_host(&format!(
            "test -e {tty} && stty -F {tty} raw -echo && printf 'sync; reboot -f\\r' > {tty} && echo ok || true"
        ))?
        .contains("ok");
    forget_host_key(cfg);
    if !rebooted {
        println!("card written and verified; switch the device off and on without Boot");
        return Ok(());
    }
    eprintln!("card written and verified; rebooting the device into it");
    if !wait_up(cfg, Duration::from_secs(180)) {
        return Err("device did not come back; switch it off and on without Boot".into());
    }
    let st = status(cfg)?;
    println!(
        "running slot {} ({})",
        field(&st, "running"),
        field(&st, "version")
    );
    Ok(())
}

fn run(args: &[String]) -> Result<()> {
    let cfg = Config::load();
    // With a lan_device, pick the link that answers before the first
    // command (the USB switch decides which one exists).
    if cfg.lan_device.is_some()
        && !matches!(
            args.first().map(String::as_str),
            Some("wait" | "flash") | None
        )
    {
        cfg.reachable();
    }
    match args.first().map(String::as_str) {
        Some("status") => {
            for (k, v) in status(&cfg)? {
                println!("{k:>9}  {v}");
            }
            Ok(())
        }
        Some("update") => cmd_update(&cfg, &args[1..]),
        Some("rollback") => {
            reboot_and_wait(&cfg, "zerodeck-update rollback")?;
            let st = status(&cfg)?;
            println!(
                "running slot {} ({})",
                field(&st, "running"),
                field(&st, "version")
            );
            Ok(())
        }
        Some("wait") => {
            let secs = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(180);
            if wait_up(&cfg, Duration::from_secs(secs)) {
                Ok(())
            } else {
                Err(format!("device not reachable after {secs}s"))
            }
        }
        Some("logs") => {
            print!(
                "{}",
                cfg.device(
                    "dmesg; echo; echo '--- /data/log/messages'; tail -n 100 /data/log/messages 2>&1; echo; echo '--- /data/log/boot.log'; cat /data/log/boot.log.1 /data/log/boot.log 2>/dev/null | tail -n 100; true"
                )?
            );
            Ok(())
        }
        Some("mem") => cmd_mem(&cfg),
        Some("audio") => cmd_audio(&cfg, &args[1..]),
        Some("screenshot") => {
            cmd_screenshot(&cfg, args.get(1).ok_or("screenshot needs an output path")?)
        }
        Some("flash") => cmd_flash(&cfg, &args[1..]),
        _ => {
            eprintln!("{USAGE}");
            Err(String::new())
        }
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            if !e.is_empty() {
                eprintln!("zdctl: {e}");
            }
            let _ = io::stderr().flush();
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::as_root;

    #[test]
    fn as_root_quotes_any_command() {
        let cmd = r#"echo "it's $((1+1))"; printf '%s\n' 'a b' "c'd""#;
        // Run the wrapper with sudo stubbed out (the test is not root).
        let script = as_root(cmd).replace("exec sudo -n sh -c", "exec sh -c");
        let out = std::process::Command::new("sh")
            .arg("-c")
            .arg(&script)
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout), "it's 2\na b\nc'd\n");
    }
}
