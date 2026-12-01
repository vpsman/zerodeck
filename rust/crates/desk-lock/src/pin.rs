use argon2::{Algorithm, Argon2, Params, Version};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    os::unix::fs::OpenOptionsExt,
    path::Path,
};
use subtle::ConstantTimeEq;
use zeroize::Zeroizing;

const PATH: &str = "/data/zerodeck/lock.pin";
// Failed attempts live in tmpfs, so a reboot clears them. Booting needs the
// disk passphrase, which is the stronger secret.
const ATTEMPTS: &str = "/run/zerodeck-lock.attempts";
/// Wrong attempts allowed before the delay.
const FREE: u32 = 4;
const DELAY: u64 = 30;
/// After this many wrong attempts only a shutdown clears the lockout.
const LIMIT: u32 = FREE + 1;
pub const LOCKED_OUT: &str = "Too many attempts. Shut down to unlock.";
const MEMORY_KIB: u32 = 32768;
const PASSES: u32 = 2;
pub const MAX_CHARS: usize = 128;

pub fn validate(passcode: &str) -> io::Result<()> {
    if !(4..=MAX_CHARS).contains(&passcode.chars().count())
        || passcode.chars().any(char::is_control)
    {
        return Err(io::Error::other("Use 4 to 128 printable characters"));
    }
    Ok(())
}

#[derive(Clone, Copy)]
enum Cost {
    Legacy(u32),
    Argon { memory: u32, passes: u32 },
}
impl Cost {
    fn hash(self, passcode: &str, salt: &[u8; 16]) -> io::Result<[u8; 32]> {
        match self {
            Self::Legacy(rounds) => Ok(derive(passcode.as_bytes(), salt, rounds)),
            Self::Argon { memory, passes } => {
                let params = Params::new(memory, passes, 1, Some(32))
                    .map_err(|e| io::Error::other(e.to_string()))?;
                let mut hash = [0; 32];
                Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
                    .hash_password_into(passcode.as_bytes(), salt, &mut hash)
                    .map_err(|e| io::Error::other(e.to_string()))?;
                Ok(hash)
            }
        }
    }
}
struct Record {
    cost: Cost,
    salt: [u8; 16],
    hash: [u8; 32],
    // Older builds kept attempts in this record. The fields stay zero so a
    // rollback does not inherit a stale delay.
    stale: bool,
}

// PBKDF2 needs one SHA-256 output block. Reuse the two keyed HMAC states.
fn derive(pin: &[u8], salt: &[u8], rounds: u32) -> [u8; 32] {
    let mut inner = [0x36; 64];
    let mut outer = [0x5c; 64];
    let reduced;
    let key = if pin.len() > 64 {
        reduced = Zeroizing::new(<[u8; 32]>::from(Sha256::digest(pin)));
        &reduced[..]
    } else {
        pin
    };
    for (i, &b) in key.iter().enumerate() {
        inner[i] ^= b;
        outer[i] ^= b;
    }
    let inner = Sha256::new().chain_update(inner);
    let outer = Sha256::new().chain_update(outer);
    let mac = |data: &[u8]| -> [u8; 32] {
        outer
            .clone()
            .chain_update(inner.clone().chain_update(data).finalize())
            .finalize()
            .into()
    };
    let mut u = mac(&[salt, &1u32.to_be_bytes()].concat());
    let mut output = u;
    for _ in 1..rounds {
        u = mac(&u);
        for (o, b) in output.iter_mut().zip(u) {
            *o ^= b;
        }
    }
    output
}
// Seconds since boot, including suspend. Unlike the wall clock, NTP and
// date changes cannot move it.
fn now() -> io::Result<u64> {
    let mut t = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    if unsafe { libc::clock_gettime(libc::CLOCK_BOOTTIME, &mut t) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(t.tv_sec as u64)
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Throttle {
    Ready,
    Wait(u64),
    LockedOut,
}
#[derive(Default)]
struct Attempts {
    failures: u32,
    deadline: u64,
}
impl Attempts {
    fn load(path: &Path) -> io::Result<Self> {
        let file = match OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(path)
        {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(e),
        };
        let mut bytes = Vec::new();
        file.take(13).read_to_end(&mut bytes)?;
        let [a, b, c, d, rest @ ..] = bytes.as_slice() else {
            return Err(io::Error::other("Invalid attempt record"));
        };
        Ok(Self {
            failures: u32::from_be_bytes([*a, *b, *c, *d]),
            deadline: u64::from_be_bytes(
                rest.try_into()
                    .map_err(|_| io::Error::other("Invalid attempt record"))?,
            ),
        })
    }
    fn save(&self, path: &Path) -> io::Result<()> {
        let temp = path.with_extension("tmp");
        let mut file = OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .custom_flags(libc::O_NOFOLLOW)
            .mode(0o600)
            .open(&temp)?;
        file.write_all(&self.failures.to_be_bytes())?;
        file.write_all(&self.deadline.to_be_bytes())?;
        fs::rename(temp, path)
    }
    fn throttle(&self, now: u64) -> Throttle {
        if self.failures >= LIMIT {
            Throttle::LockedOut
        } else if self.deadline > now {
            Throttle::Wait(self.deadline - now)
        } else {
            Throttle::Ready
        }
    }
}
impl Record {
    fn new(passcode: &str) -> io::Result<Self> {
        validate(passcode)?;
        let cost = Cost::Argon {
            memory: MEMORY_KIB,
            passes: PASSES,
        };
        let mut salt = [0; 16];
        File::open("/dev/urandom")?.read_exact(&mut salt)?;
        Ok(Self {
            hash: cost.hash(passcode, &salt)?,
            cost,
            salt,
            stale: false,
        })
    }
    fn load(path: &Path) -> io::Result<Option<Self>> {
        let file = match OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(path)
        {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        let mut bytes = Vec::new();
        file.take(82).read_to_end(&mut bytes)?;
        let word = |b: &[u8]| u32::from_be_bytes(b.try_into().unwrap());
        let (cost, body) = match bytes.as_slice() {
            [b'Z', b'D', b'P', b'1', rest @ ..]
                if rest.len() == 64 && (1000..=5_000_000).contains(&word(&rest[..4])) =>
            {
                (Cost::Legacy(word(&rest[..4])), &rest[4..])
            }
            [b'Z', b'D', b'P', b'2', 1, rest @ ..] if rest.len() == 72 => {
                let memory = word(&rest[..4]);
                let passes = word(&rest[4..8]);
                if !(32768..=65536).contains(&memory)
                    || !(2..=8).contains(&passes)
                    || word(&rest[8..12]) != 1
                {
                    return Err(io::Error::other("Invalid passcode cost"));
                }
                (Cost::Argon { memory, passes }, &rest[12..])
            }
            _ => return Err(io::Error::other("Invalid passcode record")),
        };
        Ok(Some(Self {
            cost,
            salt: body[..16].try_into().unwrap(),
            hash: body[16..48].try_into().unwrap(),
            stale: body[48..].iter().any(|&b| b != 0),
        }))
    }
    fn save(&self, path: &Path) -> io::Result<()> {
        let temp = path.with_extension("tmp");
        let mut file = OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .custom_flags(libc::O_NOFOLLOW)
            .mode(0o600)
            .open(&temp)?;
        match self.cost {
            Cost::Legacy(rounds) => {
                file.write_all(b"ZDP1")?;
                file.write_all(&rounds.to_be_bytes())?;
            }
            Cost::Argon { memory, passes } => {
                file.write_all(b"ZDP2\x01")?;
                for n in [memory, passes, 1] {
                    file.write_all(&n.to_be_bytes())?;
                }
            }
        }
        for part in [&self.salt[..], &self.hash, &[0; 12]] {
            file.write_all(part)?;
        }
        file.sync_all()?;
        fs::rename(temp, path)?;
        File::open(path.parent().unwrap())?.sync_all()
    }
}
pub fn configured() -> io::Result<bool> {
    Ok(Record::load(Path::new(PATH))?.is_some())
}
pub fn set(pin: &str) -> io::Result<()> {
    let _lock = lock_parent(Path::new(PATH))?;
    Record::new(pin)?.save(Path::new(PATH))
}
pub fn remove() -> io::Result<()> {
    let _lock = lock_parent(Path::new(PATH))?;
    fs::remove_file(PATH)?;
    File::open(Path::new(PATH).parent().unwrap())?.sync_all()
}
pub fn throttle() -> io::Result<Throttle> {
    Ok(Attempts::load(Path::new(ATTEMPTS))?.throttle(now()?))
}
pub fn check(pin: &str) -> io::Result<bool> {
    check_at(Path::new(PATH), Path::new(ATTEMPTS), pin)
}
fn lock_parent(path: &Path) -> io::Result<File> {
    use std::os::fd::AsRawFd;
    let file = File::open(path.parent().unwrap())?;
    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(file)
}
fn check_at(path: &Path, attempts: &Path, pin: &str) -> io::Result<bool> {
    let _lock = lock_parent(path)?;
    let Some(r) = Record::load(path)? else {
        return Ok(true);
    };
    let mut a = Attempts::load(attempts)?;
    if a.throttle(now()?) != Throttle::Ready {
        return Ok(false);
    }
    // Count the attempt before hashing, so a crash mid-check still uses it.
    a.failures = a.failures.saturating_add(1);
    if a.failures == FREE {
        a.deadline = now()?.saturating_add(DELAY);
    }
    a.save(attempts)?;
    let valid = validate(pin).is_ok()
        && bool::from(Zeroizing::new(r.cost.hash(pin, &r.salt)?).ct_eq(&r.hash));
    if valid {
        if matches!(r.cost, Cost::Legacy(_)) {
            Record::new(pin)?.save(path)?;
        } else if r.stale {
            r.save(path)?;
        }
        Attempts::default().save(attempts)?;
    }
    Ok(valid)
}
#[test]
fn sha256_vector() {
    assert_eq!(
        derive(b"password", b"salt", 2),
        [
            0xae, 0x4d, 0x0c, 0x95, 0xaf, 0x6b, 0x46, 0xd3, 0x2d, 0x0a, 0xdf, 0xf9, 0x28, 0xf0,
            0x6d, 0xd0, 0x2a, 0x30, 0x3f, 0x8e, 0xf3, 0xc2, 0x51, 0xdf, 0xd6, 0xe2, 0xd8, 0x5a,
            0x95, 0x47, 0x4c, 0x43
        ]
    );
}

#[test]
fn migrate_then_enforce_backoff() {
    let dir = std::env::temp_dir().join(format!("zerodeck-passcode-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let path = dir.join("lock.pin");
    let attempts = dir.join("attempts");
    let salt = [1; 16];
    Record {
        cost: Cost::Legacy(1000),
        salt,
        hash: derive(b"1234", &salt, 1000),
        stale: false,
    }
    .save(&path)
    .unwrap();
    // A record from an older build carries its own failures and deadline.
    let mut bytes = fs::read(&path).unwrap();
    let len = bytes.len();
    bytes[len - 12..].fill(0xff);
    fs::write(&path, bytes).unwrap();
    assert!(Record::load(&path).unwrap().unwrap().stale);
    assert!(!check_at(&path, &attempts, &"x".repeat(128)).unwrap());
    assert!(matches!(
        Record::load(&path).unwrap().unwrap().cost,
        Cost::Legacy(_)
    ));
    assert!(check_at(&path, &attempts, "1234").unwrap());
    let migrated = Record::load(&path).unwrap().unwrap();
    assert!(matches!(migrated.cost, Cost::Argon { .. }));
    assert_ne!(migrated.salt, salt);
    assert!(!migrated.stale);
    assert_eq!(Attempts::load(&attempts).unwrap().failures, 0);
    let code = "éß! ".repeat(32);
    assert!(Record::new(&(code.clone() + "x")).is_err());
    Record::new(&code).unwrap().save(&path).unwrap();
    assert!(check_at(&path, &attempts, &code).unwrap());

    let throttle = || Attempts::load(&attempts).unwrap().throttle(now().unwrap());
    for _ in 0..FREE - 1 {
        assert!(!check_at(&path, &attempts, code.trim()).unwrap());
        assert_eq!(throttle(), Throttle::Ready);
    }
    assert!(!check_at(&path, &attempts, code.trim()).unwrap());
    assert!(matches!(throttle(), Throttle::Wait(29..=30)));
    // The right passcode is refused, and not counted, during the delay.
    assert!(!check_at(&path, &attempts, &code).unwrap());
    assert_eq!(Attempts::load(&attempts).unwrap().failures, FREE);

    let mut a = Attempts::load(&attempts).unwrap();
    a.deadline = 0;
    a.save(&attempts).unwrap();
    assert_eq!(throttle(), Throttle::Ready);
    assert!(!check_at(&path, &attempts, "Wrong").unwrap());
    assert_eq!(throttle(), Throttle::LockedOut);
    assert!(!check_at(&path, &attempts, &code).unwrap());
    assert_eq!(Attempts::load(&attempts).unwrap().failures, LIMIT);

    // A reboot empties /run.
    fs::remove_file(&attempts).unwrap();
    assert_eq!(throttle(), Throttle::Ready);
    assert!(check_at(&path, &attempts, &code).unwrap());
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn legacy_hmac_hashes_long_keys() {
    let output = derive(&[b'a'; 128], b"salt", 2);
    assert_eq!(
        output.map(|b| format!("{b:02x}")).join(""),
        "7d634e3d33c75d4004c16b06ea2bdbc83388034ed880a2b8aef22d13d01e9eb4"
    );
}
