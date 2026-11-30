//! LUKS2 through the cryptsetup binary in the initramfs.
//!
//! Every volume uses Adiantum (`xchacha12,aes-adiantum-plain64`): the BCM2710
//! has no AES instructions, and Adiantum is fast on NEON alone. /data is
//! keyed by the passphrase (Argon2id) and a recovery key; both root slots are
//! keyed by a random key file kept on /data, so a boot runs Argon2 once.

use std::io::Write;
use std::process::{Command, Stdio};

const CRYPTSETUP: &str = "/usr/sbin/cryptsetup";
const CIPHER: &str = "xchacha12,aes-adiantum-plain64";

/// A passphrase-type secret is fed on stdin; key files stay files.
pub enum Key<'a> {
    /// The user's passphrase: Argon2id, sized for 415 MB of RAM.
    Passphrase(&'a [u8]),
    /// A high-entropy secret (key file or recovery key): no slow KDF needed.
    File(&'a str),
}

#[derive(Debug)]
pub enum Error {
    /// No key slot matched.
    WrongKey,
    Failed(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Error::WrongKey => f.write_str("wrong passphrase"),
            Error::Failed(s) => f.write_str(s),
        }
    }
}

fn kdf(key: &Key) -> &'static [&'static str] {
    match key {
        Key::Passphrase(_) => &[
            "--pbkdf",
            "argon2id",
            "--pbkdf-memory",
            "131072",
            "--pbkdf-parallel",
            "4",
            "--iter-time",
            "2000",
        ],
        Key::File(_) => &["--pbkdf", "pbkdf2", "--pbkdf-force-iterations", "1000"],
    }
}

fn run(args: &[&str], key: &Key) -> Result<(), Error> {
    let mut cmd = Command::new(CRYPTSETUP);
    cmd.arg("--batch-mode").args(args);
    match key {
        Key::Passphrase(_) => cmd.args(["--key-file", "-"]),
        Key::File(path) => cmd.args(["--key-file", path]),
    };
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    let what = || format!("cryptsetup {}", args.join(" "));
    let mut child = cmd
        .spawn()
        .map_err(|e| Error::Failed(format!("{}: {e}", what())))?;
    let mut stdin = child.stdin.take().unwrap();
    if let Key::Passphrase(p) = key {
        stdin
            .write_all(p)
            .map_err(|e| Error::Failed(format!("{}: {e}", what())))?;
    }
    drop(stdin);
    let out = child
        .wait_with_output()
        .map_err(|e| Error::Failed(format!("{}: {e}", what())))?;
    match out.status.code() {
        Some(0) => Ok(()),
        // cryptsetup(8): 2 = no permission (bad passphrase).
        Some(2) => Err(Error::WrongKey),
        _ => Err(Error::Failed(format!(
            "{}: {}",
            what(),
            String::from_utf8_lossy(&out.stderr).trim()
        ))),
    }
}

pub fn is_luks(dev: &str) -> bool {
    Command::new(CRYPTSETUP)
        .args(["isLuks", dev])
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// Create a LUKS2 volume on `dev`, destroying what was there.
pub fn format(dev: &str, key: &Key, sector_size: u32) -> Result<(), Error> {
    let sector = sector_size.to_string();
    let mut args = vec![
        "luksFormat",
        "--type",
        "luks2",
        "--cipher",
        CIPHER,
        "--key-size",
        "256",
        "--sector-size",
        &sector,
    ];
    args.extend_from_slice(kdf(key));
    args.push(dev);
    run(&args, key)
}

/// Add `new` (a key file) as another key slot, authorised by `existing`.
pub fn add_key(dev: &str, existing: &Key, new: &str) -> Result<(), Error> {
    let mut args = vec!["luksAddKey"];
    args.extend_from_slice(kdf(&Key::File(new)));
    args.extend_from_slice(&[dev, new]);
    run(&args, existing)
}

/// Replace the key slot that `old` opens with `new` (a file holding the new
/// passphrase), keeping the passphrase KDF. The recovery key is untouched.
pub fn change_key(dev: &str, old: &[u8], new: &str) -> Result<(), Error> {
    let mut args = vec!["luksChangeKey"];
    args.extend_from_slice(kdf(&Key::Passphrase(old)));
    args.extend_from_slice(&[dev, new]);
    run(&args, &Key::Passphrase(old))
}

pub fn open(dev: &str, name: &str, key: &Key) -> Result<(), Error> {
    run(&["open", "--type", "luks2", dev, name], key)
}

pub fn close(name: &str) {
    let _ = Command::new(CRYPTSETUP)
        .args(["close", name])
        .stderr(Stdio::null())
        .status();
}

pub fn mapper(name: &str) -> String {
    format!("/dev/mapper/{name}")
}
