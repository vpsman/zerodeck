//! The GameStream HTTP API (as served by Sunshine and Apollo): our client
//! identity, PIN pairing, and the calls around a stream (server info, app
//! list, launch, resume, quit). Device-only: it needs OpenSSL.
//!
//! Pairing follows the protocol moonlight-qt implements: the client shows a
//! 4-digit PIN that the user types into the host; both sides derive an AES
//! key from it and prove possession of their certificates' keys. The host's
//! certificate is then pinned for every HTTPS call.

use std::io;
use std::time::Duration;

use openssl::asn1::Asn1Time;
use openssl::bn::{BigNum, MsbOption};
use openssl::hash::MessageDigest;
use openssl::pkey::{PKey, Private};
use openssl::rsa::Rsa;
use openssl::sign::{Signer, Verifier};
use openssl::ssl::{SslConnector, SslMethod, SslVerifyMode};
use openssl::symm::{Cipher, Crypter, Mode};
use openssl::x509::{X509, X509NameBuilder};

use crate::hosts::{self, Host};
use crate::http::{self, HTTP_PORT, HTTPS_PORT};
use crate::xml::{self, hex, unhex};

/// Every modern client sends this fixed ID; hosts tell clients apart by cert.
const UNIQUE_ID: &str = "0123456789ABCDEF";
const DEVICE_NAME: &str = "zerodeck";
const QUICK: Duration = Duration::from_secs(10);
/// The first pairing call blocks until the user types the PIN on the host.
const PIN_WAIT: Duration = Duration::from_secs(120);

fn err(e: impl std::fmt::Display) -> io::Error {
    io::Error::other(e.to_string())
}

/// This device's client certificate and key, made on first use.
pub struct Identity {
    pub cert: X509,
    pub key: PKey<Private>,
}

impl Identity {
    pub fn for_host(store: &hosts::Store, host: &Host) -> io::Result<Identity> {
        let legacy;
        let (cert, key) = if let Some(pair) = &host.identity {
            pair
        } else {
            legacy = (
                std::fs::read(store.dir().join("client.pem"))?,
                std::fs::read(store.dir().join("client.key"))?,
            );
            &legacy
        };
        Ok(Self {
            cert: X509::from_pem(cert).map_err(err)?,
            key: PKey::private_key_from_pem(key).map_err(err)?,
        })
    }

    pub fn generate() -> io::Result<Self> {
        let key = PKey::from_rsa(Rsa::generate(2048).map_err(err)?).map_err(err)?;
        let mut name = X509NameBuilder::new().map_err(err)?;
        name.append_entry_by_text("CN", "NVIDIA GameStream Client")
            .map_err(err)?;
        let name = name.build();
        let mut b = X509::builder().map_err(err)?;
        b.set_version(2).map_err(err)?;
        let mut serial = BigNum::new().map_err(err)?;
        serial.rand(63, MsbOption::MAYBE_ZERO, false).map_err(err)?;
        let serial = serial.to_asn1_integer().map_err(err)?;
        b.set_serial_number(&serial).map_err(err)?;
        b.set_subject_name(&name).map_err(err)?;
        b.set_issuer_name(&name).map_err(err)?;
        b.set_pubkey(&key).map_err(err)?;
        let (from, until) = (
            Asn1Time::days_from_now(0).map_err(err)?,
            Asn1Time::days_from_now(20 * 365).map_err(err)?,
        );
        b.set_not_before(&from).map_err(err)?;
        b.set_not_after(&until).map_err(err)?;
        b.sign(&key, MessageDigest::sha256()).map_err(err)?;
        let cert = b.build();
        Ok(Identity { cert, key })
    }
}

fn uuid() -> String {
    let mut b = [0u8; 16];
    openssl::rand::rand_bytes(&mut b).ok();
    hex(&b)
}

fn query(path: &str, extra: &str) -> String {
    format!("/{path}?uniqueid={UNIQUE_ID}&uuid={}{extra}", uuid())
}

fn plain(address: &str, path: &str, timeout: Duration) -> io::Result<String> {
    let s = http::connect(address, HTTP_PORT, timeout)?;
    http::get(s, address, path)
}

/// An HTTPS GET with our client certificate, accepting only `pinned`.
fn tls(
    id: &Identity,
    address: &str,
    pinned: &X509,
    path: &str,
    timeout: Duration,
) -> io::Result<String> {
    let mut b = SslConnector::builder(SslMethod::tls_client()).map_err(err)?;
    b.set_certificate(&id.cert).map_err(err)?;
    b.set_private_key(&id.key).map_err(err)?;
    // Hosts use self-signed certificates: verify by pinning below instead.
    b.set_verify(SslVerifyMode::NONE);
    let connector = b.build();
    let tcp = http::connect(address, HTTPS_PORT, timeout)?;
    let mut cfg = connector.configure().map_err(err)?;
    cfg.set_verify_hostname(false);
    cfg.set_use_server_name_indication(false);
    let stream = cfg.connect(address, tcp).map_err(err)?;
    let peer = stream
        .ssl()
        .peer_certificate()
        .ok_or_else(|| err("the host sent no certificate"))?;
    if peer.to_der().map_err(err)? != pinned.to_der().map_err(err)? {
        return Err(err("the host's certificate changed; pair it again"));
    }
    http::get(stream, address, path)
}

fn ok(body: String) -> io::Result<String> {
    let (code, msg) = xml::status(&body);
    if code != 200 {
        return Err(err(if msg.is_empty() {
            format!("host answered {code}")
        } else {
            msg
        }));
    }
    Ok(body)
}

/// A fresh 4-digit PIN for the user to type on the host.
pub fn new_pin() -> String {
    let mut b = [0u8; 2];
    openssl::rand::rand_bytes(&mut b).ok();
    format!("{:04}", u16::from_le_bytes(b) % 10000)
}

fn aes(key: &[u8], mode: Mode, data: &[u8]) -> io::Result<Vec<u8>> {
    let mut c = Crypter::new(Cipher::aes_128_ecb(), mode, key, None).map_err(err)?;
    c.pad(false);
    let mut out = vec![0; data.len() + 16];
    let mut n = c.update(data, &mut out).map_err(err)?;
    n += c.finalize(&mut out[n..]).map_err(err)?;
    out.truncate(n);
    Ok(out)
}

fn sign(key: &PKey<Private>, data: &[u8]) -> io::Result<Vec<u8>> {
    let mut s = Signer::new(MessageDigest::sha256(), key).map_err(err)?;
    s.update(data).map_err(err)?;
    s.sign_to_vec().map_err(err)
}

fn random<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    openssl::rand::rand_bytes(&mut b).expect("random bytes");
    b
}

/// Pair with the host at `address` using `pin`, which the user types into
/// the host meanwhile. Returns the host to store.
pub fn pair(id: &Identity, address: &str, pin: &str) -> io::Result<Host> {
    let info = ok(plain(address, &query("serverinfo", ""), QUICK)?)?;
    let name = xml::tag(&info, "hostname").unwrap_or_else(|| address.to_string());
    let base = format!("&devicename={DEVICE_NAME}&updateState=1");
    let pair_call = |extra: &str, timeout| -> io::Result<String> {
        let body = ok(plain(
            address,
            &query("pair", &format!("{base}{extra}")),
            timeout,
        )?)?;
        if xml::tag(&body, "paired").as_deref() != Some("1") {
            Err(err("pairing failed; check the PIN"))
        } else {
            Ok(body)
        }
    };
    let unpair = || {
        let _ = plain(address, &query("unpair", ""), QUICK);
    };

    // 1. Our certificate and a salt; the host shows a PIN prompt and replies
    //    with its certificate once the user has typed the PIN there.
    let salt: [u8; 16] = random();
    let cert_pem = id.cert.to_pem().map_err(err)?;
    let body = pair_call(
        &format!(
            "&phrase=getservercert&salt={}&clientcert={}",
            hex(&salt),
            hex(&cert_pem)
        ),
        PIN_WAIT,
    )?;
    let server_pem = xml::tag(&body, "plaincert")
        .and_then(|h| unhex(&h))
        .ok_or_else(|| {
            unpair();
            err("the host is already pairing with another client")
        })?;
    let server_cert = X509::from_pem(&server_pem).map_err(err)?;
    let key = openssl::sha::sha256(&[salt.as_slice(), pin.as_bytes()].concat())[..16].to_vec();

    // 2. Challenge the host.
    let challenge: [u8; 16] = random();
    let body = pair_call(
        &format!(
            "&clientchallenge={}",
            hex(&aes(&key, Mode::Encrypt, &challenge)?)
        ),
        QUICK,
    )?;
    let response = xml::tag(&body, "challengeresponse")
        .and_then(|h| unhex(&h))
        .ok_or_else(|| err("bad challenge response"))?;
    let response = aes(&key, Mode::Decrypt, &response)?;
    if response.len() < 48 {
        unpair();
        return Err(err("short challenge response"));
    }
    let (server_hash, server_challenge) = (&response[..32], &response[32..48]);

    // 3. Answer the host's challenge.
    let client_secret: [u8; 16] = random();
    let our_sig = id.cert.signature().as_slice().to_vec();
    let answer = openssl::sha::sha256(&[server_challenge, &our_sig, &client_secret].concat());
    let body = pair_call(
        &format!(
            "&serverchallengeresp={}",
            hex(&aes(&key, Mode::Encrypt, &answer)?)
        ),
        QUICK,
    )?;
    let secret = xml::tag(&body, "pairingsecret")
        .and_then(|h| unhex(&h))
        .ok_or_else(|| err("bad pairing secret"))?;
    if secret.len() < 17 {
        unpair();
        return Err(err("short pairing secret"));
    }
    let (server_secret, server_sig) = secret.split_at(16);

    // 4. The host must hold its certificate's key, and must have known the PIN.
    let server_key = server_cert.public_key().map_err(err)?;
    let mut v = Verifier::new(MessageDigest::sha256(), &server_key).map_err(err)?;
    v.update(server_secret).map_err(err)?;
    if !v.verify(server_sig).map_err(err)? {
        unpair();
        return Err(err("the host's pairing signature is invalid (MITM?)"));
    }
    let expect = openssl::sha::sha256(
        &[
            challenge.as_slice(),
            server_cert.signature().as_slice(),
            server_secret,
        ]
        .concat(),
    );
    if expect.as_slice() != server_hash {
        unpair();
        return Err(err("wrong PIN"));
    }

    // 5. Prove our key, then confirm over HTTPS with the pinned certificate.
    let mut ours = client_secret.to_vec();
    ours.extend(sign(&id.key, &client_secret)?);
    pair_call(&format!("&clientpairingsecret={}", hex(&ours)), QUICK)?;
    let body = ok(tls(
        id,
        address,
        &server_cert,
        &query("pair", &format!("{base}&phrase=pairchallenge")),
        QUICK,
    )?)?;
    if xml::tag(&body, "paired").as_deref() != Some("1") {
        unpair();
        return Err(err("the host did not confirm pairing"));
    }
    Ok(Host {
        address: address.to_string(),
        name,
        cert: server_pem,
        identity: Some((
            id.cert.to_pem().map_err(err)?,
            id.key.private_key_to_pem_pkcs8().map_err(err)?,
        )),
    })
}

/// A paired host, ready for HTTPS calls.
pub struct Client<'a> {
    pub id: &'a Identity,
    pub host: &'a Host,
    cert: X509,
}

#[derive(Debug, Clone)]
pub struct ServerInfo {
    pub app_version: String,
    pub gfe_version: String,
    pub codec_support: i32,
    /// The app running now, if any (resume instead of launch).
    pub current_game: u32,
    pub paired: bool,
}

impl<'a> Client<'a> {
    pub fn new(id: &'a Identity, host: &'a Host) -> io::Result<Client<'a>> {
        Ok(Client {
            id,
            host,
            cert: X509::from_pem(&host.cert).map_err(err)?,
        })
    }

    fn call(&self, path: &str, extra: &str) -> io::Result<String> {
        ok(tls(
            self.id,
            &self.host.address,
            &self.cert,
            &query(path, extra),
            QUICK,
        )?)
    }

    pub fn server_info(&self) -> io::Result<ServerInfo> {
        let body = self.call("serverinfo", "")?;
        let get = |t| xml::tag(&body, t).unwrap_or_default();
        Ok(ServerInfo {
            app_version: get("appversion"),
            gfe_version: get("GfeVersion"),
            codec_support: get("ServerCodecModeSupport").parse().unwrap_or(0),
            current_game: get("currentgame").parse().unwrap_or(0),
            paired: get("PairStatus") == "1",
        })
    }

    pub fn apps(&self) -> io::Result<Vec<(String, u32)>> {
        Ok(xml::apps(&self.call("applist", "")?))
    }

    /// Launch (or, if `resume`, rejoin) `app` at `width`x`height`@`fps`.
    /// `ri_key`/`ri_key_id` encrypt input; returns the RTSP session URL.
    pub fn launch(
        &self,
        app: u32,
        mode: (i32, i32, i32, i32),
        prefs: &crate::settings::Preferences,
        ri_key: &[u8; 16],
        ri_key_id: i32,
        resume: bool,
    ) -> io::Result<String> {
        let (width, height, fps, bitrate) = mode;
        let sops = u8::from(prefs.get("sops") == "on");
        let host_audio = u8::from(prefs.get("audio") == "host");
        let extra = format!(
            "&appid={app}&mode={width}x{height}x{fps}&additionalStates=1&bitrate={bitrate}&sops={sops}&rikey={}&rikeyid={ri_key_id}\
             &localAudioPlayMode={host_audio}&surroundAudioInfo={}&remoteControllersBitmap=0&gcmap=0&gcpersist=0{}",
            hex(ri_key),
            (0x3 << 16) | 2,
            launch_extra(),
        );
        let body = self.call(if resume { "resume" } else { "launch" }, &extra)?;
        if xml::tag(&body, if resume { "resume" } else { "gamesession" }).as_deref() == Some("0") {
            return Err(err("the host refused to start the stream"));
        }
        Ok(xml::tag(&body, "sessionUrl0").unwrap_or_default())
    }

    /// Quit the running app on the host.
    pub fn quit(&self) -> io::Result<()> {
        self.call("cancel", "").map(drop)
    }
}

fn launch_extra() -> String {
    let p = unsafe { moonlight_sys::LiGetLaunchUrlQueryParameters() };
    if p.is_null() {
        return String::new();
    }
    unsafe { std::ffi::CStr::from_ptr(p) }
        .to_string_lossy()
        .into_owned()
}
