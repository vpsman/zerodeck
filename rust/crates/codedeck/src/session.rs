//! A live connection to one server, run on its own thread.
//!
//! The thread keeps the WebSocket open, reconnects with backoff, re-sends the
//! open subscriptions after a reconnect (each starts again with a snapshot),
//! answers the server's flow control, and keeps the link alive with pings.
//! Callers talk to it through [`Session`] and read [`Event`]s from a channel.

use crate::ssh::Tunnel;
use std::collections::{BTreeMap, HashMap};
use std::io;
use std::net::TcpStream;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::time::{Duration, Instant};

use serde_json::Value;
use tungstenite::{Message, WebSocket};

use crate::auth::{self, Host};
use crate::wire::{self, FromServer, RpcError};

const PING_EVERY: Duration = Duration::from_secs(5);
/// No frame at all for this long means the link is dead.
const SILENCE_LIMIT: Duration = Duration::from_secs(16);
const BACKOFF_MIN: Duration = Duration::from_secs(1);
const BACKOFF_MAX: Duration = Duration::from_secs(30);

pub type Id = u64;
/// Called from the network thread whenever new events are queued.
pub type Waker = Arc<dyn Fn() + Send + Sync>;

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Connected,
    /// The link dropped or couldn't be opened; the session retries by itself
    /// unless `paired` is false (the server refused this device).
    Disconnected {
        reason: String,
        paired: bool,
    },
    /// One value from a subscription's stream.
    Item {
        sub: Id,
        value: Value,
    },
    /// The server ended a subscription with an error. It is not retried.
    SubscriptionFailed {
        sub: Id,
        error: RpcError,
    },
    Reply {
        call: Id,
        result: Result<Value, RpcError>,
    },
}

enum Cmd {
    Subscribe(Id, String, Value),
    Unsubscribe(Id),
    Call(Id, String, Value),
    Shutdown,
}

pub struct Session {
    tx: Sender<Cmd>,
    wake: OwnedFd,
    next: AtomicU64,
    voice_host: Arc<std::sync::Mutex<Option<Host>>>,
}

impl Session {
    pub fn start(host: Host, waker: Waker) -> io::Result<(Session, Receiver<Event>)> {
        let (read_end, write_end) = pipe()?;
        let (tx, rx) = mpsc::channel();
        let (events_tx, events) = mpsc::channel();
        let managed = host.url.strip_prefix("env:").map(std::path::PathBuf::from);
        let voice_host = Arc::new(std::sync::Mutex::new(None));
        let net = Net {
            voice_host: voice_host.clone(),
            managed,
            tunnel: None,
            host,
            cmds: rx,
            wake: read_end,
            events: events_tx,
            waker,
            subs: BTreeMap::new(),
            quit: false,
        };
        std::thread::Builder::new()
            .name("codedeck-net".into())
            .spawn(move || net.run())?;
        Ok((
            Session {
                tx,
                wake: write_end,
                voice_host,
                next: AtomicU64::new(1),
            },
            events,
        ))
    }

    /// Opens a stream (`orchestration.subscribeShell`, `subscribeThread`, ...).
    pub fn subscribe(&self, method: &str, payload: Value) -> Id {
        let id = self.id();
        self.send(Cmd::Subscribe(id, method.into(), payload));
        id
    }

    pub fn unsubscribe(&self, sub: Id) {
        self.send(Cmd::Unsubscribe(sub));
    }

    /// A one-shot request; its answer arrives as [`Event::Reply`].
    pub fn call(&self, method: &str, payload: Value) -> Id {
        let id = self.id();
        self.send(Cmd::Call(id, method.into(), payload));
        id
    }

    pub fn voice_host(&self) -> Option<Host> {
        self.voice_host.lock().ok()?.clone()
    }

    fn id(&self) -> Id {
        self.next.fetch_add(1, Ordering::Relaxed)
    }

    fn send(&self, cmd: Cmd) {
        if self.tx.send(cmd).is_ok() {
            let _ = poke(self.wake.as_raw_fd());
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.send(Cmd::Shutdown);
    }
}

enum Pending {
    Sub(Id),
    Call(Id, Instant),
}

enum Ended {
    Quit,
    Lost(String),
}

struct Net {
    voice_host: Arc<std::sync::Mutex<Option<Host>>>,
    managed: Option<std::path::PathBuf>,
    tunnel: Option<Tunnel>,
    host: Host,
    cmds: Receiver<Cmd>,
    wake: OwnedFd,
    events: Sender<Event>,
    waker: Waker,
    /// Subscriptions to (re)open on every connection.
    subs: BTreeMap<Id, (String, Value)>,
    quit: bool,
}

impl Net {
    fn run(mut self) {
        let mut backoff = BACKOFF_MIN;
        while !self.quit {
            match self.connect() {
                Ok(ws) => {
                    backoff = BACKOFF_MIN;
                    *self.voice_host.lock().unwrap() = Some(self.host.clone());
                    self.emit(Event::Connected);
                    match self.serve(ws) {
                        Ended::Quit => return,
                        Ended::Lost(reason) => self.emit(Event::Disconnected {
                            reason,
                            paired: true,
                        }),
                    }
                }
                Err(e) => {
                    let paired = e.kind() != io::ErrorKind::PermissionDenied;
                    self.emit(Event::Disconnected {
                        reason: e.to_string(),
                        paired,
                    });
                    if !paired {
                        backoff = BACKOFF_MAX;
                    }
                }
            }
            *self.voice_host.lock().unwrap() = None;
            self.tunnel = None;
            self.wait_offline(backoff);
            backoff = (backoff * 2).min(BACKOFF_MAX);
        }
    }

    fn emit(&self, e: Event) {
        if self.events.send(e).is_ok() {
            (self.waker)();
        }
    }

    fn connect(&mut self) -> io::Result<WebSocket<TcpStream>> {
        if let Some(path) = &self.managed {
            let tunnel = Tunnel::open(path)?;
            self.host = tunnel.credentials(None)?;
            self.tunnel = Some(tunnel);
        }
        let ticket = match auth::websocket_ticket(&self.host) {
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied && self.tunnel.is_some() => {
                self.host = self
                    .tunnel
                    .as_ref()
                    .unwrap()
                    .credentials(Some(&self.host.token))?;
                auth::websocket_ticket(&self.host)?
            }
            other => other?,
        };
        let base = self.host.base()?;
        let url = format!(
            "ws://{}{}/ws?orchestrationProtocol={}&wsTicket={}",
            base.authority(),
            base.prefix,
            wire::PROTOCOL_VERSION,
            crate::http::url_encode(&ticket)
        );
        let stream = base.connect()?;
        stream.set_read_timeout(Some(crate::http::TIMEOUT))?;
        let (ws, _) = tungstenite::client::client(url.as_str(), stream).map_err(|e| match e {
            tungstenite::HandshakeError::Failure(e) => {
                io::Error::other(format!("WebSocket refused: {e}"))
            }
            tungstenite::HandshakeError::Interrupted(_) => {
                io::Error::other("WebSocket handshake interrupted")
            }
        })?;
        ws.get_ref().set_nonblocking(true)?;
        Ok(ws)
    }

    /// While offline: calls fail at once, subscriptions wait for the link.
    fn wait_offline(&mut self, dur: Duration) {
        let until = Instant::now() + dur;
        loop {
            self.drain_wake();
            loop {
                match self.cmds.try_recv() {
                    Ok(Cmd::Subscribe(id, m, p)) => {
                        self.subs.insert(id, (m, p));
                    }
                    Ok(Cmd::Unsubscribe(id)) => {
                        self.subs.remove(&id);
                    }
                    Ok(Cmd::Call(id, ..)) => self.emit(Event::Reply {
                        call: id,
                        result: Err(RpcError::local("not connected")),
                    }),
                    Ok(Cmd::Shutdown) | Err(TryRecvError::Disconnected) => {
                        self.quit = true;
                        return;
                    }
                    Err(TryRecvError::Empty) => break,
                }
            }
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return;
            }
            poll(&[(self.wake.as_raw_fd(), libc::POLLIN)], left);
        }
    }

    fn drain_wake(&self) {
        let mut buf = [0u8; 64];
        while unsafe { libc::read(self.wake.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len()) } > 0 {
        }
    }

    fn serve(&mut self, mut ws: WebSocket<TcpStream>) -> Ended {
        let mut pending: HashMap<String, Pending> = HashMap::new();
        let mut next_wire = 0u64;
        let mut wire_id = || {
            next_wire += 1;
            next_wire.to_string()
        };
        let mut out: Vec<String> = Vec::new();
        for (&id, (method, payload)) in &self.subs {
            let w = wire_id();
            out.push(wire::request(&w, method, payload));
            pending.insert(w, Pending::Sub(id));
        }
        let mut last_heard = Instant::now();
        let mut next_ping = Instant::now() + PING_EVERY;
        let mut sent = false;
        loop {
            self.drain_wake();
            loop {
                match self.cmds.try_recv() {
                    Ok(Cmd::Subscribe(id, method, payload)) => {
                        let w = wire_id();
                        out.push(wire::request(&w, &method, &payload));
                        pending.insert(w, Pending::Sub(id));
                        self.subs.insert(id, (method, payload));
                    }
                    Ok(Cmd::Unsubscribe(id)) => {
                        self.subs.remove(&id);
                        let w = pending
                            .iter()
                            .find(|(_, p)| matches!(p, Pending::Sub(s) if *s == id))
                            .map(|(w, _)| w.clone());
                        if let Some(w) = w {
                            pending.remove(&w);
                            out.push(wire::interrupt(&w));
                        }
                    }
                    Ok(Cmd::Call(id, method, payload)) => {
                        let w = wire_id();
                        out.push(wire::request(&w, &method, &payload));
                        pending.insert(w, Pending::Call(id, Instant::now()));
                    }
                    Ok(Cmd::Shutdown) | Err(TryRecvError::Disconnected) => {
                        let _ = ws.close(None);
                        let _ = ws.flush();
                        return Ended::Quit;
                    }
                    Err(TryRecvError::Empty) => break,
                }
            }

            loop {
                match ws.read() {
                    Ok(Message::Text(text)) => {
                        last_heard = Instant::now();
                        let msgs = match wire::decode(text.as_str()) {
                            Ok(m) => m,
                            Err(e) => {
                                return Ended::Lost(format!("unreadable message from server: {e}"));
                            }
                        };
                        for m in msgs {
                            match m {
                                FromServer::Chunk { request_id, values } => {
                                    if let Some(Pending::Sub(sub)) = pending.get(&request_id) {
                                        for value in values {
                                            sent |= self
                                                .events
                                                .send(Event::Item { sub: *sub, value })
                                                .is_ok();
                                        }
                                    }
                                    out.push(wire::ack(&request_id));
                                }
                                FromServer::Exit { request_id, result } => match pending
                                    .remove(&request_id)
                                {
                                    Some(Pending::Call(call, _)) => {
                                        sent |=
                                            self.events.send(Event::Reply { call, result }).is_ok();
                                    }
                                    Some(Pending::Sub(sub)) => {
                                        self.subs.remove(&sub);
                                        if let Err(error) = result {
                                            sent |= self
                                                .events
                                                .send(Event::SubscriptionFailed { sub, error })
                                                .is_ok();
                                        }
                                    }
                                    None => {}
                                },
                                FromServer::Ping => out.push(wire::pong()),
                                FromServer::Defect(why) => {
                                    return Ended::Lost(format!("server error: {why}"));
                                }
                                FromServer::Pong | FromServer::Unknown(_) => {}
                            }
                        }
                    }
                    Ok(Message::Close(_)) => {
                        return Ended::Lost("the server closed the connection".into());
                    }
                    Ok(_) => last_heard = Instant::now(),
                    Err(tungstenite::Error::Io(e)) if e.kind() == io::ErrorKind::WouldBlock => {
                        break;
                    }
                    Err(e) => return Ended::Lost(lost(e)),
                }
            }

            let now = Instant::now();
            if self.managed.is_some() && self.host.expires <= auth::now() + 7 * 86400 {
                return Ended::Lost("refreshing session".into());
            }
            pending.retain(|_, request| {
                if let Pending::Call(call, start) = request
                    && now.duration_since(*start) > Duration::from_secs(30)
                {
                    self.emit(Event::Reply {
                        call: *call,
                        result: Err(RpcError::local("request timed out; check before retrying")),
                    });
                    return false;
                }
                true
            });
            if now >= next_ping {
                if now.duration_since(last_heard) > SILENCE_LIMIT {
                    return Ended::Lost("the server stopped answering".into());
                }
                out.push(wire::ping());
                next_ping = now + PING_EVERY;
            }

            for text in out.drain(..) {
                match ws.write(Message::text(text)) {
                    Ok(()) => {}
                    // Queued; flushed below or when the socket drains.
                    Err(tungstenite::Error::Io(e)) if e.kind() == io::ErrorKind::WouldBlock => {}
                    Err(e) => return Ended::Lost(lost(e)),
                }
            }
            let want_write = match ws.flush() {
                Ok(()) => false,
                Err(tungstenite::Error::Io(e)) if e.kind() == io::ErrorKind::WouldBlock => true,
                Err(e) => return Ended::Lost(lost(e)),
            };

            if std::mem::take(&mut sent) {
                (self.waker)();
            }

            let sock = ws.get_ref().as_raw_fd();
            let sock_events = if want_write {
                libc::POLLIN | libc::POLLOUT
            } else {
                libc::POLLIN
            };
            let timeout = next_ping.saturating_duration_since(Instant::now());
            poll(
                &[(sock, sock_events), (self.wake.as_raw_fd(), libc::POLLIN)],
                timeout,
            );
        }
    }
}

fn lost(e: tungstenite::Error) -> String {
    match e {
        tungstenite::Error::ConnectionClosed | tungstenite::Error::AlreadyClosed => {
            "the connection closed".into()
        }
        tungstenite::Error::Io(e) => format!("connection lost: {e}"),
        e => format!("connection lost: {e}"),
    }
}

fn pipe() -> io::Result<(OwnedFd, OwnedFd)> {
    let mut fds = [0; 2];
    if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_NONBLOCK | libc::O_CLOEXEC) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) })
}

fn poke(fd: RawFd) -> isize {
    unsafe { libc::write(fd, [1u8].as_ptr().cast(), 1) }
}

fn poll(fds: &[(RawFd, i16)], timeout: Duration) {
    let mut pfds: Vec<libc::pollfd> = fds
        .iter()
        .map(|&(fd, events)| libc::pollfd {
            fd,
            events,
            revents: 0,
        })
        .collect();
    let ms = timeout.as_millis().min(i32::MAX as u128) as i32;
    unsafe { libc::poll(pfds.as_mut_ptr(), pfds.len() as libc::nfds_t, ms) };
}
