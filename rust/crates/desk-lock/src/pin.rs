use argon2::{Algorithm, Argon2, Params, Version};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    os::unix::fs::OpenOptionsExt,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};
use subtle::ConstantTimeEq;
use zeroize::Zeroizing;

const PATH: &str = "/data/zerodeck/lock.pin";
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
    failures: u32,
    deadline: u64,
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
fn now() -> io::Result<u64> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(io::Error::other)?
        .as_secs())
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
            failures: 0,
            deadline: 0,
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
            failures: word(&body[48..52]),
            deadline: u64::from_be_bytes(body[52..].try_into().unwrap()),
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
        for part in [
            &self.salt[..],
            &self.hash,
            &self.failures.to_be_bytes(),
            &self.deadline.to_be_bytes(),
        ] {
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
pub fn wait() -> io::Result<u64> {
    Ok(Record::load(Path::new(PATH))?
        .map_or(0, |r| r.deadline)
        .saturating_sub(now()?))
}
pub fn check(pin: &str) -> io::Result<bool> {
    check_at(Path::new(PATH), pin)
}
fn lock_parent(path: &Path) -> io::Result<File> {
    use std::os::fd::AsRawFd;
    let file = File::open(path.parent().unwrap())?;
    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(file)
}
fn check_at(path: &Path, pin: &str) -> io::Result<bool> {
    let _lock = lock_parent(path)?;
    let Some(mut r) = Record::load(path)? else {
        return Ok(true);
    };
    if r.deadline > now()? {
        return Ok(false);
    }
    let valid = validate(pin).is_ok()
        && bool::from(Zeroizing::new(r.cost.hash(pin, &r.salt)?).ct_eq(&r.hash));
    if valid {
        if matches!(r.cost, Cost::Legacy(_)) {
            r = Record::new(pin)?;
        }
        r.failures = 0;
        r.deadline = 0;
    } else {
        r.failures = r.failures.saturating_add(1);
        if r.failures >= 5 {
            r.deadline =
                now()?.saturating_add(30u64.checked_shl((r.failures - 5).min(58)).unwrap());
        }
    }
    r.save(path)?;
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
    let salt = [1; 16];
    Record {
        cost: Cost::Legacy(1000),
        salt,
        hash: derive(b"1234", &salt, 1000),
        failures: 3,
        deadline: 0,
    }
    .save(&path)
    .unwrap();
    assert!(!check_at(&path, &"x".repeat(128)).unwrap());
    assert!(matches!(
        Record::load(&path).unwrap().unwrap().cost,
        Cost::Legacy(_)
    ));
    assert!(check_at(&path, "1234").unwrap());
    let migrated = Record::load(&path).unwrap().unwrap();
    assert!(matches!(migrated.cost, Cost::Argon { .. }));
    assert_ne!(migrated.salt, salt);
    assert_eq!(migrated.failures, 0);
    let code = "éß! ".repeat(32);
    assert!(Record::new(&(code.clone() + "x")).is_err());
    Record::new(&code).unwrap().save(&path).unwrap();
    assert!(check_at(&path, &code).unwrap());
    for _ in 0..5 {
        assert!(!check_at(&path, code.trim()).unwrap());
    }
    let mut r = Record::load(&path).unwrap().unwrap();
    assert_eq!(r.failures, 5);
    assert!((29..=30).contains(&r.deadline.saturating_sub(now().unwrap())));
    assert!(!check_at(&path, &code).unwrap());
    r.deadline = 0;
    r.save(&path).unwrap();
    assert!(!check_at(&path, "Wrong").unwrap());
    assert!(
        (59..=60).contains(
            &Record::load(&path)
                .unwrap()
                .unwrap()
                .deadline
                .saturating_sub(now().unwrap())
        )
    );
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
