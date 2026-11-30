//! Block-device chores: the partition table, ext4 sizes, verified copies.

use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::fd::AsRawFd;
use std::time::{Duration, Instant};

pub const CARD: &str = "/dev/mmcblk0";

// linux/fs.h
const BLKRRPART: libc::c_ulong = 0x125f;
const BLKFLSBUF: libc::c_ulong = 0x1261;
const BLKGETSIZE64: libc::c_ulong = 0x8008_1272;

fn ctx<E: std::fmt::Display>(what: impl std::fmt::Display) -> impl FnOnce(E) -> String {
    move |e| format!("{what}: {e}")
}

pub fn wait_for(path: &str, timeout: Duration) -> bool {
    let until = Instant::now() + timeout;
    while Instant::now() < until {
        if fs::metadata(path).is_ok() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    false
}

pub fn size(dev: &str) -> Result<u64, String> {
    let f = File::open(dev).map_err(ctx(dev))?;
    let mut n: u64 = 0;
    if unsafe { libc::ioctl(f.as_raw_fd(), BLKGETSIZE64, &mut n) } < 0 {
        return Err(format!("{dev}: {}", io::Error::last_os_error()));
    }
    Ok(n)
}

/// Stretch partition 4 (data) to the end of the card and have the kernel
/// re-read the table. Nothing on the card may be open.
pub fn grow_data_partition() -> Result<(), String> {
    let sectors = size(CARD)? / 512;
    let mut card = OpenOptions::new()
        .read(true)
        .write(true)
        .open(CARD)
        .map_err(ctx(CARD))?;
    let mut mbr = [0u8; 512];
    card.read_exact(&mut mbr).map_err(ctx(CARD))?;
    if mbr[510..512] != [0x55, 0xAA] {
        return Err("the card has no MBR".into());
    }
    let entry = 446 + 16 * 3;
    let start = u32::from_le_bytes(mbr[entry + 8..entry + 12].try_into().unwrap()) as u64;
    let len = u32::from_le_bytes(mbr[entry + 12..entry + 16].try_into().unwrap()) as u64;
    if start == 0 || start + len > sectors {
        return Err("partition 4 is missing or past the end of the card".into());
    }
    // Keep it a multiple of 4 KiB so 4096-byte crypto sectors fit exactly.
    let want = ((sectors - start) / 8 * 8).min(u32::MAX as u64);
    if want <= len {
        return Ok(());
    }
    mbr[entry + 12..entry + 16].copy_from_slice(&(want as u32).to_le_bytes());
    card.seek(SeekFrom::Start(0)).map_err(ctx(CARD))?;
    card.write_all(&mbr).map_err(ctx(CARD))?;
    card.sync_all().map_err(ctx(CARD))?;
    if unsafe { libc::ioctl(card.as_raw_fd(), BLKRRPART) } < 0 {
        return Err(format!(
            "re-reading the partition table: {}",
            io::Error::last_os_error()
        ));
    }
    drop(card);
    // The kernel recreates the partition devices; wait for the new size.
    let until = Instant::now() + Duration::from_secs(5);
    while Instant::now() < until {
        if fs::read_to_string("/sys/class/block/mmcblk0p4/size")
            .is_ok_and(|s| s.trim().parse::<u64>().ok() == Some(want))
            && fs::metadata("/dev/mmcblk0p4").is_ok()
        {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Err("partition 4 did not come back at its new size".into())
}

/// An ext4 filesystem's length and block size, from its superblock.
pub fn ext4_extent(dev: &str) -> Result<(u64, u32), String> {
    let mut f = File::open(dev).map_err(ctx(dev))?;
    let mut sb = [0u8; 1024];
    f.seek(SeekFrom::Start(1024)).map_err(ctx(dev))?;
    f.read_exact(&mut sb).map_err(ctx(dev))?;
    let le32 = |o: usize| u32::from_le_bytes(sb[o..o + 4].try_into().unwrap()) as u64;
    if sb[56..58] != [0x53, 0xEF] {
        return Err(format!("{dev} holds no ext4 filesystem"));
    }
    let block = 1024u32 << le32(24);
    let incompat_64bit = le32(0x60) & 0x80 != 0;
    let blocks = le32(4) | if incompat_64bit { le32(0x150) << 32 } else { 0 };
    Ok((blocks * block as u64, block))
}

fn flush(f: &File) {
    unsafe { libc::ioctl(f.as_raw_fd(), BLKFLSBUF) };
}

const CHUNK: usize = 1 << 20;

/// sha256 of the first `len` bytes of `dev`, read from the device rather
/// than the page cache. `tick` gets the bytes done.
pub fn hash(dev: &str, len: u64, mut tick: impl FnMut(u64)) -> Result<String, String> {
    let f = File::open(dev).map_err(ctx(dev))?;
    flush(&f);
    let mut r = f.take(len);
    let mut h = Sha256::new();
    let mut buf = vec![0u8; CHUNK];
    let mut done = 0;
    loop {
        let n = r.read(&mut buf).map_err(ctx(dev))?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
        done += n as u64;
        tick(done);
    }
    if done != len {
        return Err(format!("{dev}: short read ({done} of {len} bytes)"));
    }
    Ok(hex(&h.finalize()))
}

/// Copy the first `len` bytes of `src` to `dst`, returning their sha256.
pub fn copy(src: &str, dst: &str, len: u64, mut tick: impl FnMut(u64)) -> Result<String, String> {
    let s = File::open(src).map_err(ctx(src))?;
    flush(&s);
    let mut r = s.take(len);
    let mut w = OpenOptions::new().write(true).open(dst).map_err(ctx(dst))?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; CHUNK];
    let mut done = 0;
    loop {
        let n = r.read(&mut buf).map_err(ctx(src))?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
        w.write_all(&buf[..n]).map_err(ctx(dst))?;
        done += n as u64;
        tick(done);
    }
    if done != len {
        return Err(format!("{src}: short read ({done} of {len} bytes)"));
    }
    w.sync_all().map_err(ctx(dst))?;
    Ok(hex(&h.finalize()))
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn random(n: usize) -> Result<Vec<u8>, String> {
    let mut b = vec![0u8; n];
    File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut b))
        .map_err(ctx("/dev/urandom"))?;
    Ok(b)
}

pub fn mount(dev: &str, dir: &str, fstype: &str, readonly: bool) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(ctx(dir))?;
    let c = |s: &str| std::ffi::CString::new(s).unwrap();
    let flags = if readonly { libc::MS_RDONLY } else { 0 } | libc::MS_NOATIME;
    let r = unsafe {
        libc::mount(
            c(dev).as_ptr(),
            c(dir).as_ptr(),
            c(fstype).as_ptr(),
            flags,
            std::ptr::null(),
        )
    };
    if r < 0 {
        return Err(format!(
            "mount {dev} on {dir}: {}",
            io::Error::last_os_error()
        ));
    }
    Ok(())
}

pub fn umount(dir: &str) {
    let c = std::ffi::CString::new(dir).unwrap();
    unsafe {
        libc::sync();
        libc::umount(c.as_ptr());
    }
}
