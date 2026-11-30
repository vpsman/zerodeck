//! `zerodeck-unlock`: run by the initramfs `/init` before the root
//! filesystem exists. It leaves `/dev/mapper/data` (p4) and
//! `/dev/mapper/root` (this slot's root partition) open, then exits 0.
//!
//! Every boot asks for the passphrase (or the recovery key) and opens /data,
//! which holds the key file for the root slots. On a fresh card, where p4 is
//! not LUKS yet, it first sets everything up: choose a passphrase, show the
//! recovery key, grow p4 to the end of the card, encrypt it, then encrypt
//! both root slots, copying this slot's root through the other one.
//!
//! The root copy is resumable. /data/zerodeck/encrypt-state records the step,
//! so power loss in the middle continues on the next boot instead of
//! leaving a slot half-written.

mod crypt;
mod disk;
mod screen;
mod usb;

use crypt::Key;
use screen::{Prompt, Screen};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use usb::Usb;

const DATA: &str = "/dev/mmcblk0p4";
const SLOTS: [&str; 2] = ["/dev/mmcblk0p2", "/dev/mmcblk0p3"];
const MNT: &str = "/mnt/data";
const MIN_PASSPHRASE: usize = 8;

fn root_key() -> String {
    format!("{MNT}/zerodeck/root.key")
}
fn state_file() -> String {
    format!("{MNT}/zerodeck/encrypt-state")
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let [flag, dir] = args.as_slice()
        && flag == "--screenshot"
    {
        if let Err(e) = screen::screenshots(Path::new(dir)) {
            eprintln!("zerodeck-unlock: {e}");
            std::process::exit(1);
        }
        return;
    }
    if args.first().map(String::as_str) == Some("change-passphrase") {
        std::process::exit(change_passphrase());
    }
    let Some(root) = root_partition(&args) else {
        eprintln!(
            "usage: zerodeck-unlock [ROOT-PARTITION] (default: zerodeck.root= on the kernel command line)"
        );
        std::process::exit(2);
    };
    let mut screen = match Screen::open() {
        Ok(s) => s,
        Err(e) => {
            eprintln!("zerodeck-unlock: no screen: {e}");
            std::process::exit(1);
        }
    };
    let usb = Usb::start();
    if let Err(e) = run(&mut screen, &usb, &root) {
        eprintln!("zerodeck-unlock: {e}");
        usb.say(&format!("failed {e}"));
        screen.failed(&e);
        std::process::exit(1);
    }
    screen.handoff();
}

/// `zerodeck-unlock change-passphrase`, for the desk's settings: reads the
/// current passphrase and the new one, a line each,
/// on stdin. Exit 0: changed. 2: the current one is wrong. 3: the new one is
/// too short. 1: anything else (message on stderr).
fn change_passphrase() -> i32 {
    let mut input = String::new();
    if std::io::Read::read_to_string(&mut std::io::stdin(), &mut input).is_err() {
        eprintln!("zerodeck-unlock: cannot read stdin");
        return 1;
    }
    let mut lines = input.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l));
    let (Some(old), Some(new)) = (lines.next(), lines.next()) else {
        eprintln!("zerodeck-unlock: expected two lines: the current and the new passphrase");
        return 1;
    };
    if new.chars().count() < MIN_PASSPHRASE {
        eprintln!("zerodeck-unlock: use at least {MIN_PASSPHRASE} characters");
        return 3;
    }
    // /run is tmpfs, so the new passphrase never reaches the card.
    let tmp = format!("/run/zerodeck-passphrase.{}", std::process::id());
    if let Err(e) = write_secret(&tmp, new.as_bytes()) {
        eprintln!("zerodeck-unlock: {e}");
        return 1;
    }
    // Only the passphrase: luksChangeKey replaces the slot the old key
    // opens, and replacing the recovery key's slot would lose it.
    let code = match crypt::change_key(DATA, old.as_bytes(), &tmp) {
        Ok(()) => 0,
        Err(crypt::Error::WrongKey) => 2,
        Err(e) => {
            eprintln!("zerodeck-unlock: {e}");
            1
        }
    };
    let _ = fs::remove_file(&tmp);
    if code == 2 {
        eprintln!("zerodeck-unlock: wrong passphrase");
    }
    code
}

fn root_partition(args: &[String]) -> Option<String> {
    if let Some(r) = args.first() {
        return Some(r.clone());
    }
    let cmdline = fs::read_to_string("/proc/cmdline").ok()?;
    cmdline
        .split_whitespace()
        .find_map(|w| w.strip_prefix("zerodeck.root="))
        .map(str::to_string)
}

fn run(screen: &mut Screen, usb: &Usb, root: &str) -> Result<(), String> {
    let other = match SLOTS.iter().position(|s| *s == root) {
        Some(i) => SLOTS[1 - i],
        None => return Err(format!("{root} is not a root slot")),
    };
    for dev in [DATA, root, other] {
        if !disk::wait_for(dev, std::time::Duration::from_secs(10)) {
            return Err(format!("{dev} did not appear"));
        }
    }
    if crypt::is_luks(DATA) {
        unlock(screen, usb)?;
        disk::mount(&crypt::mapper("data"), MNT, "ext4", false)?;
    } else {
        if tryboot() {
            // A trial must not touch the committed slot. Nobody may be there
            // to press Enter, so go back to that slot on our own.
            screen.status(
                "Not encrypted",
                "Encryption starts only from a full flash. Restarting the previous system",
                None,
            );
            usb.say("failed not encrypted; encryption starts only from a full flash");
            std::thread::sleep(std::time::Duration::from_secs(10));
            std::process::exit(1);
        }
        let passphrase = choose(screen, usb);
        set_up_data(screen, usb, &passphrase)?;
    }
    let result = finish_roots(screen, root, other);
    disk::umount(MNT);
    result
}

/// Whether the firmware booted this slot as a one-shot trial (tryboot.txt).
fn tryboot() -> bool {
    fs::read("/proc/device-tree/chosen/bootloader/tryboot").is_ok_and(|b| b.iter().any(|&x| x != 0))
}

/// Ask until a passphrase or the recovery key opens /data.
fn unlock(screen: &mut Screen, usb: &Usb) -> Result<(), String> {
    let mut error = None;
    loop {
        usb.asking(true);
        let typed = match screen.ask(Prompt::Unlock, error, &|| usb.ready()) {
            Some(t) => t,
            None => usb.take().unwrap_or_default(),
        };
        usb.asking(false);
        screen.status("Unlocking", "Checking the passphrase", None);
        let mut tries = vec![typed.clone()];
        if let Some(k) = recovery_form(&typed)
            && k != typed
        {
            tries.push(k);
        }
        for t in &tries {
            match crypt::open(DATA, "data", &Key::Passphrase(t.as_bytes())) {
                Ok(()) => {
                    usb.say("ok");
                    return Ok(());
                }
                Err(crypt::Error::WrongKey) => {}
                Err(e) => return Err(e.to_string()),
            }
        }
        usb.say("wrong");
        error = Some("Wrong passphrase");
    }
}

/// First boot: a passphrase typed twice (or one line over USB).
fn choose(screen: &mut Screen, usb: &Usb) -> String {
    let mut error: Option<String> = None;
    usb.asking(true);
    loop {
        let Some(first) = screen.ask(Prompt::Choose, error.as_deref(), &|| usb.ready()) else {
            if let Some(line) = usb.take() {
                if line.chars().count() >= MIN_PASSPHRASE {
                    usb.asking(false);
                    return line;
                }
                usb.say("wrong too short");
            }
            continue;
        };
        if first.chars().count() < MIN_PASSPHRASE {
            error = Some(format!("Use at least {MIN_PASSPHRASE} characters"));
            continue;
        }
        let Some(second) = screen.ask(Prompt::Confirm, None, &|| usb.ready()) else {
            error = None;
            continue;
        };
        if first == second {
            usb.asking(false);
            return first;
        }
        error = Some("The two didn't match. Try again".into());
    }
}

const BASE32: &[u8] = b"abcdefghijkmnpqrstuvwxyz23456789";

/// 8 groups of 4 characters from a 32-letter alphabet: 160 bits.
fn new_recovery_key() -> Result<String, String> {
    let bytes = disk::random(32)?;
    let chars: Vec<char> = bytes
        .iter()
        .map(|b| BASE32[(*b & 31) as usize] as char)
        .collect();
    Ok(groups(&chars))
}

fn groups(chars: &[char]) -> String {
    chars
        .chunks(4)
        .map(|c| c.iter().collect::<String>())
        .collect::<Vec<_>>()
        .join("-")
}

/// The canonical form of something typed as a recovery key: any case,
/// spaces or dashes anywhere.
fn recovery_form(typed: &str) -> Option<String> {
    let s: Vec<char> = typed
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .map(|c| c.to_ascii_lowercase())
        .collect();
    (s.len() == 32
        && s.iter()
            .all(|c| c.is_ascii() && BASE32.contains(&(*c as u8))))
    .then(|| groups(&s))
}

fn write_secret(path: &str, data: &[u8]) -> Result<(), String> {
    fs::write(path, data).map_err(|e| format!("{path}: {e}"))?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o400)).map_err(|e| format!("{path}: {e}"))
}

fn set_up_data(screen: &mut Screen, usb: &Usb, passphrase: &str) -> Result<(), String> {
    let recovery = new_recovery_key()?;
    usb.say(&format!("recovery {recovery}"));
    if !Path::new(usb::MARKER).exists() {
        screen.recovery_key(&recovery);
    }
    screen.status("Encrypting", "Setting up the data partition", None);
    disk::grow_data_partition()?;
    let pass = Key::Passphrase(passphrase.as_bytes());
    crypt::format(DATA, &pass, 4096).map_err(|e| e.to_string())?;
    // The initramfs lives in RAM, so the key file never reaches the card.
    let tmp = "/run/recovery.key";
    write_secret(tmp, recovery.as_bytes())?;
    let added = crypt::add_key(DATA, &pass, tmp);
    let _ = fs::remove_file(tmp);
    added.map_err(|e| e.to_string())?;
    crypt::open(DATA, "data", &pass).map_err(|e| e.to_string())?;
    let status = std::process::Command::new("/sbin/mke2fs")
        .args([
            "-q",
            "-F",
            "-t",
            "ext4",
            "-b",
            "4096",
            "-L",
            "data",
            &crypt::mapper("data"),
        ])
        .status()
        .map_err(|e| format!("mke2fs: {e}"))?;
    if !status.success() {
        return Err(format!("mke2fs: {status}"));
    }
    disk::mount(&crypt::mapper("data"), MNT, "ext4", false)
}

/// Make sure this slot's root is encrypted and open as /dev/mapper/root.
/// The state file walks a plain root through the other slot:
///   (no state, root plain) -> copy root into the other slot, verified
///   `copy-back SHA LEN SECTOR` -> reformat root, copy the other slot back
///   (no state, root LUKS) -> just open it
fn finish_roots(screen: &mut Screen, root: &str, other: &str) -> Result<(), String> {
    let dir = format!("{MNT}/zerodeck");
    fs::create_dir_all(&dir).map_err(|e| format!("{dir}: {e}"))?;
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))
        .map_err(|e| format!("{dir}: {e}"))?;
    let key_path = root_key();
    if fs::metadata(&key_path).is_err() {
        write_secret(&key_path, &disk::random(64)?)?;
    }
    let key = Key::File(&key_path);
    let state_path = state_file();
    let mut state = fs::read_to_string(&state_path).unwrap_or_default();
    let stage = crypt::mapper("stage");
    let mapped_root = crypt::mapper("root");

    if state.trim().is_empty() {
        if crypt::is_luks(root) {
            return crypt::open(root, "root", &key).map_err(|e| e.to_string());
        }
        let (len, block) = disk::ext4_extent(root)?;
        let sector = block.min(4096);
        crypt::format(other, &key, sector).map_err(|e| e.to_string())?;
        crypt::open(other, "stage", &key).map_err(|e| e.to_string())?;
        if len > disk::size(&stage)? {
            return Err("the system does not fit in an encrypted slot".into());
        }
        let total = (3 * len) as f32;
        let mut bar = |done: u64| {
            screen.status(
                "Encrypting",
                "Copying the system",
                Some(done as f32 / total),
            )
        };
        let sha = disk::copy(root, &stage, len, &mut bar)?;
        if disk::hash(&stage, len, |d| bar(len + d / 2))? != sha {
            return Err("the copy of the system did not read back correctly".into());
        }
        state = format!("copy-back {sha} {len} {sector}\n");
        write_state(&state_path, &state)?;
    } else if crypt::is_luks(other) {
        crypt::open(other, "stage", &key).map_err(|e| e.to_string())?;
    } else {
        return Err(format!(
            "{state_path} says {:?} but {other} is not encrypted",
            state.trim()
        ));
    }

    let (sha, len, sector) = match state.split_whitespace().collect::<Vec<_>>().as_slice() {
        ["copy-back", sha, len, sector] => (
            sha.to_string(),
            len.parse::<u64>().map_err(|_| "bad encrypt-state")?,
            sector.parse::<u32>().map_err(|_| "bad encrypt-state")?,
        ),
        _ => return Err(format!("{state_path}: unexpected {:?}", state.trim())),
    };
    let total = (3 * len) as f32;
    let mut bar = |done: u64| {
        screen.status(
            "Encrypting",
            "Copying the system",
            Some(done as f32 / total),
        )
    };
    crypt::format(root, &key, sector).map_err(|e| e.to_string())?;
    crypt::open(root, "root", &key).map_err(|e| e.to_string())?;
    if disk::copy(&stage, &mapped_root, len, |d| bar(len * 3 / 2 + d))? != sha {
        return Err("the encrypted copy of the system is damaged; reflash the card".into());
    }
    if disk::hash(&mapped_root, len, |d| bar(len * 5 / 2 + d / 2))? != sha {
        return Err("the system did not read back correctly; reflash the card".into());
    }
    crypt::close("stage");
    fs::remove_file(&state_path).map_err(|e| format!("{state_path}: {e}"))?;
    unsafe { libc::sync() };
    Ok(())
}

fn write_state(path: &str, state: &str) -> Result<(), String> {
    let tmp = format!("{path}.tmp");
    fs::write(&tmp, state).map_err(|e| format!("{tmp}: {e}"))?;
    fs::File::open(&tmp)
        .and_then(|f| f.sync_all())
        .map_err(|e| format!("{tmp}: {e}"))?;
    fs::rename(&tmp, path).map_err(|e| format!("{path}: {e}"))?;
    unsafe { libc::sync() };
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recovery_keys_round_trip() {
        let k = new_recovery_key().unwrap();
        assert_eq!(k.len(), 39);
        assert_eq!(recovery_form(&k).as_deref(), Some(k.as_str()));
        assert_eq!(
            recovery_form(&k.to_uppercase().replace('-', " ")).as_deref(),
            Some(k.as_str())
        );
        assert_eq!(recovery_form("correct horse battery staple"), None);
    }
}
