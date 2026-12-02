//! Rewrite the whole card from the running system, so a full flash needs
//! neither rpiboot nor the Boot button.
//!
//! The image arrives on stdin and is staged in a sparse file on tmpfs (an
//! image is mostly zeros, so it costs RAM only for its data). Nothing touches
//! the card until every range has arrived and matched its sha256. Then this
//! process locks itself into RAM, pauses init's respawning, stops every other
//! process, remounts the card's filesystems read-only, writes and re-reads
//! each range, and reboots. It keeps the hardware watchdog fed, so a hang
//! still ends in a reset.
//!
//! Stream: text lines `zerodeck-reflash 1`, `range OFFSET LEN SHA256`...,
//! `data`, then for each range in order, one tag per 64 KiB block: `Z` for a
//! block of zeros, or `D` and the block's bytes (the last block of a range
//! may be short).

use crate::{Result, err, hex};
use sha2::{Digest, Sha256};
use std::ffi::CString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{FileExt, OpenOptionsExt};
use std::time::Duration;

const CARD: &str = "/dev/mmcblk0";
const STAGING: &str = "/tmp/zerodeck-reflash.img";
const BLOCK: u64 = 64 << 10;
const CHUNK: usize = 1 << 20;
const TMPFS_MAGIC: i64 = 0x0102_1994;

struct Range {
    offset: u64,
    len: u64,
    sha: String,
}

fn card_size() -> Result<u64> {
    let s = fs::read_to_string("/sys/block/mmcblk0/size").map_err(err("mmcblk0 size"))?;
    let sectors: u64 = s.trim().parse().map_err(err("mmcblk0 size"))?;
    Ok(sectors * 512)
}

fn on_tmpfs(dir: &str) -> bool {
    let path = CString::new(dir).unwrap();
    let mut st: libc::statfs = unsafe { std::mem::zeroed() };
    unsafe { libc::statfs(path.as_ptr(), &mut st) == 0 && st.f_type as i64 == TMPFS_MAGIC }
}

fn read_header(input: &mut impl BufRead) -> Result<Vec<Range>> {
    let mut line = String::new();
    let mut next = |line: &mut String| -> Result<()> {
        line.clear();
        input.read_line(line).map_err(err("stream"))?;
        Ok(())
    };
    next(&mut line)?;
    if line.trim() != "zerodeck-reflash 1" {
        return Err(format!("not a reflash stream: {:?}", line.trim()));
    }
    let mut ranges = Vec::new();
    loop {
        next(&mut line)?;
        let f: Vec<&str> = line.split_whitespace().collect();
        match f.as_slice() {
            ["data"] => break,
            ["range", off, len, sha] => ranges.push(Range {
                offset: off.parse().map_err(err("range offset"))?,
                len: len.parse().map_err(err("range length"))?,
                sha: sha.to_lowercase(),
            }),
            _ => return Err(format!("bad header line {:?}", line.trim())),
        }
    }
    if ranges.is_empty() {
        return Err("no ranges".into());
    }
    let mut sorted: Vec<_> = ranges.iter().map(|r| (r.offset, r.len)).collect();
    sorted.sort();
    if sorted[0].0 != 0 || sorted.windows(2).any(|w| w[0].0 + w[0].1 > w[1].0) {
        return Err("ranges must start at 0 (the partition table) and not overlap".into());
    }
    Ok(ranges)
}

/// Receive every range into the staging file, checking each sha256.
fn stage(input: &mut impl BufRead, ranges: &[Range]) -> Result<File> {
    let _ = fs::remove_file(STAGING);
    let f = OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(STAGING)
        .map_err(err(STAGING))?;
    let end = ranges.iter().map(|r| r.offset + r.len).max().unwrap_or(0);
    f.set_len(end).map_err(err(STAGING))?;
    let zeros = vec![0u8; BLOCK as usize];
    let mut buf = vec![0u8; BLOCK as usize];
    let mut data = 0u64;
    for r in ranges {
        let mut hasher = Sha256::new();
        let mut pos = 0;
        while pos < r.len {
            let n = (r.len - pos).min(BLOCK) as usize;
            let mut tag = [0u8];
            input.read_exact(&mut tag).map_err(err("stream"))?;
            match tag[0] {
                b'Z' => hasher.update(&zeros[..n]),
                b'D' => {
                    input.read_exact(&mut buf[..n]).map_err(err("stream"))?;
                    hasher.update(&buf[..n]);
                    f.write_all_at(&buf[..n], r.offset + pos)
                        .map_err(err(STAGING))?;
                    data += n as u64;
                }
                t => return Err(format!("bad block tag {t:#x}")),
            }
            pos += n as u64;
        }
        let got = hex(&hasher.finalize());
        if got != r.sha {
            return Err(format!(
                "range at {} arrived as {got}, expected {}",
                r.offset, r.sha
            ));
        }
    }
    eprintln!("staged {} MiB of data in RAM", data >> 20);
    Ok(f)
}

/// Progress lines for the serial console and dmesg once ssh is gone.
struct Log(Option<File>);

impl Log {
    fn say(&mut self, msg: &str) {
        if let Some(k) = &mut self.0 {
            let _ = k.write_all(format!("zerodeck-update: {msg}\n").as_bytes());
        }
    }
}

struct Watchdog(Option<File>);

impl Watchdog {
    fn open() -> Watchdog {
        for _ in 0..20 {
            if let Ok(f) = OpenOptions::new().write(true).open("/dev/watchdog") {
                return Watchdog(Some(f));
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        Watchdog(None)
    }
    fn feed(&mut self) {
        if let Some(f) = &mut self.0 {
            let _ = f.write_all(b"\0");
        }
    }
}

fn sleep_fed(wd: &mut Watchdog, secs: u64) {
    for _ in 0..secs * 2 {
        wd.feed();
        std::thread::sleep(Duration::from_millis(500));
    }
}

fn redirect_stdio() {
    if let Ok(null) = OpenOptions::new().read(true).write(true).open("/dev/null") {
        for fd in 0..3 {
            unsafe { libc::dup2(null.as_raw_fd(), fd) };
        }
    }
}

fn umount(path: &str) {
    let p = CString::new(path).unwrap();
    unsafe {
        if libc::umount(p.as_ptr()) != 0 {
            libc::mount(
                std::ptr::null(),
                p.as_ptr(),
                std::ptr::null(),
                libc::MS_REMOUNT | libc::MS_RDONLY,
                std::ptr::null(),
            );
        }
    }
}

fn write_range(card: &File, staging: &File, r: &Range, wd: &mut Watchdog) -> io::Result<()> {
    let mut buf = vec![0u8; CHUNK];
    let mut pos = 0;
    while pos < r.len {
        let n = (r.len - pos).min(CHUNK as u64) as usize;
        staging.read_exact_at(&mut buf[..n], r.offset + pos)?;
        card.write_all_at(&buf[..n], r.offset + pos)?;
        pos += n as u64;
        if pos % (16 << 20) == 0 {
            card.sync_data()?;
        }
        wd.feed();
    }
    card.sync_data()
}

fn read_back(r: &Range, wd: &mut Watchdog) -> io::Result<String> {
    let f = File::open(CARD)?;
    const BLKFLSBUF: libc::c_ulong = 0x1261;
    unsafe {
        libc::ioctl(f.as_raw_fd(), BLKFLSBUF as _, 0);
        libc::posix_fadvise(f.as_raw_fd(), 0, 0, libc::POSIX_FADV_DONTNEED);
    }
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; CHUNK];
    let mut pos = 0;
    while pos < r.len {
        let n = (r.len - pos).min(CHUNK as u64) as usize;
        f.read_exact_at(&mut buf[..n], r.offset + pos)?;
        hasher.update(&buf[..n]);
        pos += n as u64;
        wd.feed();
    }
    Ok(hex(&hasher.finalize()))
}

/// From here on nothing else runs and the card's filesystems are going
/// away, so this never returns: it ends in a reboot whatever happens.
fn takeover(staging: File, ranges: &[Range]) -> ! {
    unsafe {
        libc::signal(libc::SIGHUP, libc::SIG_IGN);
        libc::signal(libc::SIGPIPE, libc::SIG_IGN);
        libc::setsid();
    }
    // Detached from the caller, this ends in a reboot whatever happens; only
    // now may other commands be told one is coming.
    let _ = File::create(crate::REBOOTING);
    redirect_stdio();
    let mut log = Log(OpenOptions::new().write(true).open("/dev/kmsg").ok());
    let card = OpenOptions::new()
        .write(true)
        .custom_flags(libc::O_CLOEXEC)
        .open(CARD);
    if unsafe { libc::mlockall(libc::MCL_CURRENT | libc::MCL_FUTURE) } != 0 {
        log.say("mlockall failed; continuing");
    }

    log.say("reflash: stopping everything");
    unsafe {
        libc::kill(1, libc::SIGTSTP); // BusyBox init: stop respawning
        libc::kill(-1, libc::SIGTERM); // the watchdog daemon disarms on TERM
    }
    std::thread::sleep(Duration::from_secs(3));
    unsafe { libc::kill(-1, libc::SIGKILL) };
    std::thread::sleep(Duration::from_millis(500));
    let mut wd = Watchdog::open();
    if wd.0.is_none() {
        log.say("could not open /dev/watchdog");
    }

    unsafe { libc::sync() };
    for m in ["/boot", "/data"] {
        umount(m);
    }
    umount("/");
    sleep_fed(&mut wd, 1);

    let ok = match card {
        Err(e) => {
            log.say(&format!("{CARD}: {e}; card untouched"));
            false
        }
        Ok(card) => ranges.iter().all(|r| {
            for attempt in 1..=2 {
                log.say(&format!(
                    "writing {} bytes at {} (attempt {attempt})",
                    r.len, r.offset
                ));
                let res =
                    write_range(&card, &staging, r, &mut wd).and_then(|()| read_back(r, &mut wd));
                match res {
                    Ok(got) if got == r.sha => return true,
                    Ok(got) => log.say(&format!("read back {got}, expected {}", r.sha)),
                    Err(e) => log.say(&format!("write failed: {e}")),
                }
            }
            false
        }),
    };
    log.say(if ok {
        "reflash: card written and verified; rebooting"
    } else {
        "reflash: FAILED; the card may not boot (USB-boot it with rpiboot); rebooting"
    });
    unsafe {
        libc::sync();
        libc::reboot(libc::RB_AUTOBOOT);
    }
    loop {
        sleep_fed(&mut wd, 60);
    }
}

pub fn reflash() -> Result<()> {
    if !on_tmpfs("/tmp") {
        return Err("/tmp is not tmpfs; cannot stage the image in RAM".into());
    }
    let stdin = io::stdin();
    let mut input = io::BufReader::with_capacity(1 << 20, stdin.lock());
    let ranges = read_header(&mut input)?;
    let end = ranges.iter().map(|r| r.offset + r.len).max().unwrap_or(0);
    let size = card_size()?;
    if end > size {
        return Err(format!("image needs {end} bytes, card has {size}"));
    }
    let staging = match stage(&mut input, &ranges) {
        Ok(f) => f,
        Err(e) => {
            let _ = fs::remove_file(STAGING);
            return Err(e);
        }
    };
    // The file stays open; unlinking it keeps tmpfs from showing it.
    let _ = fs::remove_file(STAGING);
    // Only now, with the image in RAM, take the update lock (and keep it:
    // takeover never returns), so no other zerodeck-update changes the boot
    // partition while the card is rewritten.
    let _lock = match crate::lock(None) {
        Ok(l) => l,
        Err(e) => {
            drop(staging);
            return Err(e);
        }
    };
    let _ = writeln!(
        io::stdout(),
        "verified; writing the card and rebooting (the connection will drop)"
    );
    let _ = io::stdout().flush();
    takeover(staging, &ranges)
}
