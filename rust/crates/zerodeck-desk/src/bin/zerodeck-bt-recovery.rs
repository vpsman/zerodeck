use std::{
    fs::{self, File},
    io::{self, Read, Seek, SeekFrom},
    path::Path,
    time::{Duration, Instant},
};

fn reset() -> io::Result<()> {
    let lock = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open("/run/zerodeck-bt-reset.lock")?;
    lock.try_lock()?;
    let driver = Path::new("/sys/bus/serial/drivers/hci_uart_bcm");
    // The CM0's Bluetooth UART is independent of Wi-Fi and USB Ethernet.
    let device = "serial0-0";
    if driver.join(device).exists() {
        fs::write(driver.join("unbind"), device)?;
    }
    fs::write(driver.join("bind"), device)
}

fn stalled(record: &str) -> bool {
    let Some((header, body)) = record.split_once(';') else {
        return false;
    };
    let kernel = header
        .split(',')
        .next()
        .and_then(|s| s.parse::<u8>().ok())
        .is_some_and(|pri| pri < 8);
    let Some(message) = body
        .lines()
        .next()
        .and_then(|s| s.strip_prefix("Bluetooth: hci0: "))
    else {
        return false;
    };
    kernel
        && (message == "link tx timeout"
            || (message.starts_with("command 0x") && message.ends_with(" tx timeout")))
}

// A controller-wide timeout identifies no peer. Only attribute it when exactly
// one BlueZ device has an active call profile.
fn call_card() -> io::Result<Option<String>> {
    let graph: Vec<serde_json::Value> =
        serde_json::from_str(&zerodeck_desk::profile_settings::run("pw-dump", &[])?)?;
    let mut cards = graph
        .iter()
        .filter(|obj| {
            obj["type"] == "PipeWire:Interface:Device"
                && obj["info"]["props"]["device.api"] == "bluez5"
                && obj["info"]["params"]["Profile"][0]["name"]
                    .as_str()
                    .is_some_and(|p| p.starts_with("headset-head-unit"))
        })
        .filter_map(|obj| obj["info"]["props"]["device.name"].as_str());
    let first = cards.next();
    Ok(first.filter(|_| cards.next().is_none()).map(str::to_owned))
}

fn watch() -> io::Result<()> {
    let mut log = File::open("/dev/kmsg")?;
    log.seek(SeekFrom::End(0))?;
    let mut buffer = [0; 16384];
    let mut last = None::<Instant>;
    let mut previous_card = None;
    let mut attempts = 0;
    let mut last_stall = None::<Instant>;
    loop {
        let n = match log.read(&mut buffer) {
            Err(e) if e.raw_os_error() == Some(libc::EPIPE) => continue, // ring wrapped
            other => other?,
        };
        if !stalled(&String::from_utf8_lossy(&buffer[..n])) {
            continue;
        }
        if last_stall.is_none_or(|t| t.elapsed() >= Duration::from_secs(600)) {
            attempts = 0;
            previous_card = None;
        }
        last_stall = Some(Instant::now());
        if attempts >= 2 || last.is_some_and(|t| t.elapsed() < Duration::from_secs(60)) {
            continue;
        }
        let card = call_card().unwrap_or_default();
        if let Some(name) = card
            .as_ref()
            .filter(|name| Some(*name) == previous_card.as_ref())
            && let Err(e) = zerodeck_desk::profile_settings::set_profile_mode(name, "recovered")
        {
            eprintln!("Could not restore Music after call stalled: {e}");
        }
        previous_card = card;
        last = Some(Instant::now());
        attempts += 1;
        if let Err(e) = reset() {
            eprintln!("Bluetooth UART recovery failed: {e}");
        }
    }
}

fn main() -> io::Result<()> {
    match std::env::args().nth(1).as_deref() {
        Some("reset") => reset(),
        Some("watch") => watch(),
        _ => Err(io::Error::other("expected reset or watch")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_controller_stalls() {
        assert!(stalled(
            "3,1,0,-;Bluetooth: hci0: command 0x0408 tx timeout\n"
        ));
        assert!(stalled("3,1,0,-;Bluetooth: hci0: link tx timeout\n"));
        assert!(!stalled("11,1,0,-;Bluetooth: hci0: link tx timeout\n"));
        assert!(!stalled("3,1,0,-;Bluetooth: hci1: link tx timeout\n"));
    }
}
