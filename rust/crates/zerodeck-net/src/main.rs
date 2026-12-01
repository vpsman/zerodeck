//! `zerodeck-net`: wired networking. Every Ethernet interface (the board's
//! SR9900A behind the USB hub, USB adapters) is brought up as it appears and
//! configured while its cable is connected: DHCP by default, or static
//! settings from /data/zerodeck/network. S41wifi publishes the associated SSID for per-network Wi-Fi profiles.
//! The USB gadget link (S05usb-gadget) is left alone.
//!
//! The onboard SR9900A sleeps only while its cable is out: it wakes itself
//! when a cable is plugged in, but waking for every packet with a link up
//! can fail and drop the link until it is re-enumerated.
//!
//! Settings, first match wins: `/data/zerodeck/network/IFNAME`, then
//! `/data/zerodeck/network/ethernet`. Keys:
//!
//! ```text
//! mode=dhcp            # or static, or off
//! address=192.0.2.10/24
//! gateway=192.0.2.1
//! dns=192.0.2.1 192.0.2.2
//! ```

use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

const IP_ACTION: &str = "/usr/libexec/zerodeck/ip-action";
const SKIP: &[&str] = &["lo", "usb0"];
/// USB ID of the board's SR9900A, whose wake on link change is tested.
const ONBOARD: (&str, &str) = ("0fe6", "9900");

#[derive(Debug, Clone, PartialEq, Eq)]
enum Mode {
    Dhcp,
    Static {
        address: String,
        gateway: Option<String>,
        dns: Vec<String>,
    },
    Off,
}

fn parse(text: &str) -> Mode {
    let mut kv = HashMap::new();
    for line in text.lines() {
        let line = line.split('#').next().unwrap_or("").trim();
        if let Some((k, v)) = line.split_once('=') {
            kv.insert(k.trim().to_string(), v.trim().to_string());
        }
    }
    match kv.get("mode").map(String::as_str) {
        Some("off") => Mode::Off,
        Some("static") => match kv.get("address") {
            Some(a) if !a.is_empty() => Mode::Static {
                address: a.clone(),
                gateway: kv.get("gateway").filter(|g| !g.is_empty()).cloned(),
                dns: kv
                    .get("dns")
                    .map(|d| d.split_whitespace().map(str::to_string).collect())
                    .unwrap_or_default(),
            },
            _ => {
                eprintln!("zerodeck-net: static mode without an address; using DHCP");
                Mode::Dhcp
            }
        },
        _ => Mode::Dhcp,
    }
}

fn mode_for(ifname: &str, ssid: Option<&str>) -> Mode {
    let path = ssid.map_or_else(
        || zerodeck_net::ethernet_profile(ifname),
        zerodeck_net::wifi_profile,
    );
    fs::read_to_string(path).map_or(Mode::Dhcp, |text| parse(&text))
}

fn read(path: impl AsRef<Path>) -> Option<String> {
    fs::read_to_string(path).ok().map(|s| s.trim().to_string())
}

/// Wired Ethernet: ARP type 1, not wireless, not a bridge or virtual device.
fn wired(ifname: &str) -> bool {
    let dir = Path::new("/sys/class/net").join(ifname);
    !SKIP.contains(&ifname)
        && read(dir.join("type")).as_deref() == Some("1")
        && !dir.join("wireless").exists()
        && !dir.join("phy80211").exists()
        && !dir.join("bridge").exists()
        && dir.join("device").exists()
}

fn carrier(ifname: &str) -> bool {
    read(format!("/sys/class/net/{ifname}/carrier")).as_deref() == Some("1")
}

/// Let the onboard adapter runtime-suspend only while it has no link.
fn power_policy(ifname: &str, linked: bool) {
    // The interface's device is the USB interface; its parent is the device.
    let usb = Path::new("/sys/class/net").join(ifname).join("device/..");
    if (read(usb.join("idVendor")), read(usb.join("idProduct")))
        != (Some(ONBOARD.0.into()), Some(ONBOARD.1.into()))
    {
        return;
    }
    let want = if linked { "on" } else { "auto" };
    let control = usb.join("power/control");
    if read(&control).as_deref() != Some(want) {
        let _ = fs::write(control, want);
    }
}

fn run(args: &[&str]) {
    let _ = Command::new(args[0])
        .args(&args[1..])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

fn hostname() -> String {
    read("/proc/sys/kernel/hostname").unwrap_or_else(|| "zerodeck".into())
}

struct Link {
    ssid: Option<String>,
    mode: Mode,
    dhcp: Option<Child>,
}

fn configure(ifname: &str, mode: &Mode) -> Option<Child> {
    eprintln!("zerodeck-net: {ifname} connected ({mode:?})");
    match mode {
        Mode::Off => None,
        Mode::Dhcp => Command::new("udhcpc")
            .args([
                "-f",
                "-i",
                ifname,
                "-x",
                &format!("hostname:{}", hostname()),
                "-s",
                IP_ACTION,
            ])
            .stdout(Stdio::null())
            .spawn()
            .map_err(|e| eprintln!("zerodeck-net: udhcpc: {e}"))
            .ok(),
        Mode::Static {
            address,
            gateway,
            dns,
        } => {
            run(&["ip", "addr", "flush", "dev", ifname]);
            run(&["ip", "addr", "add", address, "dev", ifname]);
            if let Some(gw) = gateway {
                let mut args = vec![
                    "ip", "route", "replace", "default", "via", gw, "dev", ifname,
                ];
                if ifname == "wlan0" {
                    args.extend(["metric", "600"]);
                }
                run(&args);
            }
            let mut args = vec![IP_ACTION, "static-dns", ifname];
            args.extend(dns.iter().map(String::as_str));
            run(&args);
            None
        }
    }
}

fn deconfigure(ifname: &str, link: &mut Link) {
    eprintln!("zerodeck-net: {ifname} disconnected");
    if let Some(mut c) = link.dhcp.take() {
        // SIGTERM makes udhcpc run the script's deconfig (drops the lease's
        // address and routes).
        unsafe { libc::kill(c.id() as i32, libc::SIGTERM) };
        let _ = c.wait();
    }
    run(&["ip", "addr", "flush", "dev", ifname]);
    run(&[IP_ACTION, "static-dns", ifname]);
    let _ = fs::remove_file(format!("/run/zerodeck/lease-{ifname}"));
}

/// A netlink socket that wakes us on any link change.
fn link_events() -> std::io::Result<i32> {
    unsafe {
        let fd = libc::socket(
            libc::AF_NETLINK,
            libc::SOCK_RAW | libc::SOCK_CLOEXEC | libc::SOCK_NONBLOCK,
            libc::NETLINK_ROUTE,
        );
        if fd < 0 {
            return Err(std::io::Error::last_os_error());
        }
        let mut addr: libc::sockaddr_nl = std::mem::zeroed();
        addr.nl_family = libc::AF_NETLINK as u16;
        addr.nl_groups = libc::RTMGRP_LINK as u32;
        if libc::bind(
            fd,
            &addr as *const _ as *const libc::sockaddr,
            std::mem::size_of::<libc::sockaddr_nl>() as u32,
        ) < 0
        {
            return Err(std::io::Error::last_os_error());
        }
        Ok(fd)
    }
}

fn wait(fd: i32, timeout: Duration) {
    let mut p = libc::pollfd {
        fd,
        events: libc::POLLIN,
        revents: 0,
    };
    unsafe {
        libc::poll(&mut p, 1, timeout.as_millis() as i32);
        // Drain; the content doesn't matter, we rescan sysfs.
        let mut buf = [0u8; 8192];
        while libc::recv(fd, buf.as_mut_ptr().cast(), buf.len(), 0) > 0 {}
    }
}

fn main() {
    let events = match link_events() {
        Ok(fd) => fd,
        Err(e) => {
            eprintln!("zerodeck-net: netlink: {e}");
            std::process::exit(1);
        }
    };
    let mut links: HashMap<String, Link> = HashMap::new();
    loop {
        let mut present: Vec<String> = fs::read_dir("/sys/class/net")
            .map(|d| {
                d.filter_map(|e| e.ok()?.file_name().into_string().ok())
                    .filter(|n| wired(n))
                    .collect()
            })
            .unwrap_or_default();
        let ssid = fs::read_to_string(zerodeck_net::ASSOCIATION)
            .ok()
            .map(|s| s.trim_end_matches('\n').to_string())
            .filter(|s| !s.is_empty());
        if ssid.is_some() && !Path::new(zerodeck_net::RADIO_OFF).exists() {
            present.push("wlan0".into());
        }
        let association = |name: &str| {
            if name == "wlan0" {
                ssid.as_deref()
            } else {
                None
            }
        };
        // Gone, or cable out, or settings changed.
        for name in links.keys().cloned().collect::<Vec<_>>() {
            let stale = !present.contains(&name)
                || !carrier(&name)
                || links[&name].ssid.as_deref() != association(&name)
                || links[&name].mode != mode_for(&name, association(&name));
            let dead_dhcp = links
                .get_mut(&name)
                .and_then(|l| l.dhcp.as_mut())
                .is_some_and(|c| matches!(c.try_wait(), Ok(Some(_))));
            if stale || dead_dhcp {
                let mut link = links.remove(&name).unwrap();
                deconfigure(&name, &mut link);
            }
        }
        for name in &present {
            // Bring it up so the kernel reports carrier.
            if name != "wlan0"
                && read(format!("/sys/class/net/{name}/operstate")).as_deref() == Some("down")
                && !links.contains_key(name)
            {
                run(&["ip", "link", "set", name, "up"]);
            }
            power_policy(name, carrier(name));
            if carrier(name) && !links.contains_key(name) {
                let ssid = association(name).map(str::to_owned);
                let mode = mode_for(name, ssid.as_deref());
                let dhcp = configure(name, &mode);
                links.insert(name.clone(), Link { mode, dhcp, ssid });
            }
        }
        // Netlink wakes us on changes; the timeout also picks up settings edits.
        wait(events, Duration::from_secs(5));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_settings() {
        assert_eq!(parse(""), Mode::Dhcp);
        assert_eq!(parse("mode=off\n"), Mode::Off);
        assert_eq!(
            parse(
                "mode=static # fixed\naddress=192.0.2.10/24\ngateway=192.0.2.1\ndns=192.0.2.1 192.0.2.2\n"
            ),
            Mode::Static {
                address: "192.0.2.10/24".into(),
                gateway: Some("192.0.2.1".into()),
                dns: vec!["192.0.2.1".into(), "192.0.2.2".into()]
            }
        );
        assert_eq!(parse("mode=static\n"), Mode::Dhcp);
    }
}
