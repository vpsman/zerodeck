//! `zerodeck-vpn`: WireGuard and AmneziaWG connections, one interface per
//! server, from config files in /data/zerodeck/vpn (NAME.conf, in the
//! wg-quick / awg-quick format). It does what awg-quick (a bash script, not
//! on the device) would: the interface, `awg setconf`, addresses, MTU,
//! routes and DNS.
//!
//! A full tunnel (AllowedIPs 0.0.0.0/0 or ::/0) uses wg-quick's policy
//! routing: the interface marks its own packets, and everything unmarked
//! goes to table 51820, whose default route is the tunnel. Only one full
//! tunnel is up at a time; bringing up another takes the first down.
//!
//! /data/zerodeck/vpn/autoconnect lists the servers to bring up at boot.

mod config;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

const DIR: &str = "/data/zerodeck/vpn";
const RUN: &str = "/run/zerodeck-vpn";
const TABLE: &str = "51820";
const RESOLV: &str = "/etc/resolv.conf";

const USAGE: &str = "usage: zerodeck-vpn COMMAND
  list                 servers, whether each is up, and its kind
  up NAME              connect (NAME.conf in /data/zerodeck/vpn)
  down NAME            disconnect
  status [NAME]        handshake and transfer (awg show)
  info NAME            latest handshake timestamp and total transfer in bytes
  import NAME [--new]  save stdin as NAME (--new refuses existing names)
  show NAME            print stored config (root only)
  genkey                generate a private key
  pubkey [NAME]         derive public key from stdin or a stored server
  import NAME --replace replace a saved config
  remove NAME          disconnect and delete NAME
  auto NAME on|off     connect NAME at boot
  boot                 connect every autoconnect server";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let r = match args.as_slice() {
        ["list"] => list(),
        ["up", name] => valid(name).and_then(|_| up(name)),
        ["down", name] => valid(name).and_then(|_| down(name)),
        ["info", name] => valid(name).and_then(|_| info(name)),
        ["status"] => run("awg", &["show"]),
        ["status", name] => valid(name).and_then(|_| run("awg", &["show", &iface(name)])),
        ["import", name] => valid(name).and_then(|_| import(name, SaveMode::Upsert)),
        ["import", name, "--new"] => valid(name).and_then(|_| import(name, SaveMode::New)),
        ["import", name, "--replace"] => valid(name).and_then(|_| import(name, SaveMode::Replace)),
        ["genkey"] => run("awg", &["genkey"]),
        ["pubkey"] => run("awg", &["pubkey"]),
        ["pubkey", name] => valid(name).and_then(|_| {
            let config = load(name)?;
            let key = interface_key(&config.setconf)?;
            awg_input(&["pubkey"], key)
        }),
        ["show", name] => valid(name).and_then(|_| {
            if unsafe { libc::geteuid() } != 0 {
                return Err("root required".into());
            }
            let text = fs::read_to_string(conf_path(name)).map_err(|e| e.to_string())?;
            print!("{text}");
            Ok(())
        }),
        ["remove", name] => valid(name).and_then(|_| remove(name)),
        ["auto", name, on @ ("on" | "off")] => {
            valid(name).and_then(|_| set_auto(name, *on == "on"))
        }
        ["boot"] => boot(),
        _ => Err(USAGE.into()),
    };
    match r {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("zerodeck-vpn: {e}");
            ExitCode::FAILURE
        }
    }
}

/// Server names become file and interface names: keep them plain.
fn valid(name: &str) -> Result<(), String> {
    if !name.is_empty()
        && name.len() <= 32
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        Ok(())
    } else {
        Err(format!(
            "Name {name:?}: use letters, digits, - and _ only (at most 32)"
        ))
    }
}

/// The interface for a server: "vpn-" and up to 11 characters (Linux allows
/// 15), with a short hash so long names that share a prefix don't clash.
fn iface(name: &str) -> String {
    if name.len() <= 11 {
        return format!("vpn-{name}");
    }
    let h = name
        .bytes()
        .fold(5381u32, |h, b| h.wrapping_mul(33) ^ u32::from(b));
    format!("vpn-{}{:03x}", &name[..8], h & 0xfff)
}

fn conf_path(name: &str) -> PathBuf {
    Path::new(DIR).join(format!("{name}.conf"))
}

fn run(cmd: &str, args: &[&str]) -> Result<(), String> {
    let s = Command::new(cmd)
        .args(args)
        .status()
        .map_err(|e| format!("{cmd}: {e}"))?;
    if s.success() {
        Ok(())
    } else {
        Err(format!("{cmd} {}: {s}", args.join(" ")))
    }
}

/// Run and ignore failure (teardown of things that may not exist).
fn quiet(cmd: &str, args: &[&str]) {
    let _ = Command::new(cmd)
        .args(args)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
}

fn exists(ifname: &str) -> bool {
    Path::new("/sys/class/net").join(ifname).exists()
}

fn load(name: &str) -> Result<config::Config, String> {
    let path = conf_path(name);
    let text = fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    config::parse(&text).map_err(|e| format!("{}: {e}", path.display()))
}

fn private_write(path: &Path, data: &str) -> Result<(), String> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    if let Some(d) = path.parent() {
        fs::create_dir_all(d).map_err(|e| format!("{}: {e}", d.display()))?;
    }
    let mut f = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    f.write_all(data.as_bytes())
        .map_err(|e| format!("{}: {e}", path.display()))
}

fn interface_key(config: &str) -> Result<&str, String> {
    config
        .lines()
        .filter_map(|line| line.split_once('='))
        .find(|(key, _)| key.trim() == "PrivateKey")
        .map(|(_, value)| value.trim())
        .ok_or_else(|| "Missing PrivateKey".into())
}

#[test]
fn selects_interface_key() {
    assert_eq!(
        interface_key("PublicKey = example-peer\nPrivateKey = example-client"),
        Ok("example-client")
    );
    assert!(interface_key("").is_err());
}

fn awg_input(args: &[&str], text: &str) -> Result<(), String> {
    use std::io::Write;
    let mut child = Command::new("awg")
        .args(args)
        .stdin(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|e| e.to_string())?;
    let sent = writeln!(child.stdin.take().unwrap(), "{text}");
    let status = child.wait().map_err(|e| e.to_string())?;
    sent.map_err(|e| e.to_string())?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("awg {} failed", args[0]))
    }
}

fn up(name: &str) -> Result<(), String> {
    let c = load(name)?;
    if !c.ignored.is_empty() {
        eprintln!("zerodeck-vpn: {name}: ignoring {}", c.ignored.join(", "));
    }
    let ifname = iface(name);
    if exists(&ifname) {
        down(name)?;
    }
    if c.full_tunnel() {
        // One full tunnel at a time.
        for other in up_servers()? {
            if other != name
                && Path::new(RUN)
                    .join(format!("{}.full", iface(&other)))
                    .exists()
            {
                down(&other)?;
            }
        }
    }
    quiet("modprobe", &["amneziawg"]);
    run("ip", &["link", "add", "dev", &ifname, "type", "amneziawg"])?;
    let result = (|| {
        awg_input(&["setconf", &ifname, "/dev/stdin"], &c.setconf)?;
        fs::create_dir_all(RUN).map_err(|e| e.to_string())?;
        if c.full_tunnel() {
            fs::write(Path::new(RUN).join(format!("{ifname}.full")), "")
                .map_err(|e| e.to_string())?;
        }
        for a in &c.addresses {
            run("ip", &["address", "add", a, "dev", &ifname])?;
        }
        let mtu = c.mtu.unwrap_or(1420).to_string();
        run("ip", &["link", "set", "dev", &ifname, "mtu", &mtu, "up"])?;
        if c.full_tunnel() {
            run("awg", &["set", &ifname, "fwmark", TABLE])?;
            for (family, default) in [("-4", "0.0.0.0/0"), ("-6", "::/0")] {
                if !c.allowed_ips.iter().any(|a| a == default) {
                    continue;
                }
                run(
                    "ip",
                    &[
                        family, "route", "replace", default, "dev", &ifname, "table", TABLE,
                    ],
                )?;
                quiet(
                    "ip",
                    &[
                        family, "rule", "del", "not", "fwmark", TABLE, "table", TABLE,
                    ],
                );
                quiet(
                    "ip",
                    &[
                        family,
                        "rule",
                        "del",
                        "table",
                        "main",
                        "suppress_prefixlength",
                        "0",
                    ],
                );
                run(
                    "ip",
                    &[
                        family, "rule", "add", "not", "fwmark", TABLE, "table", TABLE,
                    ],
                )?;
                run(
                    "ip",
                    &[
                        family,
                        "rule",
                        "add",
                        "table",
                        "main",
                        "suppress_prefixlength",
                        "0",
                    ],
                )?;
            }
        } else {
            for a in &c.allowed_ips {
                let family = if a.contains(':') { "-6" } else { "-4" };
                run("ip", &[family, "route", "replace", a, "dev", &ifname])?;
            }
        }
        if !c.dns.is_empty() {
            let saved = Path::new(RUN).join("resolv.conf.orig");
            if !saved.exists() {
                let orig = fs::read_to_string(RESOLV).unwrap_or_default();
                private_write(&saved, &orig)?;
            }
            let text: String = c.dns.iter().map(|d| format!("nameserver {d}\n")).collect();
            fs::write(RESOLV, text).map_err(|e| format!("{RESOLV}: {e}"))?;
            fs::write(Path::new(RUN).join(format!("{ifname}.dns")), "")
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    })();
    if let Err(e) = result {
        let _ = down(name);
        return Err(e);
    }
    println!(
        "{name}: up as {ifname} ({})",
        if c.amnezia { "AmneziaWG" } else { "WireGuard" }
    );
    Ok(())
}

fn down(name: &str) -> Result<(), String> {
    let ifname = iface(name);
    if !exists(&ifname) {
        return Ok(());
    }
    let marker = Path::new(RUN).join(format!("{ifname}.full"));
    if marker.exists() {
        let _ = fs::remove_file(marker);
        for family in ["-4", "-6"] {
            quiet(
                "ip",
                &[
                    family, "rule", "del", "not", "fwmark", TABLE, "table", TABLE,
                ],
            );
            quiet(
                "ip",
                &[
                    family,
                    "rule",
                    "del",
                    "table",
                    "main",
                    "suppress_prefixlength",
                    "0",
                ],
            );
            quiet("ip", &[family, "route", "flush", "table", TABLE]);
        }
    }
    let dns_marker = Path::new(RUN).join(format!("{ifname}.dns"));
    if dns_marker.exists() {
        let saved = Path::new(RUN).join("resolv.conf.orig");
        if let Ok(orig) = fs::read_to_string(&saved) {
            let _ = fs::write(RESOLV, orig);
            let _ = fs::remove_file(&saved);
        }
        let _ = fs::remove_file(&dns_marker);
    }
    run("ip", &["link", "del", "dev", &ifname])?;
    println!("{name}: down");
    Ok(())
}

fn servers() -> Result<Vec<String>, String> {
    let mut names: Vec<String> = match fs::read_dir(DIR) {
        Ok(d) => d
            .filter_map(|e| e.ok()?.file_name().into_string().ok())
            .filter_map(|f| f.strip_suffix(".conf").map(str::to_string))
            .filter(|n| valid(n).is_ok())
            .collect(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(e) => return Err(format!("{DIR}: {e}")),
    };
    names.sort();
    Ok(names)
}

fn up_servers() -> Result<Vec<String>, String> {
    Ok(servers()?
        .into_iter()
        .filter(|n| exists(&iface(n)))
        .collect())
}

fn autoconnect() -> Vec<String> {
    fs::read_to_string(Path::new(DIR).join("autoconnect"))
        .unwrap_or_default()
        .lines()
        .map(str::trim)
        .filter(|l| valid(l).is_ok())
        .map(str::to_string)
        .collect()
}

fn list() -> Result<(), String> {
    let auto = autoconnect();
    for n in servers()? {
        let kind = match load(&n) {
            Ok(c) => format!(
                "{}{}",
                if c.amnezia { "amneziawg" } else { "wireguard" },
                if c.full_tunnel() { " full" } else { " split" }
            ),
            Err(e) => format!("invalid: {e}"),
        };
        let state = if exists(&iface(&n)) { "up" } else { "down" };
        let at_boot = if auto.contains(&n) { " auto" } else { "" };
        println!("{n}\t{state}\t{kind}{at_boot}");
    }
    Ok(())
}

fn peer_values<const N: usize>(output: &str) -> Result<Vec<[u64; N]>, String> {
    output
        .lines()
        .map(|line| {
            let mut fields = line.split_whitespace();
            fields.next().ok_or("missing peer")?;
            let mut values = [0; N];
            for value in &mut values {
                *value = fields
                    .next()
                    .and_then(|s| s.parse().ok())
                    .ok_or("invalid peer counter")?;
            }
            if fields.next().is_some() {
                return Err("unexpected peer field".into());
            }
            Ok(values)
        })
        .collect()
}

fn info(name: &str) -> Result<(), String> {
    let show = |field| {
        let out = Command::new("awg")
            .args(["show", &iface(name), field])
            .output()
            .map_err(|e| e.to_string())?;
        if !out.status.success() {
            return Err(format!("could not read {field}"));
        }
        String::from_utf8(out.stdout).map_err(|_| "invalid awg output".to_owned())
    };
    let last = peer_values::<1>(&show("latest-handshakes")?)?
        .into_iter()
        .flatten()
        .max()
        .unwrap_or(0);
    let [rx, tx] = peer_values::<2>(&show("transfer")?)?
        .into_iter()
        .fold([0u64; 2], |[rx, tx], [r, t]| {
            [rx.saturating_add(r), tx.saturating_add(t)]
        });
    println!("{last}\t{rx}\t{tx}");
    Ok(())
}

#[test]
fn peer_counters() {
    assert_eq!(
        peer_values::<2>("peer-a 1 2\npeer-b 3 4").unwrap(),
        [[1, 2], [3, 4]]
    );
    assert!(peer_values::<1>("").unwrap().is_empty());
    assert!(peer_values::<2>("peer 1").is_err());
    assert!(peer_values::<1>("peer none").is_err());
}

#[derive(Clone, Copy)]
enum SaveMode {
    New,
    Replace,
    Upsert,
}

fn locked_directory(dir: &Path) -> Result<fs::File, String> {
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let lock = fs::File::open(dir).map_err(|e| e.to_string())?;
    lock.lock().map_err(|e| e.to_string())?;
    Ok(lock)
}

fn save(dir: &Path, name: &str, mode: SaveMode, text: &str) -> Result<(), String> {
    let _lock = locked_directory(dir)?;
    let destination = dir.join(format!("{name}.conf"));
    match mode {
        SaveMode::New if destination.exists() => return Err(format!("Name {name} already exists")),
        SaveMode::Replace if !destination.is_file() => return Err("Server no longer exists".into()),
        _ => {}
    }
    let stage = dir.join(format!(".import-{}", std::process::id()));
    let saved = private_write(&stage, text).and_then(|()| {
        fs::rename(&stage, destination).map_err(|e| format!("could not save {name}: {e}"))
    });
    if saved.is_err() {
        let _ = fs::remove_file(stage);
    }
    saved
}

#[test]
fn publish_modes_and_permissions() {
    use std::os::unix::fs::PermissionsExt;
    let dir = std::env::temp_dir().join(format!("zd-vpn-test-{}", std::process::id()));
    let path = dir.join("example.conf");
    assert!(save(&dir, "example", SaveMode::Replace, "missing").is_err());
    save(&dir, "example", SaveMode::New, "first").unwrap();
    assert!(save(&dir, "example", SaveMode::New, "duplicate").is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), "first");
    save(&dir, "example", SaveMode::Replace, "second").unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), "second");
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    fs::remove_file(path).unwrap();
    fs::remove_dir(dir).unwrap();
}

fn import(name: &str, mode: SaveMode) -> Result<(), String> {
    let mut text = String::new();
    std::io::Read::read_to_string(&mut std::io::stdin(), &mut text).map_err(|e| e.to_string())?;
    let c = config::validate_save(&text)?;
    save(Path::new(DIR), name, mode, &text)?;
    let ignored = if c.ignored.is_empty() {
        String::new()
    } else {
        format!("; ignoring {}", c.ignored.join(", "))
    };
    println!(
        "{name}: saved ({}{ignored})",
        if c.amnezia { "AmneziaWG" } else { "WireGuard" }
    );
    Ok(())
}

fn remove(name: &str) -> Result<(), String> {
    let _lock = locked_directory(Path::new(DIR))?;
    down(name)?;
    set_auto(name, false)?;
    let p = conf_path(name);
    fs::remove_file(&p).map_err(|e| format!("{}: {e}", p.display()))
}

fn set_auto(name: &str, on: bool) -> Result<(), String> {
    let mut auto = autoconnect();
    auto.retain(|n| n != name);
    if on {
        auto.push(name.to_string());
    }
    let text: String = auto.iter().map(|n| format!("{n}\n")).collect();
    private_write(&Path::new(DIR).join("autoconnect"), &text)
}

fn boot() -> Result<(), String> {
    let mut failed = Vec::new();
    for n in autoconnect() {
        if let Err(e) = up(&n) {
            eprintln!("zerodeck-vpn: {n}: {e}");
            failed.push(n);
        }
    }
    if failed.is_empty() {
        Ok(())
    } else {
        Err(format!("failed: {}", failed.join(", ")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interface_names_fit() {
        assert_eq!(iface("home"), "vpn-home");
        assert_eq!(iface("abcdefghijk"), "vpn-abcdefghijk");
        let a = iface("office-amsterdam-1");
        let b = iface("office-amsterdam-2");
        assert!(a.len() <= 15 && b.len() <= 15 && a != b);
        assert!(valid("home_1").is_ok());
        assert!(valid("../etc").is_err() && valid("").is_err());
    }
}
