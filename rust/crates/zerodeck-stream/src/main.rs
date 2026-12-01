//! `zerodeck-stream`: pair with Moonlight hosts and (soon) stream from them.

use std::process::ExitCode;

#[cfg_attr(not(target_arch = "aarch64"), allow(dead_code))]
const USAGE: &str = "usage: zerodeck-stream COMMAND
  pair ADDRESS        pair with a host (shows a PIN to type there)
  hosts               list paired hosts
  forget ADDRESS      drop a paired host
  status ADDRESS [NEW]  check the saved pairing at this address or NEW
  apps ADDRESS        list a host's apps
  info ADDRESS        a host's server info
  quit ADDRESS        quit the app running on a host
  stream ADDRESS [APP] [--size auto|WxH] [--fps auto|30|60]
                      [--bitrate auto|500..20000] [--audio device|host|mute]
                      [--sops on|off] [--mouse relative|absolute]
                      [--swap-alt-meta on|off] [--stats on|off]
                      stream an app (default: the host's Desktop, or the
                      app already running); Ctrl+Alt+Shift+Q ends it";

#[cfg(target_arch = "aarch64")]
mod stream_route;

fn main() -> ExitCode {
    match run(std::env::args().skip(1).collect()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("zerodeck-stream: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(not(target_arch = "aarch64"))]
fn run(_args: Vec<String>) -> Result<(), String> {
    Err("streaming is only built for the device".into())
}

#[cfg(target_arch = "aarch64")]
fn run(args: Vec<String>) -> Result<(), String> {
    use zerodeck_stream::gamestream::{self, Client, Identity};
    use zerodeck_stream::hosts::{self, Store};

    let store = Store::new(hosts::dir());
    let s = |e: std::io::Error| e.to_string();
    let find = |address: &str| -> Result<hosts::Host, String> {
        let hosts = store.load().map_err(s)?;
        hosts
            .iter()
            .find(|h| h.address == address)
            .or_else(|| hosts.iter().find(|h| h.name == address))
            .cloned()
            .ok_or_else(|| format!("{address} is not paired; run `zerodeck-stream pair {address}`"))
    };
    match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["pair", address] | ["pair", address, _] => {
            let id = Identity::generate().map_err(s)?;
            let pin = args.get(2).cloned().unwrap_or_else(gamestream::new_pin);
            if pin.len() != 4 || !pin.bytes().all(|c| c.is_ascii_digit()) {
                return Err("expected four digits".into());
            }
            println!("Enter PIN {pin} on the host ({address}); waiting up to 2 minutes...");
            let host = gamestream::pair(&id, address, &pin).map_err(s)?;
            store.add(&host).map_err(s)?;
            println!("paired with {} ({})", host.name, host.address);
            Ok(())
        }
        ["hosts"] => {
            for h in store.load().map_err(s)? {
                println!("{}\t{}", h.address, h.name);
            }
            Ok(())
        }
        ["forget", address] => store.remove(&find(address)?.address).map_err(s),
        ["apps", address] => {
            let host = find(address)?;
            let id = Identity::for_host(&store, &host).map_err(s)?;
            for (title, app) in Client::new(&id, &host).map_err(s)?.apps().map_err(s)? {
                println!("{app}\t{title}");
            }
            Ok(())
        }
        ["status", address] | ["status", address, _] => {
            let mut host = find(address)?;
            if let Some(candidate) = args.get(2) {
                host.address.clone_from(candidate);
            }
            let id = Identity::for_host(&store, &host).map_err(s)?;
            println!(
                "{}",
                Client::new(&id, &host)
                    .map_err(s)?
                    .server_info()
                    .map_err(s)?
                    .current_game
            );
            Ok(())
        }
        ["info", address] => {
            let host = find(address)?;
            let id = Identity::for_host(&store, &host).map_err(s)?;
            println!(
                "{:#?}",
                Client::new(&id, &host)
                    .map_err(s)?
                    .server_info()
                    .map_err(s)?
            );
            Ok(())
        }
        ["stream", address, rest @ ..] => stream(&store, &find(address)?, rest),
        ["quit", address] => {
            let host = find(address)?;
            let id = Identity::for_host(&store, &host).map_err(s)?;
            Client::new(&id, &host).map_err(s)?.quit().map_err(s)
        }
        _ => Err(USAGE.into()),
    }
}

#[cfg(target_arch = "aarch64")]
fn stream(
    store: &zerodeck_stream::hosts::Store,
    host: &zerodeck_stream::hosts::Host,
    args: &[&str],
) -> Result<(), String> {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use zerodeck_stream::gamestream::{Client, Identity};
    use zerodeck_stream::stream::{self, Config, Event};

    let s = |e: std::io::Error| e.to_string();
    use std::{
        io::Read,
        os::{fd::AsRawFd, unix::net::UnixStream},
        time::Duration,
    };
    use zerodeck_stream::video::{Decoder, display_mode};
    let signal = ui::console::shutdown_fd().map_err(s)?;
    let _foreground;
    let _vt;
    if desk_lock::pending().map_err(s)? {
        return Err("unlock the desk before streaming".into());
    }
    match UnixStream::connect(desk_lock::FOREGROUND_SOCKET) {
        Ok(mut conn) => {
            conn.set_read_timeout(Some(Duration::from_secs(5)))
                .map_err(s)?;
            let mut ack = [0];
            conn.read_exact(&mut ack).map_err(s)?;
            _foreground = Some(conn);
        }
        Err(e)
            if matches!(
                e.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
            ) =>
        {
            if std::path::Path::new("/run/zerodeck-desk.kbmode").exists() {
                return Err(
                    "the desk has no foreground socket; update the desk before streaming".into(),
                );
            }
            _vt = ui::console::StreamVt::acquire().map_err(s)?;
        }
        Err(e) => return Err(s(e)),
    }
    let mut prefs = zerodeck_stream::settings::Preferences::load().map_err(s)?;
    let mut app_name = None;
    let mut it = args.iter().copied();
    while let Some(arg) = it.next() {
        if let Some(key) = arg.strip_prefix("--") {
            prefs.set(key, it.next().ok_or(USAGE)?)?;
        } else if app_name.is_none() && !arg.starts_with('-') {
            app_name = Some(arg);
        } else {
            return Err(USAGE.into());
        }
    }
    let (width, height, fps, bitrate) = prefs.mode(
        if prefs.get("size") == "auto" || prefs.get("fps") == "auto" {
            display_mode().map_err(s)?
        } else {
            (1280, 680, 30)
        },
    );
    let absolute = prefs.get("mouse") == "absolute";
    let swap = prefs.get("swap-alt-meta") == "on";
    let stats = prefs.get("stats") == "on";
    let _route = stream_route::Guard::open().map_err(s)?;
    let connect = || -> Result<_, String> {
        let id = Identity::for_host(store, host).map_err(s)?;
        let client = Client::new(&id, host).map_err(s)?;
        let info = client.server_info().map_err(s)?;
        let apps = client.apps().map_err(s)?;
        let want = app_name.unwrap_or("Desktop");
        let app = apps
            .iter()
            .find(|(t, _)| t.eq_ignore_ascii_case(want))
            .or_else(|| (app_name.is_none()).then(|| apps.first()).flatten())
            .map(|(_, id)| *id)
            .ok_or_else(|| format!("{} has no app called {want}", host.name))?;
        let mut ri_key = [0u8; 16];
        openssl::rand::rand_bytes(&mut ri_key).map_err(|e| e.to_string())?;
        let mut key_id = [0u8; 4];
        openssl::rand::rand_bytes(&mut key_id).map_err(|e| e.to_string())?;
        let ri_key_id = i32::from_be_bytes(key_id);
        let resume = info.current_game != 0;
        let rtsp_url = client
            .launch(
                if resume { info.current_game } else { app },
                (width, height, fps, bitrate),
                &prefs,
                &ri_key,
                ri_key_id,
                resume,
            )
            .map_err(s)?;
        eprintln!(
            "{} {} at {width}x{height}@{fps}",
            if resume { "resuming" } else { "launching" },
            want
        );
        eprintln!(
            "target {bitrate} kbps, audio {}, optimize games {}",
            prefs.get("audio"),
            prefs.get("sops")
        );
        let cfg = Config {
            address: host.address.clone(),
            app_version: info.app_version,
            gfe_version: info.gfe_version,
            codec_support: info.codec_support,
            rtsp_url,
            width,
            height,
            fps,
            bitrate,
            device_audio: prefs.get("audio") == "device",
            ri_key,
            ri_key_id,
        };
        stream::start(&cfg, Box::new(Decoder::new(stats, host.name.clone())))
    };
    struct Session<F> {
        connect: F,
        events: std::sync::mpsc::Receiver<Event>,
    }
    impl<F: Fn() -> Result<std::sync::mpsc::Receiver<Event>, String>> desk_lock::HdmiClient
        for Session<F>
    {
        fn suspend(&mut self) -> std::io::Result<()> {
            stream::stop();
            Ok(())
        }
        fn resume(&mut self, _: Option<(u16, u16, u32)>) -> std::io::Result<()> {
            self.events = (self.connect)().map_err(std::io::Error::other)?;
            Ok(())
        }
    }
    let mut session = Session {
        events: connect()?,
        connect,
    };
    loop {
        let stop = Arc::new(AtomicBool::new(false));
        let settings = ui::device::Settings::load();
        let input_settings = settings.clone();
        let input = {
            let stop = stop.clone();
            std::thread::spawn(move || {
                zerodeck_stream::input::forward(
                    stop,
                    input_settings,
                    absolute,
                    swap,
                    (width, height),
                )
            })
        };
        let mut microphone = None;
        let result = loop {
            let mut fd = libc::pollfd {
                fd: signal.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            if unsafe { libc::poll(&mut fd, 1, 0) } > 0 {
                break Ok(());
            }
            match session
                .events
                .recv_timeout(std::time::Duration::from_millis(200))
            {
                Ok(Event::Ended(r)) => break r,
                Ok(Event::Started) => {
                    eprintln!("streaming; Ctrl+Alt+Shift+Q ends it");
                    match zerodeck_stream::vban::Config::load()
                        .and_then(|c| c.start(Some(&host.address)))
                    {
                        Ok(sender) => microphone = sender,
                        Err(e) => eprintln!("VBAN: {e}"),
                    }
                }
                Ok(Event::Poor(p)) => eprintln!("connection {}", if p { "poor" } else { "ok" }),
                Ok(Event::Stage(_)) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) if input.is_finished() => {
                    break Ok(());
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(_) => break Ok(()),
            }
        };
        drop(microphone);
        stop.store(true, Ordering::Relaxed);
        let lock = input.join().map_err(|_| "input thread stopped")?;
        if let Some((asleep, last)) = lock {
            let mut keyboard = input::Keyboard::open().map_err(s)?;
            let mut lcd = linux_display::Lcd::open().map_err(s)?;
            if desk_lock::run(
                &signal,
                &mut keyboard,
                &mut lcd,
                &settings,
                asleep,
                last,
                Some(&mut session),
            )
            .map_err(s)?
            {
                continue;
            }
            return Ok(());
        }
        stream::stop();
        return result;
    }
}
