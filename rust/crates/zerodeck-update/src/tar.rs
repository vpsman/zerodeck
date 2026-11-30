//! A streaming reader for the ustar archives that post-image.sh writes.

use std::io::{self, Read};

#[derive(Debug, PartialEq, Eq)]
pub enum Kind {
    File,
    Other,
}

#[derive(Debug)]
pub struct Entry {
    pub name: String,
    pub size: u64,
    pub kind: Kind,
}

pub struct Reader<R> {
    inner: R,
}

fn cstr(b: &[u8]) -> String {
    let end = b.iter().position(|&c| c == 0).unwrap_or(b.len());
    String::from_utf8_lossy(&b[..end]).into_owned()
}

fn octal(b: &[u8]) -> io::Result<u64> {
    let s = cstr(b);
    let s = s.trim_matches(|c: char| c == ' ' || c == '\0');
    if s.is_empty() {
        return Ok(0);
    }
    u64::from_str_radix(s, 8)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("tar size {s:?}: {e}")))
}

fn padding(size: u64) -> u64 {
    (512 - size % 512) % 512
}

impl<R: Read> Reader<R> {
    pub fn new(inner: R) -> Self {
        Reader { inner }
    }

    /// The next entry's header, or None at the end-of-archive marker.
    pub fn next_entry(&mut self) -> io::Result<Option<Entry>> {
        let mut h = [0u8; 512];
        self.inner.read_exact(&mut h)?;
        if h.iter().all(|&b| b == 0) {
            return Ok(None);
        }
        let sum: u64 = h
            .iter()
            .enumerate()
            .map(|(i, &b)| {
                if (148..156).contains(&i) {
                    32
                } else {
                    b as u64
                }
            })
            .sum();
        if octal(&h[148..156])? != sum {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "tar header checksum mismatch",
            ));
        }
        let name = cstr(&h[0..100]);
        let prefix = if &h[257..262] == b"ustar" {
            cstr(&h[345..500])
        } else {
            String::new()
        };
        let mut full = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}/{name}")
        };
        while let Some(rest) = full.strip_prefix("./") {
            full = rest.to_string();
        }
        let kind = match h[156] {
            b'0' | 0 => Kind::File,
            _ => Kind::Other,
        };
        Ok(Some(Entry {
            name: full,
            size: octal(&h[124..136])?,
            kind,
        }))
    }

    fn skip_bytes(&mut self, n: u64) -> io::Result<()> {
        io::copy(&mut (&mut self.inner).take(n), &mut io::sink())?;
        Ok(())
    }

    pub fn skip(&mut self, e: &Entry) -> io::Result<()> {
        self.skip_bytes(e.size + padding(e.size))
    }

    pub fn read_to_string(&mut self, e: &Entry, out: &mut String) -> io::Result<()> {
        (&mut self.inner).take(e.size).read_to_string(out)?;
        self.skip_bytes(padding(e.size))
    }

    /// Hand `f` a reader over this entry's data, then skip its padding.
    pub fn copy<T, E>(
        &mut self,
        e: &Entry,
        f: impl FnOnce(&mut io::Take<&mut R>) -> Result<T, E>,
    ) -> Result<T, E>
    where
        E: From<String>,
    {
        let mut take = (&mut self.inner).take(e.size);
        let out = f(&mut take)?;
        self.skip_bytes(padding(e.size))
            .map_err(|err| E::from(format!("bundle: {err}")))?;
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(name: &str, size: u64) -> [u8; 512] {
        let mut h = [0u8; 512];
        h[..name.len()].copy_from_slice(name.as_bytes());
        h[100..107].copy_from_slice(b"0000644");
        h[124..135].copy_from_slice(format!("{size:011o}").as_bytes());
        h[156] = b'0';
        h[257..263].copy_from_slice(b"ustar\0");
        h[263..265].copy_from_slice(b"00");
        h[148..156].copy_from_slice(b"        ");
        let sum: u64 = h.iter().map(|&b| b as u64).sum();
        h[148..155].copy_from_slice(format!("{sum:06o}\0").as_bytes());
        h
    }

    #[test]
    fn reads_entries_and_padding() {
        let mut ar = Vec::new();
        ar.extend_from_slice(&header("manifest", 5));
        ar.extend_from_slice(b"hello");
        ar.resize(1024, 0);
        ar.extend_from_slice(&header("./boot/x", 0));
        ar.resize(ar.len() + 1024, 0);
        let mut r = Reader::new(&ar[..]);
        let e = r.next_entry().unwrap().unwrap();
        assert_eq!((e.name.as_str(), e.size), ("manifest", 5));
        let mut s = String::new();
        r.read_to_string(&e, &mut s).unwrap();
        assert_eq!(s, "hello");
        let e = r.next_entry().unwrap().unwrap();
        assert_eq!(e.name, "boot/x");
        r.skip(&e).unwrap();
        assert!(r.next_entry().unwrap().is_none());
    }
}
