//! Just enough HTTP/1.1 for pairing and WebSocket tickets: one POST per
//! connection, `Connection: close`, plain TCP.

use std::io::{self, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

pub const TIMEOUT: Duration = Duration::from_secs(10);

/// An `http://` base URL, split up. `https://` is refused until CodeDeck has TLS.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BaseUrl {
    pub host: String,
    pub port: u16,
    /// Path prefix without a trailing slash, often empty.
    pub prefix: String,
}

impl BaseUrl {
    pub fn parse(url: &str) -> io::Result<BaseUrl> {
        let url = url.trim();
        let rest = if let Some(rest) = url.strip_prefix("http://") {
            rest
        } else if url.starts_with("https://") {
            return Err(invalid(
                "https servers are not supported yet; use the http:// address",
            ));
        } else {
            return Err(invalid("the server address must start with http://"));
        };
        // Pairing URLs carry the token after `#`; it is not part of the base.
        let rest = rest.split(['#', '?']).next().unwrap_or_default();
        let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
        if authority.is_empty() {
            return Err(invalid("the server address has no host"));
        }
        let (host, port) = match authority.rsplit_once(':') {
            Some((host, port)) if !host.ends_with(']') || authority.starts_with('[') => {
                let port = port
                    .parse()
                    .map_err(|_| invalid("bad port in server address"))?;
                (host, port)
            }
            _ => (authority, 80),
        };
        let host = host
            .trim_start_matches('[')
            .trim_end_matches(']')
            .to_string();
        let mut prefix = String::new();
        for part in path.split('/').filter(|p| !p.is_empty()) {
            if part == "pair" {
                break;
            }
            prefix.push('/');
            prefix.push_str(part);
        }
        Ok(BaseUrl { host, port, prefix })
    }

    pub fn authority(&self) -> String {
        let host = if self.host.contains(':') {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        };
        if self.port == 80 {
            host
        } else {
            format!("{host}:{}", self.port)
        }
    }

    pub fn http(&self) -> String {
        format!("http://{}{}", self.authority(), self.prefix)
    }

    pub fn connect(&self) -> io::Result<TcpStream> {
        let mut last = None;
        for addr in (self.host.as_str(), self.port).to_socket_addrs()? {
            match TcpStream::connect_timeout(&addr, TIMEOUT) {
                Ok(stream) => {
                    stream.set_nodelay(true)?;
                    return Ok(stream);
                }
                Err(e) => last = Some(e),
            }
        }
        Err(last.unwrap_or_else(|| invalid("the server's name did not resolve")))
    }
}

pub struct Response {
    pub status: u16,
    pub body: Vec<u8>,
}

impl Response {
    pub fn json(&self) -> io::Result<serde_json::Value> {
        serde_json::from_slice(&self.body)
            .map_err(|e| invalid(&format!("bad JSON from server: {e}")))
    }
}

pub fn post(
    base: &BaseUrl,
    path: &str,
    headers: &[(&str, &str)],
    content_type: Option<&str>,
    body: &[u8],
) -> io::Result<Response> {
    request("POST", base, path, headers, content_type, body)
}
pub fn get(base: &BaseUrl, path: &str, headers: &[(&str, &str)]) -> io::Result<Response> {
    request("GET", base, path, headers, None, &[])
}
fn request(
    method: &str,
    base: &BaseUrl,
    path: &str,
    headers: &[(&str, &str)],
    content_type: Option<&str>,
    body: &[u8],
) -> io::Result<Response> {
    let mut stream = base.connect()?;
    stream.set_read_timeout(Some(TIMEOUT))?;
    stream.set_write_timeout(Some(TIMEOUT))?;
    let mut head = format!(
        "{method} {}{path} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\nAccept: application/json\r\nUser-Agent: codedeck/{}\r\nContent-Length: {}\r\n",
        base.prefix,
        base.authority(),
        env!("CARGO_PKG_VERSION"),
        body.len()
    );
    if let Some(ct) = content_type {
        head.push_str(&format!("Content-Type: {ct}\r\n"));
    }
    for (k, v) in headers {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes())?;
    stream.write_all(body)?;
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw)?;
    parse_response(&raw)
}

fn parse_response(raw: &[u8]) -> io::Result<Response> {
    let mut headers = [httparse::EMPTY_HEADER; 64];
    let mut res = httparse::Response::new(&mut headers);
    let body_at = match res.parse(raw) {
        Ok(httparse::Status::Complete(n)) => n,
        Ok(httparse::Status::Partial) => return Err(invalid("the server's reply was cut off")),
        Err(e) => return Err(invalid(&format!("bad HTTP reply: {e}"))),
    };
    let status = res.code.unwrap_or(0);
    let header = |name: &str| {
        res.headers
            .iter()
            .find(|h| h.name.eq_ignore_ascii_case(name))
            .map(|h| String::from_utf8_lossy(h.value).to_ascii_lowercase())
    };
    let rest = &raw[body_at..];
    let body = if header("transfer-encoding").is_some_and(|v| v.contains("chunked")) {
        dechunk(rest)?
    } else if let Some(len) = header("content-length").and_then(|v| v.trim().parse::<usize>().ok())
    {
        rest.get(..len)
            .ok_or_else(|| invalid("the server's reply was cut off"))?
            .to_vec()
    } else {
        rest.to_vec()
    };
    Ok(Response { status, body })
}

fn dechunk(mut data: &[u8]) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let line_end = data
            .windows(2)
            .position(|w| w == b"\r\n")
            .ok_or_else(|| invalid("bad chunked reply"))?;
        let size_text =
            std::str::from_utf8(&data[..line_end]).map_err(|_| invalid("bad chunk size"))?;
        let size_text = size_text.split(';').next().unwrap_or_default().trim();
        let size = usize::from_str_radix(size_text, 16).map_err(|_| invalid("bad chunk size"))?;
        data = &data[line_end + 2..];
        if size == 0 {
            return Ok(out);
        }
        let chunk = data
            .get(..size)
            .ok_or_else(|| invalid("chunked reply was cut off"))?;
        out.extend_from_slice(chunk);
        data = data.get(size + 2..).unwrap_or_default();
    }
}

/// `application/x-www-form-urlencoded`.
pub fn form(fields: &[(&str, &str)]) -> String {
    fields
        .iter()
        .map(|(k, v)| format!("{}={}", url_encode(k), url_encode(v)))
        .collect::<Vec<_>>()
        .join("&")
}

pub fn url_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

pub fn invalid(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_base_urls() {
        let u = BaseUrl::parse("http://127.0.0.1:47311/pair#token=ABC").unwrap();
        assert_eq!(
            u,
            BaseUrl {
                host: "127.0.0.1".into(),
                port: 47311,
                prefix: String::new()
            }
        );
        let u = BaseUrl::parse("http://box.tail.ts.net/t3/").unwrap();
        assert_eq!((u.port, u.prefix.as_str()), (80, "/t3"));
        assert_eq!(u.http(), "http://box.tail.ts.net/t3");
        let u = BaseUrl::parse("http://[fd7a::1]:3773").unwrap();
        assert_eq!(
            (u.host.as_str(), u.authority()),
            ("fd7a::1", "[fd7a::1]:3773".to_string())
        );
        assert!(BaseUrl::parse("https://x").is_err());
        assert!(BaseUrl::parse("x:1").is_err());
    }

    #[test]
    fn reads_chunked_and_sized_bodies() {
        let r = parse_response(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\n{\"a\r\n4;x=y\r\n\":1}\r\n0\r\n\r\n").unwrap();
        assert_eq!((r.status, r.json().unwrap()["a"].as_i64()), (200, Some(1)));
        let r = parse_response(b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 2\r\n\r\n{}junk")
            .unwrap();
        assert_eq!((r.status, r.body.as_slice()), (401, &b"{}"[..]));
    }

    #[test]
    fn encodes_forms() {
        assert_eq!(form(&[("a b", "x:y/z")]), "a%20b=x%3Ay%2Fz");
    }
}
