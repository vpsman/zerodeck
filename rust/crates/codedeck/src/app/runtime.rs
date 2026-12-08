use super::*;
use input::Keyboard;
use linux_display::{Frame, Lcd};
use std::{
    fs::File,
    io::{Read, Write},
    os::fd::{AsRawFd, FromRawFd},
    sync::Arc,
    time::{Duration, Instant},
};
use ui::{console, device};
pub fn run(store: Store) -> io::Result<()> {
    let stop = console::shutdown_fd()?;
    // The desk keeps its graphics guard until its own shutdown.
    let _vt = if std::env::var_os("ZERODECK_DESK_OWNS_VT").as_deref()
        == Some(std::ffi::OsStr::new("1"))
    {
        None
    } else {
        Some(console::Vt::desk(desk_lock::marker())?)
    };
    let mut lcd = Lcd::open()?;
    let mut keyboard = Keyboard::open()?;
    let mut pipe = [-1; 2];
    if unsafe { libc::pipe2(pipe.as_mut_ptr(), libc::O_NONBLOCK | libc::O_CLOEXEC) } < 0 {
        return Err(io::Error::last_os_error());
    }
    let [mut read, write] = pipe.map(|fd| unsafe { File::from_raw_fd(fd) });
    let wake: Waker = Arc::new(move || {
        let _ = (&write).write(&[1]);
    });
    let mut app = App {
        hosts: store.environments()?,
        root: store.root().into(),
        wake: Some(wake.clone()),
        ..App::default()
    };
    app.prefs = std::fs::read(app.root.join("preferences.json"))
        .ok()
        .and_then(|v| serde_json::from_slice(&v).ok())
        .unwrap_or_default();
    app.prefs.filter = app.prefs.filter.min(4);
    app.start_links(&wake)?;
    if !app.hosts.is_empty() {
        app.enter(Screen::Inbox);
    }
    let mut frame = Frame::default();
    let mut settings = device::Settings::load();
    let mut idle = desk_lock::Idle::default();
    let mut last = Instant::now();
    let mut dim = false;
    let mut blanked = false;
    let mut sleep = false;
    let mut lock = desk_lock::pending()?;
    let mut swallowed = None;
    device::light(settings.brightness)?;
    device::blank(false)?;
    loop {
        let dim_at = last + Duration::from_secs(settings.dim as u64);
        let blank_at = last + Duration::from_secs(settings.blank as u64);
        let now = Instant::now();
        let action = device::idle_lock(&settings, last);
        if lock || sleep || action.is_some() {
            app.recording.take();
            app.transcript.clear();
            app.recording_label.clear();
            idle.suspend();
            if !desk_lock::run(
                &stop,
                &mut keyboard,
                &mut lcd,
                &settings,
                sleep || action == Some(true),
                last,
                None,
            )? {
                return Ok(());
            }
            lcd = Lcd::open()?;
            device::light(settings.brightness)?;
            last = Instant::now();
            lock = false;
            sleep = false;
            blanked = false;
            dim = false;
            continue;
        }
        idle.update(&settings);
        if !dim && now >= dim_at {
            device::light((settings.brightness / 4).max(1))?;
            dim = true
        }
        if !blanked && now >= blank_at {
            device::blank(true)?;
            blanked = true;
        }
        app.draw(&mut frame);
        lcd.flush(&mut frame);
        let timeout = {
            (if blanked {
                now + Duration::from_secs(3)
            } else if dim {
                blank_at
            } else {
                dim_at
            })
            .saturating_duration_since(Instant::now())
            .as_millis() as i32
                + 1
        };
        let mut fds =
            [stop.as_raw_fd(), read.as_raw_fd(), keyboard.as_raw_fd()].map(|fd| libc::pollfd {
                fd,
                events: libc::POLLIN,
                revents: 0,
            });
        if unsafe { libc::poll(fds.as_mut_ptr(), 3, timeout.min(3000)) } < 0 {
            let e = io::Error::last_os_error();
            if e.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(e);
        }
        if fds[0].revents != 0 {
            return Ok(());
        }
        if fds[1].revents != 0 {
            while read.read(&mut [0; 256]).is_ok_and(|n| n > 0) {}
            app.drain(&store)?;
        }
        if fds[2].revents & !libc::POLLIN != 0 {
            return Err(io::Error::other("keyboard disconnected"));
        }
        if fds[2].revents != 0 {
            for (press, value) in keyboard.transitions()? {
                if value == 0 {
                    if press.key == Key::FnEnter
                        && let Some(r) = &app.recording
                    {
                        r.finish();
                        app.recording_label = "Transcribing".into();
                    }
                    continue;
                }
                let repeat = value == 2;
                if repeat && press.key == Key::FnEnter {
                    continue;
                }
                last = Instant::now();
                if !repeat {
                    swallowed = None
                }
                if press.key == Key::Sleep && !repeat {
                    sleep = true;
                    break;
                }
                if desk_lock::shortcut(press) && !repeat {
                    lock = true;
                    break;
                }
                if dim || blanked {
                    let dark = blanked;
                    if blanked {
                        lcd.invalidate();
                    }
                    blanked = false;
                    device::light(settings.brightness)?;
                    device::blank(false)?;
                    dim = false;
                    // A dark screen's first key only wakes it. A dimmed
                    // screen is still readable, so its key also counts.
                    if dark {
                        swallowed = Some(press.key);
                        continue;
                    }
                }
                // A held key must not answer a request, but may scroll it.
                let scrolls = matches!(
                    press.key.menu_arrow(),
                    Key::Up | Key::Down | Key::PageUp | Key::PageDown
                );
                if repeat
                    && (swallowed == Some(press.key)
                        || matches!(press.key, Key::Enter | Key::Mute | Key::Escape)
                        || (app.approval().is_some() && !scrolls))
                {
                    continue;
                }
                let res = match press.key {
                    Key::Brightness(up) => settings.adjust(ui::device::Adjustment::Brightness, up),
                    Key::Volume(up) => settings.adjust(ui::device::Adjustment::Volume, up),
                    Key::Mute => device::audio(None),
                    _ => match app.key(press, &wake) {
                        Ok(false) => return Ok(()),
                        Ok(true) => Ok(()),
                        Err(e) => Err(e),
                    },
                };
                if let Err(e) = res {
                    app.notice = e.to_string()
                }
            }
        }
    }
}
