mod apps;
mod bluetooth;
mod diagnostic;
mod ip_settings;
mod linux;
mod media;
mod moonlight;
mod passphrase;
mod scenes;
mod settings_menu;
mod sound;
mod system;
mod vpn;
mod wifi;
use apps::{Apps, View};
use input::{Key, Keyboard, MediaKeys};
use linux_display::{Frame, Lcd};
use std::time::{Duration, Instant};
use std::{
    env, fs,
    io::{self, Read, Write},
    os::fd::AsRawFd,
    path::Path,
};
use terminal::{Pty, Screen};

fn main() -> io::Result<()> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    match args.as_slice() {
        [flag] if flag == "--decode-vpn-qr" => vpn::decode_stdin(),
        [] => desk(ui::Palette::DEFAULT),
        [flag] if flag == "--font-licenses" => io::stdout().write_all(ui::FONT_LICENSES.as_bytes()),
        [flag, dir] if flag == "--screenshot" => screenshots(Path::new(dir), ui::Palette::DEFAULT),
        _ => Err(io::Error::other(
            "usage: zerodeck-desk [--screenshot DIR | --font-licenses]",
        )),
    }
}
struct Session {
    shell: Pty,
    screen: Screen,
    pending: Vec<u8>,
}
impl Session {
    fn open() -> io::Result<Self> {
        Ok(Self {
            shell: Pty::shell()?,
            screen: Screen::default(),
            pending: vec![],
        })
    }
    /// Linux returns EIO on the master once the last slave closes.
    fn read(&mut self) -> io::Result<bool> {
        let mut buf = [0; 8192];
        match self.shell.master.read(&mut buf) {
            Ok(0) => Ok(false),
            Ok(n) => {
                self.screen.feed(&buf[..n]);
                self.pending.extend(self.screen.replies());
                Ok(true)
            }
            Err(e) if e.raw_os_error() == Some(libc::EIO) => Ok(false),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => Ok(true),
            Err(e) => Err(e),
        }
    }
}
fn pollfd(fd: i32, events: i16) -> libc::pollfd {
    libc::pollfd {
        fd,
        events,
        revents: 0,
    }
}
fn desk(palette: ui::Palette) -> io::Result<()> {
    use std::os::unix::net::UnixListener;
    let stop = linux::shutdown_fd()?;
    let path = desk_lock::FOREGROUND_SOCKET;
    if Path::new(path).exists() {
        fs::remove_file(path)?;
    }
    let listener = UnixListener::bind(path)?;
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    let mut lcd = Lcd::open()?;
    let _vt = linux::Vt::desk(desk_lock::marker())?;
    let mut keyboard = Keyboard::open()?;
    // Key repeat last applied to the keyboard: (delay ms, repeats per second).
    let mut key_repeat = None;
    // Headset and media-key volume buttons.
    let media = MediaKeys::start()?;
    let mut addresses = linux::address_events()?;
    let mut frame = Frame::default();
    let mut app = Apps::new(system::Device::default(), system::Settings::load());
    if let Err(e) = app.media.init() {
        eprintln!("Microphone: {e}")
    }
    ui::device::output_volume();
    app.clock();
    app.wifi = wifi::Wifi::open().ok();
    let _ = app.refresh_wifi();
    for result in [system::light(app.settings.brightness), system::blank(false)] {
        if let Err(e) = result {
            eprintln!("{e}")
        }
    }
    let mut idle = desk_lock::Idle::default();
    let mut last = Instant::now();
    let mut dimmed = false;
    let mut blanked = false;
    let mut swallowed = None;
    let mut esc = None;
    let mut clock = last + Duration::from_secs(60);
    let mut monitor = last;
    let mut session: Option<Session> = None;
    let mut redraw = true;
    app.lock = desk_lock::pending()?;
    loop {
        let now = Instant::now();
        let dim = last + Duration::from_secs(app.settings.dim as u64);
        let blank = last + Duration::from_secs(app.settings.blank as u64);
        let action = ui::device::idle_lock(&app.settings, last);
        if app.lock || app.asleep || action.is_some() {
            app.vpn.close_camera();
            app.cancel_scan();
            idle.suspend();
            if !desk_lock::run(
                &stop,
                &mut keyboard,
                &mut lcd,
                &app.settings,
                app.asleep || action == Some(true),
                last,
                None,
            )? {
                return Ok(());
            }
            lcd = Lcd::open()?;
            system::light(app.settings.brightness)?;
            blanked = false;
            app.lock = false;
            app.asleep = false;
            dimmed = false;
            last = Instant::now();
            redraw = true;
            continue;
        }
        if !app.asleep && !dimmed && now >= dim {
            if let Err(e) = system::light(dim_level(app.settings.brightness)) {
                eprintln!("{e}")
            }
            dimmed = true;
        }
        if !blanked && now >= blank {
            system::blank(true)?;
            blanked = true;
        }
        idle.update(&app.settings);
        let timed = matches!(app.view, View::Home | View::Settings | View::Wifi);
        if !app.asleep && timed && now >= clock {
            app.clock();
            if app.view == View::Wifi {
                app.address = system::ip()
            }
            clock = now + Duration::from_secs(60);
            redraw = true;
        }
        if !app.asleep && app.view == View::Monitor && now >= monitor {
            app.monitor();
            monitor = now + Duration::from_secs(1);
            redraw = true;
        }
        redraw |= app.poll_clock();
        redraw |= app.poll_scan();
        if let Some(change) = &mut app.change {
            redraw |= change.poll();
        }
        if let Some(page) = &mut app.ip_page {
            redraw |= page.tick();
        }
        if app.view == View::Vpn {
            redraw |= app.vpn.poll();
        }
        if let Some(output) = &mut app.output {
            redraw |= output.poll();
        }
        if app.view == View::Moonlight {
            redraw |= app.moon.poll();
        }
        if app.view == View::Settings {
            redraw |= app.poll_settings();
        }
        if app.view == View::Settings
            && let Some(level) = ui::device::output_volume_cache()
            && app.settings.volume != level
        {
            app.settings.volume = level;
            redraw = true;
        }
        if app.view == View::Media {
            redraw |= app.media.tick();
        }
        if redraw && !app.asleep {
            if let Some(s) = &session
                && app.view == View::Terminal
            {
                s.screen.draw(&mut frame).unwrap()
            } else {
                app.draw(&mut frame, palette)
            }
            lcd.flush(&mut frame);
            redraw = false;
        }
        let wanted = (app.settings.repeat_delay, app.settings.repeat_rate);
        if key_repeat != Some(wanted) {
            if let Err(e) = keyboard.set_repeat(wanted.0 as u32, wanted.1 as u32) {
                eprintln!("key repeat: {e}");
            }
            key_repeat = Some(wanted);
        }
        let pty = session
            .as_ref()
            .map(|s| {
                pollfd(
                    s.shell.master.as_raw_fd(),
                    libc::POLLIN
                        | if s.pending.is_empty() {
                            0
                        } else {
                            libc::POLLOUT
                        },
                )
            })
            .unwrap_or(pollfd(-1, 0));
        let mut fds = [
            pollfd(stop.as_raw_fd(), libc::POLLIN),
            pollfd(keyboard.as_raw_fd(), libc::POLLIN),
            pty,
            pollfd(app.wifi.as_ref().map_or(-1, wifi::Wifi::fd), libc::POLLIN),
            pollfd(addresses.as_raw_fd(), libc::POLLIN),
            pollfd(listener.as_raw_fd(), libc::POLLIN),
            pollfd(media.as_raw_fd(), libc::POLLIN),
        ];
        let deadline = session.as_ref().and_then(|s| s.screen.sync_deadline());
        let mut wake = deadline;
        if app.editor.as_ref().is_some_and(desk_lock::Editor::busy)
            || app.output.as_ref().is_some_and(diagnostic::Output::running)
            || app.clock_busy()
            || app.change.as_ref().is_some_and(passphrase::Change::busy)
        {
            let tick = now + Duration::from_millis(100);
            wake = Some(wake.map_or(tick, |t| t.min(tick)));
        }
        if !app.asleep {
            for t in [
                Some(now + Duration::from_secs(3)),
                (!blanked).then_some(blank),
                // A background stream holds these off once they are due.
                // The three-second tick above picks them up when it ends.
                (app.settings.sleep > 0)
                    .then(|| last + Duration::from_secs(app.settings.sleep as u64))
                    .filter(|t| *t > now),
                (app.settings.auto_lock > 0)
                    .then(|| last + Duration::from_secs(app.settings.auto_lock as u64))
                    .filter(|t| *t > now),
                (matches!(app.view, View::Moonlight | View::Media | View::Vpn))
                    .then_some(now + Duration::from_millis(100)),
                (app.scan.is_some() || (app.view == View::Vpn && app.vpn.scanning()))
                    .then_some(now + Duration::from_millis(40)),
                (!dimmed).then_some(dim),
                timed.then_some(clock),
                (app.view == View::Monitor).then_some(monitor),
                app.ip_page
                    .is_some()
                    .then_some(now + Duration::from_secs(1)),
            ]
            .into_iter()
            .flatten()
            {
                wake = Some(wake.map_or(t, |old| old.min(t)))
            }
        }
        let timeout = wake.map_or(-1, |t| {
            t.saturating_duration_since(std::time::Instant::now())
                .as_millis() as i32
                + 1
        });
        if unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as _, timeout) } < 0 {
            let e = io::Error::last_os_error();
            if e.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(e);
        }
        if fds[0].revents != 0 {
            return Ok(());
        }
        if fds[5].revents != 0 {
            let (mut client, _) = listener.accept()?;
            app.vpn.close_camera();
            app.cancel_scan();
            idle.suspend();
            system::light(app.settings.brightness)?;
            system::blank(false)?;
            blanked = false;
            drop(keyboard);
            if client.write_all(b"1").is_ok() {
                let mut wait = [
                    pollfd(stop.as_raw_fd(), libc::POLLIN),
                    pollfd(client.as_raw_fd(), libc::POLLIN),
                ];
                loop {
                    if unsafe { libc::poll(wait.as_mut_ptr(), 2, -1) } >= 0 {
                        break;
                    }
                    let e = io::Error::last_os_error();
                    if e.kind() != io::ErrorKind::Interrupted {
                        return Err(e);
                    }
                }
                if wait[0].revents != 0 {
                    return Ok(());
                }
            }
            app.lock = desk_lock::pending()?;
            keyboard = Keyboard::open()?;
            key_repeat = None;
            // Whoever had the screen handled the buttons; drop what queued.
            media.presses();
            lcd = Lcd::open()?;
            last = Instant::now();
            dimmed = false;
            system::light(app.settings.brightness)?;
            redraw = true;
            continue;
        }
        if fds[4].revents != 0 {
            match addresses.read(&mut [0; 8192]) {
                Ok(_) => {}
                Err(e) if e.raw_os_error() == Some(libc::ENOBUFS) => {}
                Err(e) => return Err(e),
            }
            if app.view == View::Wifi {
                app.address = system::ip();
                redraw = true;
            }
        }
        if fds[3].revents != 0 {
            let result = app.wifi.as_ref().unwrap().drain();
            if matches!(result, Ok(true)) {
                // A background refresh only reports problems on the Wi-Fi
                // screen; elsewhere the next event refreshes again.
                if let Err(e) = app.refresh_wifi() {
                    eprintln!("wifi refresh: {e}");
                    if app.view == View::Wifi {
                        app.notice = e.to_string()
                    }
                }
                redraw |= matches!(app.view, View::Wifi | View::Home);
            }
            if result.is_err()
                || fds[3].revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL) != 0
            {
                app.wifi = None;
                app.networks.clear();
                app.connected_id = None;
                app.state = if app.radio_on { "Offline" } else { "Wi-Fi off" }.into();
                redraw = true;
            }
        }
        if let Some(s) = &mut session {
            if deadline.is_some_and(|t| t <= std::time::Instant::now()) {
                s.screen.finish_sync();
                s.pending.extend(s.screen.replies());
                redraw = true;
            }
            let ready = fds[2].revents;
            if ready & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) != 0 {
                redraw |= app.view == View::Terminal;
                if !s.read()? {
                    session = None;
                    if app.view == View::Terminal {
                        app.view = View::Home;
                        redraw = true;
                    }
                    esc = None;
                    continue;
                }
            }
            if ready & libc::POLLOUT != 0 {
                match s.shell.master.write(&s.pending) {
                    Ok(n) => {
                        s.pending.drain(..n);
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                    Err(e) => return Err(e),
                }
            }
        }
        if fds[6].revents != 0 {
            for key in media.presses() {
                let result = match key {
                    Key::Volume(up) => app.settings.adjust(ui::device::Adjustment::Volume, up),
                    Key::Mute => system::audio(None),
                    _ => Ok(()),
                };
                if let Err(e) = result {
                    eprintln!("media key: {e}");
                }
                redraw |= app.view == View::Settings;
            }
        }
        if fds[1].revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL) != 0 {
            return Err(io::Error::other("keyboard disconnected"));
        }
        if fds[1].revents & libc::POLLIN != 0 {
            for (press, repeat) in keyboard.presses_with_repeat()? {
                last = Instant::now();
                if !repeat {
                    swallowed = None
                }
                if press.key == Key::Sleep && !repeat {
                    app.asleep = true;
                    break;
                }
                if desk_lock::shortcut(press) && !repeat {
                    app.lock = true;
                    break;
                }
                if blanked || dimmed {
                    let dark = blanked;
                    if blanked {
                        lcd.invalidate();
                    }
                    blanked = false;
                    system::light(app.settings.brightness)?;
                    system::blank(false)?;
                    dimmed = false;
                    app.asleep = false;
                    redraw = true;
                    // A dark screen's first key only wakes it. A dimmed
                    // screen is still readable, so its key also counts.
                    if dark {
                        swallowed = Some(press.key);
                        continue;
                    }
                }
                if repeat
                    && (swallowed == Some(press.key)
                        || press.key == Key::Tab && app.change.is_some()
                        || matches!(press.key, Key::Escape | Key::Mute)
                        || press.key == Key::Enter && app.view != View::Terminal)
                {
                    continue;
                }
                let result = match press.key {
                    Key::Brightness(up) => {
                        app.settings.adjust(ui::device::Adjustment::Brightness, up)
                    }
                    Key::Volume(up) => app.settings.adjust(ui::device::Adjustment::Volume, up),
                    Key::Mute => system::audio(None),
                    Key::Modifier => continue,
                    _ if app.view == View::Terminal => {
                        if press.key == Key::Escape
                            && esc.is_some_and(|t| {
                                last.duration_since(t) <= Duration::from_millis(450)
                            })
                        {
                            esc = None;
                            app.view = View::Home;
                            app.clock();
                        } else if let Some(s) = &mut session {
                            esc = (press.key == Key::Escape).then_some(last);
                            s.pending.extend(s.screen.key(press));
                        }
                        Ok(())
                    }
                    key => app.key(key),
                };
                if let Err(e) = result {
                    app.notice = e.to_string();
                    eprintln!("{e}")
                }
                if app.lock || app.asleep {
                    break;
                }
                if app.view == View::CodeDeck {
                    idle.suspend();
                    system::light(app.settings.brightness)?;
                    drop(keyboard);
                    let result = linux::codedeck(&stop);
                    keyboard = Keyboard::open()?;
                    key_repeat = None;
                    media.presses();
                    lcd = Lcd::open()?;
                    app.lock = desk_lock::pending()?;
                    app.settings = system::Settings::load();
                    system::blank(false)?;
                    system::light(app.settings.brightness)?;
                    app.view = View::Home;
                    match result {
                        Err(e) => app.notice = e.to_string(),
                        Ok(s) if !s.success() => app.notice = format!("CodeDeck: {s}"),
                        _ => {}
                    }
                    last = Instant::now();
                    app.clock();
                    redraw = true;
                    break;
                }
                if app.view == View::Terminal && session.is_none() {
                    match Session::open() {
                        Ok(s) => session = Some(s),
                        Err(e) => {
                            app.view = View::Home;
                            app.notice = e.to_string()
                        }
                    }
                }
                redraw = true;
            }
        }
    }
}
fn screenshots(dir: &Path, palette: ui::Palette) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    let mut frame = Frame::default();
    desk_lock::fixtures(dir)?;
    scenes::capture(dir, &mut frame, palette)?;
    let mut screen = Screen::default();
    screen.feed(b"/root # ls /sys/class\r\n");
    for name in [
        "backlight",
        "block",
        "bsg",
        "devlink",
        "drm",
        "gpio",
        "graphics",
        "hwmon",
        "i2c-adapter",
        "input",
        "leds",
        "mmc_host",
        "net",
        "power_supply",
        "pwm",
        "rtc",
        "sound",
        "spi_master",
        "tty",
        "vc",
        "vtconsole",
    ] {
        screen.feed(name.as_bytes());
        screen.feed(b"\r\n");
    }
    screen.feed(b"/root # hostname\r\nzerodeck\r\n/root # ");
    screen.draw(&mut frame).unwrap();
    frame.png(&dir.join("terminal.png"))?;
    screen.page(true);
    screen.draw(&mut frame).unwrap();
    frame.png(&dir.join("scrollback.png"))
}
#[test]
fn screenshot_fixtures() {
    let temp = env::temp_dir().join(format!("zerodeck-scenes-{}", std::process::id()));
    screenshots(&temp, ui::Palette::DEFAULT).unwrap();
    for scene in scenes::NAMES.iter().copied().chain([
        "terminal",
        "scrollback",
        "lock",
        "lock-shutdown",
        "lock-1920x1080",
        "lock-1280x720",
        "passcode-new",
        "passcode-confirm",
        "passcode-remove",
        "idle-1920x1200",
        "idle-1920x1080",
    ]) {
        let name = format!("{scene}.png");
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/screenshots")
            .join(&name);
        assert!(
            fs::read(fixture).unwrap() == fs::read(temp.join(name)).unwrap(),
            "{scene} changed"
        );
    }
    fs::remove_dir_all(temp).unwrap();
}

/// Idle dimming: half the user's level, but never so low the panel looks
/// off (a quarter of 40% was indistinguishable from a dead screen).
fn dim_level(brightness: i32) -> i32 {
    (brightness / 2).max(15).min(brightness)
}
