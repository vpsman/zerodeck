use super::*;
use serde_json::json;
use std::{
    io::Read,
    os::fd::AsRawFd,
    process::{Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tungstenite::{Message, WebSocket};
type Socket = WebSocket<std::net::TcpStream>;
pub(super) enum Update {
    Preview(String),
    End(io::Result<String>),
}
pub(super) struct Recording {
    stop: Arc<AtomicBool>,
    pub updates: Receiver<Update>,
}
impl Recording {
    pub fn start(host: Host, wake: Waker) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let released = stop.clone();
        let (tx, updates) = mpsc::channel();
        std::thread::spawn(move || {
            let (audio, rx) = mpsc::sync_channel(160);
            let done = released.clone();
            let mic = std::thread::spawn(move || capture(done, audio));
            let result = stream(&host, rx, |s| {
                let _ = tx.send(Update::Preview(s));
                wake();
            });
            released.store(true, Ordering::Release);
            let mic = mic
                .join()
                .unwrap_or_else(|_| Err(io::Error::other("Microphone stopped")));
            let _ = tx.send(Update::End(mic.and(result)));
            wake();
        });
        Self { stop, updates }
    }
    pub fn finish(&self) {
        self.stop.store(true, Ordering::Release);
    }
}
impl Drop for Recording {
    fn drop(&mut self) {
        self.finish();
    }
}
fn capture(stop: Arc<AtomicBool>, audio: mpsc::SyncSender<Vec<u8>>) -> io::Result<()> {
    let mut mic = Command::new("arecord")
        .args([
            "-q", "-D", "default", "-t", "raw", "-f", "S16_LE", "-r", "16000", "-c", "1",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| io::Error::other(format!("Microphone: {e}")))?;
    let mut pipe = mic.stdout.take().unwrap();
    let result = (|| {
        let mut buf = [0u8; 8193];
        let mut carry = 0;
        while !stop.load(Ordering::Acquire) {
            let mut fd = libc::pollfd {
                fd: pipe.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            if unsafe { libc::poll(&mut fd, 1, 50) } < 0 {
                return Err(io::Error::last_os_error());
            }
            if fd.revents == 0 {
                continue;
            }
            let n = pipe.read(&mut buf[carry..])?;
            if n == 0 {
                return Err(io::Error::other("Cannot capture from default microphone"));
            }
            let len = carry + n;
            let pcm = buf[..len]
                .as_chunks::<2>()
                .0
                .iter()
                .flat_map(|p| (i16::from_le_bytes([p[0], p[1]]) as f32 / 32768.0).to_le_bytes())
                .collect();
            match audio.try_send(pcm) {
                Ok(()) => {}
                Err(mpsc::TrySendError::Disconnected(_)) => break,
                Err(mpsc::TrySendError::Full(_)) => {
                    return Err(io::Error::other("Speech server cannot keep up"));
                }
            }
            carry = len % 2;
            if carry > 0 {
                buf[0] = buf[len - 1];
            }
        }
        Ok(())
    })();
    let _ = mic.kill();
    let _ = mic.wait();
    result
}
fn stream(
    host: &Host,
    audio: Receiver<Vec<u8>>,
    mut preview: impl FnMut(String),
) -> io::Result<String> {
    let status = codedeck::auth::voice_status(host)?;
    if status["supported"] == false {
        return Err(io::Error::other(
            status["reason"]
                .as_str()
                .unwrap_or("Speech unavailable on this server")
                .to_owned(),
        ));
    }
    if status["state"] == "missing-model" {
        return Err(io::Error::other(
            "No transcription model installed on this environment",
        ));
    }
    let ticket = codedeck::auth::media_ticket(host)?;
    let base = host.base()?;
    let url = format!(
        "ws://{}{}/ws/voice?wsTicket={}",
        base.authority(),
        base.prefix,
        codedeck::http::url_encode(&ticket)
    );
    let tcp = base.connect()?;
    tcp.set_read_timeout(Some(Duration::from_secs(35)))?;
    tcp.set_write_timeout(Some(Duration::from_secs(8)))?;
    let (mut ws, _) = tungstenite::client(url.as_str(), tcp)
        .map_err(|_| io::Error::other("Voice connection refused"))?;
    ws.send(Message::text(json!({"type":"start","options":{"speechLanguage":"auto","speechTranslateToEnglish":false,"speechCustomWords":[],"speechRemoveFillerWords":true,"speechSilenceFiltering":true}}).to_string())).map_err(io::Error::other)?;
    receive(&mut ws, "ready")?;
    let mut revision = None;
    for chunk in audio {
        ws.send(Message::binary(chunk)).map_err(io::Error::other)?;
        let update = receive(&mut ws, "update")?;
        if let Some(r) = update["revision"].as_i64()
            && revision.is_none_or(|old| r > old)
        {
            revision = Some(r);
            let text = &update["text"];
            preview(format!(
                "{}{}",
                text["committed"].as_str().unwrap_or(""),
                text["tentative"].as_str().unwrap_or("")
            ));
        }
    }
    ws.send(Message::text(r#"{"type":"finish"}"#))
        .map_err(io::Error::other)?;
    receive(&mut ws, "finished")?["text"]
        .as_str()
        .map(String::from)
        .ok_or_else(|| io::Error::other("Missing transcript"))
}
fn receive(ws: &mut Socket, expected: &str) -> io::Result<Value> {
    loop {
        match ws
            .read()
            .map_err(|_| io::Error::other("Voice connection lost or timed out"))?
        {
            Message::Text(raw) => {
                let v: Value = serde_json::from_str(&raw)?;
                if v["type"] == expected {
                    return Ok(v);
                }
                return Err(io::Error::other(
                    v["message"]
                        .as_str()
                        .unwrap_or("Unexpected speech response"),
                ));
            }
            Message::Ping(_) => ws.flush().map_err(io::Error::other)?,
            Message::Pong(_) => {}
            _ => return Err(io::Error::other("Voice connection closed")),
        }
    }
}
