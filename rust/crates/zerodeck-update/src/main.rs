//! A/B slot updates for zerodeck, with the Raspberry Pi firmware's one-shot
//! tryboot as the fallback.
//!
//! Layout: the FAT boot partition holds the firmware and one directory per
//! slot (`a/`, `b/`) with that slot's kernel, DTB, overlays, `cmdline.txt`,
//! `config.txt` and `manifest`. Root filesystems are on p2 (a) and p3 (b).
//! `/boot/config.txt` selects the committed slot with `os_prefix=`; an
//! install writes the candidate into `/boot/tryboot.txt`, which the firmware
//! reads instead of `config.txt` only on a reboot with the tryboot flag set.
//! Any later reset (reboot, watchdog, panic, power loss) returns to the
//! committed slot unless the candidate was committed.
//!
//! The root slots are encrypted (see `Encrypted`); the boot partition is not.

mod reflash;
mod tar;

use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::time::Duration;

const BOOT_DEV: &str = "/dev/mmcblk0p1";
const BOOT: &str = "/boot";
const CHOSEN: &str = "/proc/device-tree/chosen";
const RELEASE: &str = "/etc/zerodeck-release";
const GUARD_SECS: u64 = 300;
/// Held (flock) by every command for its whole run, so two never change or
/// unmount the boot partition under each other.
const LOCK: &str = "/run/zerodeck-update.lock";
const BOOT_LOG: &str = "/data/log/boot.log";
/// Made (under the lock) when a command asks for a reboot; /run is empty
/// again after it. Shutdown kills the lock holder before the reset, so this
/// is what keeps later commands from changing slots in between.
const REBOOTING: &str = "/run/zerodeck-update.rebooting";
/// In a slot's directory: the slot has been committed, so it once came up
/// healthy and `switch` may select it. Only commit writes it; install
/// removes it first.
const GOOD: &str = "committed";

type Result<T> = std::result::Result<T, String>;

fn err<E: std::fmt::Display>(what: impl std::fmt::Display) -> impl FnOnce(E) -> String {
    move |e| format!("{what}: {e}")
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Slot {
    A,
    B,
}

impl Slot {
    fn name(self) -> &'static str {
        match self {
            Slot::A => "a",
            Slot::B => "b",
        }
    }
    fn other(self) -> Slot {
        match self {
            Slot::A => Slot::B,
            Slot::B => Slot::A,
        }
    }
    fn root_dev(self) -> &'static str {
        match self {
            Slot::A => "/dev/mmcblk0p2",
            Slot::B => "/dev/mmcblk0p3",
        }
    }
    fn parse(s: &str) -> Option<Slot> {
        match s.trim().trim_end_matches('/') {
            "a" => Some(Slot::A),
            "b" => Some(Slot::B),
            _ => None,
        }
    }
}

fn dt_string(path: &str) -> Result<String> {
    let raw = fs::read(path).map_err(err(path))?;
    Ok(String::from_utf8_lossy(&raw)
        .trim_end_matches('\0')
        .to_string())
}

/// The slot the firmware booted, from the `os_prefix` it passes in the DT.
fn running_slot() -> Result<Slot> {
    let prefix = dt_string(&format!("{CHOSEN}/os_prefix"))?;
    Slot::parse(&prefix)
        .ok_or_else(|| format!("booted with os_prefix {prefix:?}: this image has no A/B layout"))
}

/// Whether this boot used tryboot.txt.
fn tryboot_flag() -> bool {
    fs::read(format!("{CHOSEN}/bootloader/tryboot"))
        .map(|b| b.iter().any(|&x| x != 0))
        .unwrap_or(false)
}

fn release_version() -> String {
    fs::read_to_string(RELEASE)
        .ok()
        .and_then(|s| {
            s.lines().find_map(|l| {
                l.strip_prefix("VERSION=")
                    .map(|v| v.trim_matches('"').to_string())
            })
        })
        .unwrap_or_else(|| "unknown".into())
}

fn is_mounted(target: &str) -> bool {
    mounts()
        .iter()
        .any(|(dev, dir, _)| dev == target || dir == target)
}

/// (device, mount point, options) for each line of /proc/mounts.
fn mounts() -> Vec<(String, String, String)> {
    fs::read_to_string("/proc/mounts")
        .unwrap_or_default()
        .lines()
        .filter_map(|l| {
            let mut f = l.split_whitespace();
            Some((f.next()?.into(), f.next()?.into(), f.nth(1)?.into()))
        })
        .collect()
}

/// Take the command lock: wait for it, or give up after `wait` (for the
/// short commands, so a caller's timeout never kills one mid-change).
fn lock(wait: Option<Duration>) -> Result<File> {
    let f = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(LOCK)
        .map_err(err(LOCK))?;
    let deadline = wait.map(|w| std::time::Instant::now() + w);
    let op = if wait.is_some() {
        libc::LOCK_EX | libc::LOCK_NB
    } else {
        libc::LOCK_EX
    };
    while unsafe { libc::flock(f.as_raw_fd(), op) } != 0 {
        let e = io::Error::last_os_error();
        match deadline {
            Some(d) if e.kind() == io::ErrorKind::WouldBlock => {
                if std::time::Instant::now() >= d {
                    return Err("busy: another zerodeck-update is running".into());
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            _ if e.kind() == io::ErrorKind::Interrupted => {}
            _ => return Err(format!("{LOCK}: {e}")),
        }
    }
    if Path::new(REBOOTING).exists() {
        return Err("a reboot is in progress".into());
    }
    Ok(f)
}

/// Ask init to reboot, then keep the command lock until the reset (see
/// `park_until_reset`): shutdown takes a while, and no other command may
/// change the slots in between.
/// `ack` is printed once init has accepted the reboot (the desk waits for
/// it); a caller that has gone away can't stop the reboot.
fn reboot(ack: Option<&str>) -> Result<()> {
    // Shutdown's SIGTERM waits until the acknowledgement is out, so a caller
    // always hears that the reboot was accepted.
    sigterm(libc::SIG_BLOCK);
    let failed = reboot_sigterm_held(ack);
    sigterm(libc::SIG_UNBLOCK);
    failed
}

/// Ask BusyBox init (PID 1) to reboot: SIGTERM is its reboot request.
/// Signalled directly rather than through busybox `reboot`, which runs a
/// global sync() first: a stalled sync would hold the request back (with
/// try's tryboot flag already set). Init syncs during its own shutdown.
fn ask_init_to_reboot() -> Result<()> {
    if unsafe { libc::kill(1, libc::SIGTERM) } != 0 {
        return Err(format!(
            "asking init to reboot: {}",
            io::Error::last_os_error()
        ));
    }
    Ok(())
}

/// `reboot` for a caller that already holds off SIGTERM: on success it lets
/// SIGTERM through once the acknowledgement is out and never returns; on
/// failure it returns with SIGTERM still held, so the caller can clean up.
fn reboot_sigterm_held(ack: Option<&str>) -> Result<()> {
    // Best effort: a full /run must never stop a reboot.
    let marked = File::create(REBOOTING).is_ok();
    if let Err(e) = ask_init_to_reboot() {
        if marked {
            let _ = fs::remove_file(REBOOTING);
        }
        return Err(e);
    }
    if let Some(ack) = ack {
        out(ack);
    }
    sigterm(libc::SIG_UNBLOCK);
    park_until_reset()
}

/// After asking init to reboot: wait for shutdown to end us (its SIGTERM,
/// well within 2 minutes; rcK is capped at 20 s). BusyBox init only acts on
/// the request once its startup scripts have finished, so if a broken slot
/// hangs in them, reboot through the kernel directly instead. The boot
/// partition has nothing pending, and the root and /data are journalled.
fn park_until_reset() -> ! {
    let until = std::time::Instant::now() + Duration::from_secs(120);
    while std::time::Instant::now() < until {
        std::thread::sleep(Duration::from_secs(1));
    }
    // The log line and the sync are each bounded separately: a slow log
    // write can't cut the sync short.
    note("init did not act on the reboot request in 120 s; rebooting directly");
    let (tx, rx) = std::sync::mpsc::channel();
    if spawn_quiet(move || {
        unsafe { libc::sync() };
        let _ = tx.send(());
    }) {
        let _ = rx.recv_timeout(Duration::from_secs(10));
    }
    unsafe { libc::reboot(libc::RB_AUTOBOOT) };
    loop {
        std::thread::sleep(Duration::from_secs(3600));
    }
}

/// Block or unblock SIGTERM in the calling (main) thread. Every other
/// thread is started by `spawn_quiet` with SIGTERM blocked for good, so
/// this decides alone when the process can be ended by it: Linux hands a
/// process-wide signal to any thread that doesn't block it.
fn sigterm(how: libc::c_int) {
    unsafe {
        let mut set: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut set);
        libc::sigaddset(&mut set, libc::SIGTERM);
        libc::pthread_sigmask(how, &set, std::ptr::null_mut());
    }
}

/// Start a helper thread with SIGTERM blocked (it inherits the mask at
/// creation; the caller's own mask is restored right after). Returns
/// whether it started; never panics.
fn spawn_quiet(work: impl FnOnce() + Send + 'static) -> bool {
    unsafe {
        let mut set: libc::sigset_t = std::mem::zeroed();
        let mut old: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut set);
        libc::sigaddset(&mut set, libc::SIGTERM);
        libc::pthread_sigmask(libc::SIG_BLOCK, &set, &mut old);
        let started = std::thread::Builder::new().spawn(work).is_ok();
        libc::pthread_sigmask(libc::SIG_SETMASK, &old, std::ptr::null_mut());
        started
    }
}

/// Print a line for the caller, ignoring a caller that has gone away
/// (println! would panic on a closed pipe, part way through a change).
fn out(msg: &str) {
    let _ = writeln!(io::stdout(), "{msg}");
}

/// Append a line to the boot record (/data/log/boot.log, see
/// S02zerodeck-update), so a slot change can be traced. Best effort; never
/// fails or panics, and waits at most 2 s: the write happens on its own
/// thread, so a stalled /data never holds up a command (or the command
/// lock, which the guard needs to roll a trial back). A write that times
/// out may finish late, or be lost when the command exits.
fn note(msg: &str) {
    if let Some(rx) = note_async(msg) {
        let _ = rx.recv_timeout(Duration::from_secs(2));
    }
}

/// `note` without the wait: starts the write and returns a receiver that
/// hears when it is done (None if no thread could be started).
fn note_async(msg: &str) -> Option<std::sync::mpsc::Receiver<()>> {
    // Only the clock is read here; converting it (glibc may look for
    // /etc/localtime on the card) happens on the worker, like the write.
    let now = unsafe { libc::time(std::ptr::null_mut()) };
    let msg = msg.to_string();
    let (tx, rx) = std::sync::mpsc::channel();
    let started = spawn_quiet(move || {
        let mut t: libc::tm = unsafe { std::mem::zeroed() };
        unsafe { libc::gmtime_r(&now, &mut t) };
        let line = format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z zerodeck-update {msg}\n",
            t.tm_year + 1900,
            t.tm_mon + 1,
            t.tm_mday,
            t.tm_hour,
            t.tm_min,
            t.tm_sec
        );
        // The guard can run before S01data has made /data/log (a fresh
        // card); "already exists" is the usual, ignored, outcome.
        if let Some(dir) = Path::new(BOOT_LOG).parent() {
            let _ = std::os::unix::fs::DirBuilderExt::mode(&mut fs::DirBuilder::new(), 0o750)
                .create(dir);
        }
        if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(BOOT_LOG) {
            // Synced, so a power cut right after a slot change still leaves
            // the line that explains the next boot.
            let _ = f.write_all(line.as_bytes()).and_then(|()| f.sync_data());
        }
        let _ = tx.send(());
    });
    started.then_some(rx)
}

fn run(cmd: &str, args: &[&str]) -> Result<()> {
    let status = Command::new(cmd).args(args).status().map_err(err(cmd))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("{cmd} {}: {status}", args.join(" ")))
    }
}

/// fsync a file or directory on the boot partition. On FAT this writes its
/// data and directory entry and then flushes the card's write cache, and
/// unlike sync() or umount it reports a failed write.
fn fsync_path(path: &Path) -> Result<()> {
    File::open(path)
        .and_then(|f| f.sync_all())
        .map_err(err(format!("syncing {}", path.display())))
}

/// The boot partition, mounted for the duration of a command (which holds
/// the command lock). A command that changed it ends with `finish`, which
/// reports whether every change reached the card; dropping it (on an error
/// path) only tries.
struct BootMount {
    /// We mounted it, so unmount it.
    ours: bool,
    /// It was mounted read-only and we made it read-write, so undo that.
    remounted: bool,
    /// The block device (read-write mounts only), opened before any change so that its fsync sees
    /// every writeback error since, and flushes the card's write cache.
    card: Option<File>,
    open: bool,
}

impl BootMount {
    fn open(rw: bool) -> Result<BootMount> {
        let mut at_boot = None;
        for (dev, dir, opts) in mounts() {
            if dir == BOOT {
                if dev != BOOT_DEV {
                    return Err(format!("{BOOT} is {dev}, not {BOOT_DEV}"));
                }
                at_boot = Some(opts.split(',').any(|o| o == "rw"));
            } else if dev == BOOT_DEV {
                return Err(format!(
                    "{BOOT_DEV} is also mounted at {dir}; unmount it first"
                ));
            }
        }
        let card = if rw {
            Some(File::open(BOOT_DEV).map_err(err(BOOT_DEV))?)
        } else {
            None
        };
        let (ours, remounted) = match at_boot {
            Some(was_rw) => {
                if rw && !was_rw {
                    run("mount", &["-o", "remount,rw", BOOT])?;
                }
                (false, rw && !was_rw)
            }
            None => {
                fs::create_dir_all(BOOT).map_err(err(BOOT))?;
                let opts = if rw { "rw" } else { "ro" };
                run("mount", &["-t", "vfat", "-o", opts, BOOT_DEV, BOOT])?;
                (true, false)
            }
        };
        Ok(BootMount {
            ours,
            remounted,
            card,
            open: true,
        })
    }

    /// Make every change so far durable without releasing the mount: write
    /// out the filesystem, checking for errors, then flush the card.
    fn persist(&self) -> Result<()> {
        let Some(card) = &self.card else {
            return Ok(());
        };
        let dir = File::open(BOOT).map_err(err(BOOT))?;
        if unsafe { libc::syncfs(dir.as_raw_fd()) } != 0 {
            return Err(format!("syncing {BOOT}: {}", io::Error::last_os_error()));
        }
        // FAT remounts itself read-only on an error, after which syncfs
        // writes nothing and still succeeds.
        let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
        if unsafe { libc::fstatvfs(dir.as_raw_fd(), &mut st) } != 0 {
            return Err(format!("{BOOT}: {}", io::Error::last_os_error()));
        }
        if st.f_flag & libc::ST_RDONLY != 0 {
            return Err(format!("{BOOT} went read-only (a filesystem error)"));
        }
        card.sync_all().map_err(err(format!("flushing {BOOT_DEV}")))
    }

    /// Persist, then unmount (or return to read-only), then flush the card
    /// again for what unmounting wrote.
    fn finish(mut self) -> Result<()> {
        self.open = false;
        self.release()
    }

    fn release(&self) -> Result<()> {
        // Keep going after a failure, so the mount is released and what did
        // reach the card is flushed; report the first failure.
        let persisted = self.persist();
        let released = if self.ours {
            run("umount", &[BOOT])
        } else if self.remounted {
            run("mount", &["-o", "remount,ro", BOOT])
        } else {
            Ok(())
        };
        let flushed = match &self.card {
            Some(card) => card.sync_all().map_err(err(format!("flushing {BOOT_DEV}"))),
            None => Ok(()),
        };
        persisted.and(released).and(flushed)
    }
}

impl Drop for BootMount {
    fn drop(&mut self) {
        if self.open {
            let _ = self.release();
        }
    }
}

fn boot_path(rel: &str) -> PathBuf {
    Path::new(BOOT).join(rel)
}

/// The slot a config.txt / tryboot.txt selects with its last `os_prefix=`.
fn prefix_slot(cfg: &str) -> Option<Slot> {
    cfg.lines()
        .filter_map(|l| l.trim().strip_prefix("os_prefix="))
        .next_back()
        .and_then(Slot::parse)
}

/// The slot `/boot/tryboot.txt` (an install awaiting its trial, or a spent
/// one that failed, which `try` would rerun) selects, or
/// None when there is none. An unreadable one is an error, not "none".
fn pending_slot() -> Result<Option<Slot>> {
    match fs::read_to_string(boot_path("tryboot.txt")) {
        Ok(c) => prefix_slot(&c)
            .map(Some)
            .ok_or_else(|| "/boot/tryboot.txt selects no slot".into()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("/boot/tryboot.txt: {e}")),
    }
}

/// The slot `/boot/config.txt` selects.
fn committed_slot() -> Result<Slot> {
    let cfg = fs::read_to_string(boot_path("config.txt")).map_err(err("/boot/config.txt"))?;
    prefix_slot(&cfg).ok_or_else(|| "/boot/config.txt selects no slot".into())
}

fn slot_version(slot: Slot) -> String {
    fs::read_to_string(boot_path(&format!("{}/manifest", slot.name())))
        .ok()
        .and_then(|m| Manifest::parse(&m).ok())
        .map(|m| m.version)
        .unwrap_or_else(|| "-".into())
}

/// Write a file on the FAT via a temporary name and rename it into place.
/// The rename points the existing directory entry at the new data, which
/// is already on the card; a power cut leaves the old file or the new one.
/// The file being replaced stays open until the new entry is on the card,
/// so its clusters aren't freed (and reusable) before then.
///
/// The temporary name is always new: one left by a power cut may share its
/// clusters with the file it was renamed over, so it is never reused,
/// truncated or deleted. (Only used in the root directory, for config.txt
/// and tryboot.txt, which nothing removes as a tree.)
fn write_replace(path: &Path, data: &[u8]) -> Result<()> {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
    let (tmp, mut f) = (0..1000)
        .find_map(|n| {
            let tmp = path.with_file_name(format!("{name}.new{n}"));
            match OpenOptions::new().write(true).create_new(true).open(&tmp) {
                Ok(f) => Some(Ok((tmp, f))),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => None,
                Err(e) => Some(Err(format!("{}: {e}", tmp.display()))),
            }
        })
        .ok_or_else(|| format!("{}: no free temporary name", path.display()))??;
    f.write_all(data).map_err(err(tmp.display()))?;
    f.sync_all().map_err(err(tmp.display()))?;
    drop(f);
    let replaced = match File::open(path) {
        Ok(f) => Some(f),
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    fs::rename(&tmp, path).map_err(err(path.display()))?;
    fsync_path(path)?;
    fsync_path(path.parent().unwrap_or(Path::new(BOOT)))?;
    drop(replaced);
    Ok(())
}

/// A bundle file's path inside its slot: plain names only (no ".", "..",
/// empty parts, or the trailing dots and spaces FAT silently drops), and
/// never one of the updater's own files at the slot's top level, in any
/// case (FAT names ignore it).
fn check_bundle_path(rel: &str) -> Result<()> {
    let parts: Vec<&str> = rel.split('/').collect();
    if parts
        .iter()
        .any(|p| p.is_empty() || *p == "." || *p == ".." || p.ends_with('.') || p.ends_with(' '))
    {
        return Err("unsafe path".into());
    }
    if [GOOD, "manifest", "cmdline.txt"].contains(&parts[0].to_ascii_lowercase().as_str()) {
        return Err("the updater's own file".into());
    }
    Ok(())
}

#[test]
fn bundle_paths_cannot_reach_the_updaters_files() {
    for ok in ["Image", "overlays/act-led.dtbo", "config.txt", "a.b/c"] {
        assert!(check_bundle_path(ok).is_ok(), "{ok}");
    }
    for bad in [
        "committed",
        "COMMITTED",
        "committed.",
        "committed ",
        "./committed",
        "committed/x",
        "Committed./x",
        "manifest",
        "CmdLine.txt",
        "x/../committed",
        "/committed",
        "x//y",
        "",
    ] {
        assert!(check_bundle_path(bad).is_err(), "{bad}");
    }
}

/// Write a file that must not exist yet (never truncates one).
fn write_new(path: &Path, data: &[u8]) -> Result<()> {
    let mut f = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(err(path.display()))?;
    f.write_all(data).map_err(err(path.display()))?;
    f.sync_all().map_err(err(path.display()))
}

fn slot_config(slot: Slot) -> Result<String> {
    let path = boot_path(&format!("{}/config.txt", slot.name()));
    let mut cfg = fs::read_to_string(&path).map_err(err(path.display()))?;
    if !cfg.ends_with('\n') {
        cfg.push('\n');
    }
    cfg.push_str(&format!("\n[all]\nos_prefix={}/\n", slot.name()));
    Ok(cfg)
}

struct Manifest {
    version: String,
    files: BTreeMap<String, (u64, String)>,
}

impl Manifest {
    fn parse(text: &str) -> Result<Manifest> {
        let mut version = None;
        let mut files = BTreeMap::new();
        for line in text.lines() {
            let f: Vec<&str> = line.split_whitespace().collect();
            match f.as_slice() {
                ["version", v] => version = Some(v.to_string()),
                ["file", path, size, sha] => {
                    let size = size
                        .parse()
                        .map_err(err(format!("manifest size for {path}")))?;
                    files.insert(path.to_string(), (size, sha.to_lowercase()));
                }
                [] => {}
                _ => return Err(format!("bad manifest line: {line}")),
            }
        }
        let version = version.ok_or("manifest has no version")?;
        Ok(Manifest { version, files })
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Copy `size` bytes from `src` to `dst`, returning their sha256.
fn copy_hashed(src: &mut impl Read, dst: &mut impl Write, size: u64) -> Result<String> {
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    let mut left = size;
    while left > 0 {
        let n = (left as usize).min(buf.len());
        src.read_exact(&mut buf[..n]).map_err(err("bundle"))?;
        hasher.update(&buf[..n]);
        dst.write_all(&buf[..n]).map_err(err("write"))?;
        left -= n as u64;
    }
    Ok(hex(&hasher.finalize()))
}

/// Re-read `size` bytes of a block device from the card (not the page cache).
fn hash_device(dev: &str, size: u64) -> Result<String> {
    let mut f = File::open(dev).map_err(err(dev))?;
    unsafe { libc::posix_fadvise(f.as_raw_fd(), 0, 0, libc::POSIX_FADV_DONTNEED) };
    copy_hashed(&mut f, &mut io::sink(), size)
}

fn install() -> Result<()> {
    let running = running_slot()?;
    let target = running.other();
    let boot = BootMount::open(true)?;
    let committed = committed_slot()?;
    if committed != running {
        return Err(format!(
            "running slot {} is an uncommitted try (committed: {}); commit or roll back first",
            running.name(),
            committed.name()
        ));
    }
    if is_mounted(target.root_dev()) {
        return Err(format!("{} is mounted", target.root_dev()));
    }

    note(&format!("install: replacing slot {}", target.name()));
    // The target slot stops being bootable (or switchable to) before its
    // root is overwritten: drop its pending trial, its committed mark (first,
    // so a partial removal can't leave it) and its files, durably.
    drop_trial()?;
    let slot_dir = boot_path(target.name());
    match fs::remove_file(good_path(target)) {
        Ok(()) => fsync_path(&slot_dir)?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("{}: {e}", good_path(target).display())),
    }
    remove_tree(&slot_dir)?;
    boot.persist()?;
    // Fill the slot's directory in place. Until tryboot.txt names it (last)
    // nothing boots it, and without its committed mark `switch` refuses it,
    // so a partial install is inert. (No staging rename: a cut mid-rename
    // can leave two names on one cluster chain.)
    fs::create_dir_all(&slot_dir).map_err(err(slot_dir.display()))?;

    let stdin = io::stdin();
    let mut input = stdin.lock();
    let mut reader = tar::Reader::new(&mut input);
    let mut manifest: Option<(Manifest, String)> = None;
    let mut cmdline: Option<Vec<u8>> = None;
    let mut seen = Vec::new();

    while let Some(entry) = reader.next_entry().map_err(err("bundle"))? {
        if entry.kind != tar::Kind::File {
            reader.skip(&entry).map_err(err("bundle"))?;
            continue;
        }
        let name = entry.name.clone();
        if name == "manifest" {
            let mut text = String::new();
            reader
                .read_to_string(&entry, &mut text)
                .map_err(err("manifest"))?;
            let m = Manifest::parse(&text)?;
            if !m.files.contains_key("boot/cmdline.txt") {
                return Err("bundle has no boot/cmdline.txt".into());
            }
            manifest = Some((m, text));
            continue;
        }
        let (m, _) = manifest
            .as_ref()
            .ok_or("bundle must start with its manifest")?;
        let (size, sha) = m
            .files
            .get(&name)
            .cloned()
            .ok_or_else(|| format!("{name} is not in the manifest"))?;
        if size != entry.size {
            return Err(format!(
                "{name}: {} bytes, manifest says {size}",
                entry.size
            ));
        }
        let got = if name == "rootfs.ext4" {
            let slot = Encrypted::open(target.root_dev())?;
            let dev = slot.dev.as_str();
            if size > device_size(dev)? {
                return Err(format!("{name} ({size} bytes) does not fit in {dev}"));
            }
            eprintln!("writing {name} ({size} bytes) to {dev}");
            let mut out = OpenOptions::new().write(true).open(dev).map_err(err(dev))?;
            let got = reader.copy(&entry, |r| copy_hashed(r, &mut out, size))?;
            out.sync_all().map_err(err(dev))?;
            drop(out);
            if got == sha {
                let back = hash_device(dev, size)?;
                if back != sha {
                    return Err(format!("{dev} reads back {back}, expected {sha}"));
                }
            }
            got
        } else if name == "boot/cmdline.txt" {
            // Kept in memory and written once, with @ROOT@ filled in, after
            // the loop: rewriting a file already on the FAT would truncate
            // it, which can free its clusters before its entry changes.
            if size > 65536 {
                return Err(format!("{name}: {size} bytes is too big"));
            }
            let mut text = Vec::new();
            let got = reader.copy(&entry, |r| copy_hashed(r, &mut text, size))?;
            cmdline = Some(text);
            got
        } else if let Some(rel) = name.strip_prefix("boot/") {
            check_bundle_path(rel).map_err(|e| format!("{name}: {e}"))?;
            let path = slot_dir.join(rel);
            if let Some(dir) = path.parent() {
                fs::create_dir_all(dir).map_err(err(dir.display()))?;
            }
            // New files only: a repeated entry must fail, not truncate a
            // file already on the card.
            let mut out = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
                .map_err(err(path.display()))?;
            let got = reader.copy(&entry, |r| copy_hashed(r, &mut out, size))?;
            out.sync_all().map_err(err(path.display()))?;
            got
        } else {
            return Err(format!("unexpected bundle entry {name}"));
        };
        if got != sha {
            return Err(format!("{name}: sha256 {got}, manifest says {sha}"));
        }
        seen.push(name);
    }

    let (m, text) = manifest.ok_or("empty bundle")?;
    for name in m.files.keys() {
        if !seen.contains(name) {
            return Err(format!("bundle is missing {name}"));
        }
    }
    if !seen.iter().any(|n| n == "rootfs.ext4") {
        return Err("bundle has no rootfs.ext4".into());
    }

    // Both new files, written once: nothing reads this slot until
    // tryboot.txt names it, and neither a rename (two names on one chain)
    // nor a truncation (clusters freed before the entry changes) can leave
    // a later install something to free twice.
    let cmdline = String::from_utf8(cmdline.ok_or("bundle is missing boot/cmdline.txt")?)
        .map_err(err("boot/cmdline.txt"))?;
    write_new(
        &slot_dir.join("cmdline.txt"),
        cmdline.replace("@ROOT@", target.root_dev()).as_bytes(),
    )?;
    write_new(&slot_dir.join("manifest"), text.as_bytes())?;

    // Everything the slot needs is on the card before tryboot.txt points
    // at it.
    fsync_path(&slot_dir)?;
    boot.persist()?;
    write_replace(&boot_path("tryboot.txt"), slot_config(target)?.as_bytes())?;
    boot.finish()?;
    note(&format!(
        "install: slot {} has {}, ready to try",
        target.name(),
        m.version
    ));
    out(&format!(
        "installed {} into slot {}",
        m.version,
        target.name()
    ));
    Ok(())
}

/// Root slots are LUKS2 volumes keyed by a key file on /data (made by
/// zerodeck-unlock when it encrypted the card). Installing opens the target
/// slot, formatting it first if it is not encrypted yet.
const ROOT_KEY: &str = "/data/zerodeck/root.key";
const STAGE: &str = "zerodeck-install";

struct Encrypted {
    dev: String,
}

impl Encrypted {
    fn open(part: &str) -> Result<Encrypted> {
        if fs::metadata(ROOT_KEY).is_err() {
            return Err(format!("{ROOT_KEY} is missing: is the card encrypted?"));
        }
        let key = ["--key-file", ROOT_KEY];
        let _ = Command::new("cryptsetup")
            .args(["close", STAGE])
            .stderr(std::process::Stdio::null())
            .status();
        let luks = Command::new("cryptsetup")
            .args(["isLuks", part])
            .status()
            .map_err(err("cryptsetup"))?;
        if !luks.success() {
            eprintln!("encrypting {part}");
            let mut args = vec![
                "--batch-mode",
                "luksFormat",
                "--type",
                "luks2",
                "--cipher",
                "xchacha12,aes-adiantum-plain64",
                "--key-size",
                "256",
                "--sector-size",
                "4096",
                "--pbkdf",
                "pbkdf2",
                "--pbkdf-force-iterations",
                "1000",
            ];
            args.extend_from_slice(&key);
            args.push(part);
            run("cryptsetup", &args)?;
        }
        let mut args = vec!["open", "--type", "luks2"];
        args.extend_from_slice(&key);
        args.extend_from_slice(&[part, STAGE]);
        run("cryptsetup", &args)?;
        Ok(Encrypted {
            dev: format!("/dev/mapper/{STAGE}"),
        })
    }
}

impl Drop for Encrypted {
    fn drop(&mut self) {
        let _ = Command::new("cryptsetup").args(["close", STAGE]).status();
    }
}

fn device_size(dev: &str) -> Result<u64> {
    let f = File::open(dev).map_err(err(dev))?;
    let mut n: u64 = 0;
    // linux/fs.h BLKGETSIZE64
    if unsafe { libc::ioctl(f.as_raw_fd(), 0x8008_1272, &mut n) } < 0 {
        return Err(format!("{dev}: {}", io::Error::last_os_error()));
    }
    Ok(n)
}

/// Set the firmware's one-shot tryboot flag through the VideoCore mailbox,
/// so an ordinary (clean) reboot then loads tryboot.txt.
fn set_tryboot_flag(on: bool) -> Result<()> {
    mailbox(0x0003_8064, u32::from(on))?;
    // Read it back: the reply alone doesn't prove the firmware took it.
    if (mailbox(0x0003_0064, 0)? & 1 != 0) != on {
        return Err(format!(
            "the firmware's tryboot flag didn't change to {}",
            u8::from(on)
        ));
    }
    Ok(())
}

/// Clear the tryboot flag after a `try` that won't reboot, so a later,
/// unrelated reboot doesn't start the trial; says how that went.
fn disarm_tryboot() -> String {
    match set_tryboot_flag(false) {
        Ok(()) => "tryboot flag cleared".into(),
        Err(c) => {
            format!("the tryboot flag may still be set ({c}), so the next reboot may try the slot")
        }
    }
}

/// One VideoCore mailbox property call (`SET_REBOOT_FLAGS` 0x38064 or
/// `GET_REBOOT_FLAGS` 0x30064) with one 32-bit value; returns the value
/// the firmware sends back.
fn mailbox(tag: u32, value: u32) -> Result<u32> {
    const IOCTL_MBOX_PROPERTY: libc::c_ulong = 0xC008_6400; // _IOWR(100, 0, char *)
    #[repr(C, align(16))]
    struct Msg([u32; 7]);
    let mut msg = Msg([7 * 4, 0, tag, 4, 0, value, 0]);
    let f = OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/vcio")
        .map_err(err("/dev/vcio"))?;
    let rc = unsafe { libc::ioctl(f.as_raw_fd(), IOCTL_MBOX_PROPERTY as _, msg.0.as_mut_ptr()) };
    // The whole message, and this tag's own reply (bit 31 of its code),
    // must both say the firmware handled it.
    if rc < 0 {
        return Err(format!(
            "mailbox tag {tag:#x}: {}",
            io::Error::last_os_error()
        ));
    }
    if msg.0[1] != 0x8000_0000 || msg.0[4] & 0x8000_0000 == 0 || msg.0[4] & 0x7fff_ffff < 4 {
        return Err(format!(
            "firmware refused mailbox tag {tag:#x} (status {:#x}, tag {:#x})",
            msg.0[1], msg.0[4]
        ));
    }
    Ok(msg.0[5])
}

fn try_boot() -> Result<()> {
    let running = running_slot()?;
    let (slot, version) = {
        let _boot = BootMount::open(false)?;
        let slot =
            pending_slot()?.ok_or("nothing to try: no /boot/tryboot.txt (run install first)")?;
        if slot == running {
            return Err(format!(
                "tryboot.txt selects the running slot {}",
                slot.name()
            ));
        }
        (slot, slot_version(slot))
    };
    note(&format!(
        "try: slot {} ({version}): setting the tryboot flag and rebooting",
        slot.name()
    ));
    // Any failure from here on (arming, its read-back, or the reboot
    // request) leaves the flag possibly set: clear it again. SIGTERM is held
    // off from before arming until the reboot is accepted or the flag is
    // cleared, so it can't end us with the flag set and no reboot coming.
    sigterm(libc::SIG_BLOCK);
    let result = set_tryboot_flag(true).and_then(|()| {
        reboot_sigterm_held(Some(&format!(
            "rebooting into slot {} ({version}) once",
            slot.name()
        )))
    });
    let Err(e) = result else { return result };
    let disarmed = disarm_tryboot();
    note(&format!("try: {e}; {disarmed}"));
    sigterm(libc::SIG_UNBLOCK);
    Err(format!("{e}; {disarmed}"))
}

fn commit() -> Result<()> {
    let running = running_slot()?;
    let boot = BootMount::open(true)?;
    let previous = committed_slot()?;
    let already = previous == running;
    // Committing declares the running slot healthy, and the slot committed
    // until now was too (it was running when this one was installed; this
    // also covers slots committed before marks existed). Mark both before
    // config.txt changes, so a cut can't leave either unmarked.
    if !already && slot_version(previous) != "-" {
        mark_good(previous)?;
    }
    mark_good(running)?;
    if !already {
        note(&format!(
            "commit: making slot {} ({}) the default (was {})",
            running.name(),
            release_version(),
            previous.name()
        ));
        write_replace(&boot_path("config.txt"), slot_config(running)?.as_bytes())?;
    }
    // The trial that got us here is spent. When the running slot was
    // already committed, a tryboot.txt for it is left from an interrupted
    // commit; one for the other slot is a pending install or a spent trial
    // that failed (`try` reruns it), so keep that.
    if !already || pending_slot()? == Some(running) {
        drop_trial()?;
    }
    // Repeat the flush even when already committed: a commit interrupted
    // after its rename may not have reached the card.
    boot.finish()?;
    if !already {
        note(&format!(
            "commit: slot {} ({})",
            running.name(),
            release_version()
        ));
    }
    if already {
        out(&format!("slot {} is already committed", running.name()));
    } else {
        out(&format!(
            "committed slot {} ({})",
            running.name(),
            release_version()
        ));
    }
    Ok(())
}

fn rollback() -> Result<()> {
    let running = running_slot()?;
    // Read-only: an ordinary reboot boots config.txt's slot, and the
    // firmware reads tryboot.txt only when `try` sets its flag, so the spent
    // trial file is left (install or commit clears it) rather than writing
    // the boot partition while a failed trial is running.
    let committed = {
        let _boot = BootMount::open(false)?;
        let committed = committed_slot()?;
        if committed == running {
            return Err(format!(
                "slot {} is committed: nothing to roll back",
                running.name()
            ));
        }
        committed
    };
    note(&format!(
        "rollback: rebooting into committed slot {}",
        committed.name()
    ));
    reboot(Some(&format!(
        "rebooting into committed slot {}",
        committed.name()
    )))
}

/// Make the other slot the default and reboot into it: a manual switch, e.g.
/// back to the previous release. There is no trial: the firmware boots the
/// other slot from now on. Refuses a slot that has never been committed (so
/// never came up healthy): an install awaiting or past a failed trial, or
/// one interrupted part way.
fn switch() -> Result<()> {
    let target = running_slot()?.other();
    // Decide read-only first. When config.txt already selects the target
    // (this boot is a trial of the other slot), switching to it is a
    // rollback: a reboot, with nothing written.
    let (version, committed) = {
        let _boot = BootMount::open(false)?;
        let version = slot_version(target);
        if version == "-" {
            return Err(format!("slot {} has no installed system", target.name()));
        }
        let committed = committed_slot()?;
        if committed != target {
            if pending_slot()? == Some(target) {
                return Err(format!(
                    "slot {} is an uncommitted install; boot it with `try` instead",
                    target.name()
                ));
            }
            if !is_good(target)? {
                return Err(format!(
                    "slot {} has never been committed; install and try it instead",
                    target.name()
                ));
            }
        }
        (version, committed)
    };
    let ack = format!("rebooting into slot {} ({version})", target.name());
    if committed == target {
        note(&format!(
            "switch: slot {} ({version}) is already the default; rebooting into it",
            target.name()
        ));
        return reboot(Some(&ack));
    }
    {
        let boot = BootMount::open(true)?;
        if slot_version(committed) != "-" {
            mark_good(committed)?;
        }
        note(&format!(
            "switch: making slot {} ({version}) the default (was {})",
            target.name(),
            committed.name()
        ));
        write_replace(&boot_path("config.txt"), slot_config(target)?.as_bytes())?;
        drop_trial()?;
        boot.finish()?;
        note(&format!(
            "switch: slot {} ({version}) is now the default; rebooting",
            target.name()
        ));
    }
    reboot(Some(&ack)).map_err(|e| {
        format!(
            "slot {} is now the default, but the reboot failed ({e}); restart to use it",
            target.name()
        )
    })
}

/// Remove a directory tree on the FAT, keeping each directory's files open
/// until their removal is on the card: FAT frees a file's clusters when its
/// last reference goes, and that must not reach the card before the
/// directory entry's removal does. Missing is fine.
fn remove_tree(dir: &Path) -> Result<()> {
    let entries = match fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("{}: {e}", dir.display())),
    };
    let mut pinned = Vec::new();
    let walked = (|| -> Result<()> {
        for entry in entries {
            let path = entry.map_err(err(dir.display()))?.path();
            let meta = fs::symlink_metadata(&path).map_err(err(path.display()))?;
            if meta.is_dir() {
                remove_tree(&path)?;
            } else {
                pinned.push(File::open(&path).map_err(err(path.display()))?);
                fs::remove_file(&path).map_err(err(path.display()))?;
                if pinned.len() >= 64 {
                    fsync_path(dir)?;
                    pinned.clear();
                }
            }
        }
        Ok(())
    })();
    // Even after an error: only release what was removed once that is on
    // the card.
    fsync_path(dir)?;
    drop(pinned);
    walked?;
    let pinned = File::open(dir).map_err(err(dir.display()))?;
    fs::remove_dir(dir).map_err(err(dir.display()))?;
    fsync_path(dir.parent().unwrap_or(Path::new(BOOT)))?;
    drop(pinned);
    Ok(())
}

fn good_path(slot: Slot) -> PathBuf {
    boot_path(&format!("{}/{GOOD}", slot.name()))
}

/// Record that `slot` has been committed (see `GOOD`).
fn mark_good(slot: Slot) -> Result<()> {
    let path = good_path(slot);
    if path.exists() {
        return Ok(());
    }
    File::create(&path)
        .and_then(|f| f.sync_all())
        .map_err(err(path.display()))?;
    fsync_path(&boot_path(slot.name()))
}

fn is_good(slot: Slot) -> Result<bool> {
    match fs::symlink_metadata(good_path(slot)) {
        Ok(m) => Ok(m.is_file()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(format!("{}: {e}", good_path(slot).display())),
    }
}

/// Remove tryboot.txt (install, commit and switch do, as part of their own
/// writes). The boot partition must be mounted read-write.
/// The file stays open until its removal is on the card, so its clusters
/// aren't freed (and reusable) while the card may still list it.
fn drop_trial() -> Result<()> {
    let path = boot_path("tryboot.txt");
    let pinned = match File::open(&path) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    fs::remove_file(&path).map_err(err(path.display()))?;
    fsync_path(Path::new(BOOT))?;
    drop(pinned);
    Ok(())
}

fn status() -> Result<()> {
    let running = running_slot()?;
    let _boot = BootMount::open(false)?;
    let committed = committed_slot()?;
    let pending = pending_slot();
    let pending = match &pending {
        Ok(p) => p.map_or("-", Slot::name),
        Err(_) => "?",
    };
    let text = format!(
        "running={}\ncommitted={}\ntryboot={}\npending={}\nversion={}\nslot_a={}\nslot_b={}\n",
        running.name(),
        committed.name(),
        u8::from(tryboot_flag()),
        pending,
        release_version(),
        slot_version(Slot::A),
        slot_version(Slot::B),
    );
    // A reader that stops early (`| head`) must not abort us with /boot
    // still mounted: ignore write errors.
    let _ = io::stdout().write_all(text.as_bytes());
    Ok(())
}

/// After a tryboot, fall back to the committed slot unless someone commits
/// within `secs`. Runs without the command lock while it waits, and decides
/// under it, so a commit lands either before the decision or not at all.
/// It fails closed: unless it can see that the running slot is committed,
/// it reboots, which always boots config.txt's slot. It reports only
/// through `note`, which never fails, so a full or read-only /data can't
/// stop it.
fn guard(secs: u64) -> Result<()> {
    // The guard's own lines never hold it up: each is written from a
    // detached thread (if one can be started at all), so a stalled /data
    // can't delay its timer or its reboot; before acting it waits at most
    // 2 s for a line to land. Tagged with this boot's id, since one can land
    // above the boot's header in the record.
    let boot = fs::read_to_string("/proc/sys/kernel/random/boot_id")
        .map(|b| b.trim().chars().take(8).collect::<String>())
        .unwrap_or_default();
    let say = |msg: &str| note_async(&format!("guard {boot}: {msg}"));
    let landed = |said: Option<std::sync::mpsc::Receiver<()>>| {
        if let Some(rx) = said {
            let _ = rx.recv_timeout(Duration::from_secs(2));
        }
    };
    let running = running_slot()?;
    let committed = || -> Result<Slot> {
        let _boot = BootMount::open(false)?;
        committed_slot()
    };
    let mut said = None;
    let on_trial = match lock(None) {
        Ok(_lock) => match committed() {
            Ok(c) => c != running,
            Err(e) => {
                said = say(&format!("{e}; going by the tryboot flag"));
                tryboot_flag()
            }
        },
        Err(e) => {
            said = say(&format!("{e}; going by the tryboot flag"));
            tryboot_flag()
        }
    };
    if !on_trial {
        landed(said);
        return Ok(());
    }
    say(&format!(
        "slot {} is on trial; rolling back in {secs}s unless committed",
        running.name()
    ));
    std::thread::sleep(Duration::from_secs(secs));
    let held = lock(None);
    // Fails closed: whatever goes wrong from here, it reboots (parking
    // falls back to rebooting directly), which boots config.txt's slot.
    let request = |why: &str| -> ! {
        if let Err(e) = ask_init_to_reboot() {
            landed(say(&format!("{e} ({why})")));
        }
        park_until_reset()
    };
    if held.is_err() && Path::new(REBOOTING).exists() {
        // Another command has already asked for a reboot.
        landed(say("a reboot is already in progress"));
        request("a reboot is already in progress");
    }
    // Why it reboots goes in the one line it waits for.
    let why = match (&held, held.as_ref().ok().map(|_| committed())) {
        (_, Some(Ok(c))) if c == running => {
            // Not rebooting: let other commands in, then let the line land.
            drop(held);
            landed(say(&format!("slot {} was committed", running.name())));
            return Ok(());
        }
        (_, Some(Ok(_))) => String::new(),
        (_, Some(Err(e))) => format!(" (can't read config.txt: {e})"),
        (Err(e), None) => format!(" (no lock: {e})"),
        (Ok(_), None) => unreachable!(),
    };
    // Nothing is written to the boot partition: the reset alone boots
    // config.txt's slot (see rollback).
    landed(say(&format!(
        "slot {} was not committed{why}; rebooting",
        running.name()
    )));
    match held {
        Ok(_lock) => {
            // reboot() returns only when init couldn't be asked; park anyway.
            landed(say(&reboot(None).unwrap_err()));
            park_until_reset()
        }
        Err(_) => request("rebooting"),
    }
}

const USAGE: &str = "usage: zerodeck-update <command>
  status          show slots, versions and trial state
  install         read an update bundle (tar) on stdin into the inactive slot
  try             reboot once into the installed slot (tryboot)
  commit          make the running slot the default
  rollback        reboot into the committed slot
  switch          make the other slot the default and reboot into it
  guard [SECS]    after a tryboot, reboot unless committed within SECS (300)
  reflash         read a whole-card image stream (from zdctl flash) on stdin,
                  verify it in RAM, then rewrite the card and reboot";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    // install waits for the lock; the short commands give up quickly
    // instead, so a caller's timeout never kills one mid-change.
    let wait = match args.first() {
        Some(&"install") => None,
        _ => Some(Duration::from_secs(3)),
    };
    // guard and reflash take the lock themselves (reflash once the image is
    // in RAM, so a stalled upload never holds it).
    // A command that changes the boot partition runs to completion: a
    // dropped terminal or Ctrl-C mustn't stop it part way (shutdown's
    // SIGTERM still does, which is what a reboot needs).
    // A parent that isn't Rust (Command clears the mask) may have SIGTERM
    // blocked; shutdown must be able to end us.
    sigterm(libc::SIG_UNBLOCK);
    if !matches!(args.first(), Some(&"status") | None) {
        unsafe {
            libc::signal(libc::SIGHUP, libc::SIG_IGN);
            libc::signal(libc::SIGINT, libc::SIG_IGN);
            libc::signal(libc::SIGQUIT, libc::SIG_IGN);
        }
    }
    let _lock = match args.first() {
        Some(&("guard" | "reflash")) | None => None,
        Some(_) => match lock(wait) {
            Ok(l) => Some(l),
            Err(e) => {
                eprintln!("zerodeck-update: {e}");
                return ExitCode::FAILURE;
            }
        },
    };
    let result = match args.as_slice() {
        ["status"] => status(),
        ["install"] => install(),
        ["try"] => try_boot(),
        ["commit"] => commit(),
        ["rollback"] => rollback(),
        ["switch"] => switch(),
        ["guard"] => guard(GUARD_SECS),
        ["guard", s] => s.parse().map_err(err("SECS")).and_then(guard),
        ["reflash"] => reflash::reflash(),
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("zerodeck-update: {e}");
            ExitCode::FAILURE
        }
    }
}
