pub mod hdmi;
mod monitor;
use monitor::Scene;
mod sleep;
pub const FOREGROUND_SOCKET: &str = "/run/zerodeck-desk.foreground";
/// Where a stream that plays on the monitor in the background takes orders:
/// `f` return to the deck's screen, `q` end, `s` and `r` around a lock. It
/// answers each with a byte once it has done as told.
pub const STREAM_CONTROL: &str = "/run/zerodeck-stream.control";
pub use hdmi::resolutions;
pub mod pin;
use input::{Key, Keyboard, LockKeyboards, Press};
use linux_display::{Frame, Lcd};
use std::{
    fs::{self, File},
    io,
    os::{fd::AsRawFd, unix::net::UnixStream},
    path::Path,
    time::{Duration, Instant},
};
use ui::{
    Canvas, Palette,
    device::{self, Settings},
};

const MARKER: &str = "/run/zerodeck-desk.locked";
pub fn marker() -> &'static Path {
    Path::new(MARKER)
}
pub fn pending() -> io::Result<bool> {
    Path::new(MARKER).try_exists()
}
pub fn shortcut(p: Press) -> bool {
    p.mods.ctrl && p.mods.alt && matches!(p.key, Key::Text('l' | 'L'))
}

use zeroize::Zeroizing;

type Secret = Zeroizing<String>;
type Job = std::thread::JoinHandle<io::Result<bool>>;

#[derive(Default)]
struct Entry {
    text: Secret,
    excess: usize,
}
impl Entry {
    fn key(&mut self, key: Key) {
        match key {
            Key::Text(c) if !c.is_control() => {
                if self.text.chars().count() == pin::MAX_CHARS {
                    self.excess = self.excess.saturating_add(1);
                } else {
                    if self.text.is_empty() {
                        self.text.reserve(pin::MAX_CHARS * 4);
                    }
                    self.text.push(c);
                }
            }
            Key::Backspace if self.excess > 0 => self.excess -= 1,
            Key::Backspace => {
                self.text.pop();
            }
            _ => {}
        }
    }
    fn dots(&self) -> usize {
        self.text.chars().take(10).count()
    }
    fn submit(&mut self) -> io::Result<Secret> {
        if self.excess > 0 {
            return Err(io::Error::other("Maximum 128 characters"));
        }
        Ok(std::mem::take(&mut self.text))
    }
}
enum Stage {
    Current,
    New,
    Confirm(Secret),
}
pub struct Editor {
    stage: Stage,
    typed: Entry,
    notice: String,
    existing: bool,
    job: Option<Job>,
}
fn finish(job: Job) -> io::Result<bool> {
    job.join()
        .map_err(|_| io::Error::other("Passcode worker stopped"))?
}
impl Editor {
    pub fn open() -> io::Result<Self> {
        let existing = pin::configured()?;
        Ok(Self {
            stage: if existing { Stage::Current } else { Stage::New },
            typed: Entry::default(),
            notice: String::new(),
            existing,
            job: None,
        })
    }
    pub fn busy(&self) -> bool {
        self.job.is_some()
    }
    pub fn poll(&mut self) -> Option<bool> {
        if !self.job.as_ref()?.is_finished() {
            return None;
        }
        self.notice.clear();
        match finish(self.job.take().unwrap()) {
            Ok(true) if matches!(self.stage, Stage::Current) => self.stage = Stage::New,
            Ok(true) => return Some(true),
            Ok(false) => {
                self.notice = match pin::throttle() {
                    Ok(pin::Throttle::Wait(n)) => format!("Try again in {n} s"),
                    Ok(pin::Throttle::LockedOut) => pin::LOCKED_OUT.into(),
                    _ => "Incorrect passcode".into(),
                }
            }
            Err(e) => self.notice = e.to_string(),
        }
        Some(false)
    }
    pub fn key(&mut self, key: Key) -> io::Result<bool> {
        if self.busy() {
            return Ok(false);
        }
        if key == Key::Escape {
            return Ok(true);
        }
        if key != Key::Enter {
            self.typed.key(key);
            return Ok(false);
        }
        let typed = match self.typed.submit() {
            Ok(s) => s,
            Err(e) => {
                self.notice = e.to_string();
                return Ok(false);
            }
        };
        self.notice.clear();
        match &self.stage {
            Stage::Current => self.job = Some(std::thread::spawn(move || pin::check(&typed))),
            Stage::New if self.existing && typed.is_empty() => self.stage = Stage::Confirm(typed),
            Stage::New => match pin::validate(&typed) {
                Ok(()) => self.stage = Stage::Confirm(typed),
                Err(e) => self.notice = e.to_string(),
            },
            Stage::Confirm(first) if first == &typed => {
                self.job = Some(std::thread::spawn(move || {
                    if typed.is_empty() {
                        pin::remove()?
                    } else {
                        pin::set(&typed)?
                    }
                    Ok(true)
                }));
            }
            Stage::Confirm(_) => {
                self.notice = "Passcodes differ. Start again.".into();
                self.stage = Stage::New;
            }
        }
        Ok(false)
    }
    pub fn draw(&self, frame: &mut Frame) {
        let hint = match &self.stage {
            Stage::Current => "Current passcode",
            Stage::New if self.existing => "New passcode, or Enter to remove",
            Stage::New => "New passcode (4 to 128 chars)",
            Stage::Confirm(s) if s.is_empty() => "Enter again to remove",
            Stage::Confirm(_) => "Repeat the new passcode",
        };
        let mut c = Canvas(frame, Palette::MINT);
        c.clear();
        c.text(18, 18, "Lock passcode", Palette::MINT.accent, true);
        c.text(18, 52, hint, Palette::MINT.ink, false);
        c.box_at(18, 77, 284, 30, 6, Palette::MINT.panel);
        for i in 0..self.typed.dots() {
            c.box_at(30 + 12 * i as i32, 89, 6, 6, 3, Palette::MINT.accent);
        }
        let message = if self.busy() {
            "Working..."
        } else if self.typed.excess > 0 {
            "Maximum 128 characters"
        } else if self.notice.is_empty() {
            "Enter  Continue     Esc  Cancel"
        } else {
            &self.notice
        };
        c.text(18, 129, message, Palette::MINT.muted, false);
    }
}
fn draw(frame: &mut Frame, clock: &str, date: &str, prompt: &str, count: usize) {
    let p = Palette::MINT;
    let mut c = Canvas(frame, p);
    c.clear();
    c.text(
        160 - ui::text_width(clock, true) / 2,
        27,
        clock,
        p.accent,
        true,
    );
    c.text(160 - ui::body_width(date) / 2, 55, date, p.muted, false);
    if prompt == "No stream" || prompt == pin::LOCKED_OUT {
        let color = if prompt == pin::LOCKED_OUT {
            p.ink
        } else {
            p.muted
        };
        c.text(160 - ui::body_width(prompt) / 2, 100, prompt, color, false);
        return;
    }
    c.box_at(90, 87, 140, 31, 10, p.panel);
    for i in 0..count {
        c.box_at(
            160 - count as i32 * 6 + i as i32 * 12 + 3,
            100,
            6,
            6,
            3,
            p.accent,
        );
    }
    c.text(160 - ui::body_width(prompt) / 2, 130, prompt, p.ink, false)
}
pub fn fixtures(dir: &Path) -> io::Result<()> {
    let mut frame = Frame::default();
    draw(
        &mut frame,
        "14:37",
        "Sunday, 29 November",
        "Enter passcode",
        3,
    );
    frame.png(&dir.join("lock.png"))?;
    draw(
        &mut frame,
        "14:37",
        "Sunday, 29 November",
        pin::LOCKED_OUT,
        0,
    );
    frame.png(&dir.join("lock-shutdown.png"))?;
    for (name, stage) in [
        ("new", Stage::New),
        ("confirm", Stage::Confirm(Zeroizing::new("demo".into()))),
        ("remove", Stage::Confirm(Secret::default())),
    ] {
        let mut editor = Editor {
            stage,
            typed: Entry::default(),
            notice: String::new(),
            existing: false,
            job: None,
        };
        if name == "confirm" {
            for c in "demo".chars() {
                editor.typed.key(Key::Text(c));
            }
        }
        editor.draw(&mut frame);
        frame.png(&dir.join(format!("passcode-{name}.png")))?;
    }
    for (scene, w, h) in [
        ("lock", 1920, 1080),
        ("lock", 1280, 720),
        ("idle", 1920, 1200),
        ("idle", 1920, 1080),
    ] {
        let prompt = if scene == "idle" {
            "No stream"
        } else {
            "Enter passcode"
        };
        let mut pixels = vec![0; w * h];
        Scene::new("14:37", "Sunday, 29 November", prompt, 3).render(&mut pixels, w, h, w);
        let mut enc = png::Encoder::new(
            File::create(dir.join(format!("{scene}-{w}x{h}.png")))?,
            w as _,
            h as _,
        );
        enc.set_color(png::ColorType::Rgb);
        enc.set_depth(png::BitDepth::Eight);
        let bytes: Vec<_> = pixels
            .into_iter()
            .flat_map(|p| {
                let [_, r, g, b] = p.to_be_bytes();
                [r, g, b]
            })
            .collect();
        enc.write_header()?.write_image_data(&bytes)?;
    }
    Ok(())
}
#[derive(Default)]
struct Display {
    output: Option<hdmi::Output>,
    probe_at: Option<Instant>,
    choice: Option<device::HdmiResolution>,
    error: Option<String>,
}
impl Display {
    fn present(&mut self, choice: device::HdmiResolution, scene: Scene, changed: bool) {
        let selection_changed = self.choice != Some(choice);
        if selection_changed || self.probe_at.is_none_or(|t| Instant::now() >= t) {
            self.choice = Some(choice);
            self.probe_at = Some(Instant::now() + Duration::from_secs(3));
            if selection_changed || self.output.as_ref().is_some_and(|h| !h.connected()) {
                self.output = None
            }
            if self.output.is_none() {
                match hdmi::Output::open_scene(choice, Some(scene)) {
                    Ok(output) => {
                        self.output = output;
                        self.error = None;
                    }
                    Err(e) => {
                        let msg = e.to_string();
                        if self.error.as_ref() != Some(&msg) {
                            eprintln!("HDMI: {msg}");
                            self.error = Some(msg)
                        }
                    }
                }
                return;
            }
        }
        if changed && let Some(h) = &mut self.output {
            h.show(Some(scene))
        }
    }
}

#[derive(Default)]
pub struct Idle {
    display: Display,
    date: String,
    minute: Option<(u64, String)>,
}
impl Idle {
    pub fn update(&mut self, settings: &Settings) {
        // The monitor is the stream's. Taking it now would leave the stream
        // nowhere to come back to after a lock.
        if device::background_stream() {
            self.display = Display::default();
            return;
        }
        let minute = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs()
            / 60;
        let changed = self
            .minute
            .as_ref()
            .is_none_or(|(m, tz)| *m != minute || tz != &settings.tz);
        if changed {
            let out = std::process::Command::new("date")
                .env("TZ", &settings.tz)
                .arg("+%H:%M|%A, %d %B")
                .output();
            self.date = out
                .ok()
                .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_string())
                .unwrap_or_default();

            self.minute = Some((minute, settings.tz.clone()));
        }
        let (clock, day) = self.date.split_once('|').unwrap_or(("--:--", ""));
        self.display.present(
            settings.hdmi,
            Scene::new(clock, day, "No stream", 0),
            changed,
        );
    }
    pub fn suspend(&mut self) {
        self.display = Display::default()
    }
}

/// Adapter for a desk-launched HDMI client. A CodeDeck foreground can proxy
/// these calls to its parent. Suspend must wait for the client to drop DRM
/// master. Resume acquires master and restores the client's own modeset.
pub trait HdmiClient {
    fn suspend(&mut self) -> io::Result<()>;
    fn resume(&mut self, active_mode: Option<(u16, u16, u32)>) -> io::Result<()>;
}

/// Tell the background stream to do `command` and wait for its answer.
pub fn stream_command(command: u8, wait: Duration) -> io::Result<UnixStream> {
    let mut stream = UnixStream::connect(STREAM_CONTROL)?;
    exchange(&mut stream, command, wait)?;
    Ok(stream)
}
fn exchange(stream: &mut UnixStream, command: u8, wait: Duration) -> io::Result<()> {
    use std::io::{Read, Write};
    stream.set_read_timeout(Some(wait))?;
    stream.write_all(&[command])?;
    stream.read_exact(&mut [0])
}

/// The background stream, as the lock screen sees it. It has the monitor and
/// the external keyboards, and the lock needs both.
struct Backgrounded(UnixStream);
impl Backgrounded {
    /// A stream that will not let go must not stay on screen over a lock.
    fn end(&self) {
        let mut peer: libc::ucred = unsafe { std::mem::zeroed() };
        let mut len = size_of::<libc::ucred>() as libc::socklen_t;
        if unsafe {
            libc::getsockopt(
                self.0.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_PEERCRED,
                (&raw mut peer).cast(),
                &mut len,
            )
        } < 0
            || peer.pid <= 0
        {
            return;
        }
        for (signal, wait) in [(libc::SIGTERM, 3000), (libc::SIGKILL, 1000)] {
            unsafe { libc::kill(peer.pid, signal) };
            let mut closed = libc::pollfd {
                fd: self.0.as_raw_fd(),
                events: libc::POLLRDHUP,
                revents: 0,
            };
            if unsafe { libc::poll(&mut closed, 1, wait) } > 0 {
                return;
            }
        }
    }
}
impl HdmiClient for Backgrounded {
    fn suspend(&mut self) -> io::Result<()> {
        if let Err(e) = exchange(&mut self.0, b's', Duration::from_secs(10)) {
            eprintln!("background stream: {e}");
            self.end();
        }
        Ok(())
    }
    // The stream reports its own failures. Unlocking does not wait on them.
    fn resume(&mut self, _: Option<(u16, u16, u32)>) -> io::Result<()> {
        if let Err(e) = exchange(&mut self.0, b'r', Duration::from_secs(3)) {
            eprintln!("background stream: {e}");
        }
        Ok(())
    }
}

// Both foreground applications enter this loop with the existing keyboard
// grab and LCD mapping. No other UI handler or VT transition runs inside it.
pub fn run(
    stop: &File,
    keyboard: &mut Keyboard,
    lcd: &mut Lcd,
    settings: &Settings,
    mut sleep_requested: bool,
    mut last: Instant,
    client: Option<&mut dyn HdmiClient>,
) -> io::Result<bool> {
    fs::write(MARKER, b"")?;
    let mut background;
    let mut client: Option<&mut dyn HdmiClient> = match client {
        Some(client) => Some(client),
        None => {
            background = UnixStream::connect(STREAM_CONTROL).ok().map(Backgrounded);
            background.as_mut().map(|b| b as &mut dyn HdmiClient)
        }
    };
    if let Some(c) = client.as_mut() {
        c.suspend()?;
    }
    let mut frame = Frame::default();
    let mut usb = LockKeyboards::default();
    let mut hdmi = Display::default();
    let mut typed = Entry::default();
    let mut job: Option<Job> = None;
    let mut notice = String::new();
    let mut blanked = last.elapsed() >= Duration::from_secs(settings.blank as u64);
    let mut dimmed = false;
    let mut date = String::new();
    let mut next_clock = Instant::now();
    let mut previous = None;
    device::blank(blanked || sleep_requested)?;
    let mut power = None;
    let watch = input_watch()?;
    let mut locked_out = false;
    loop {
        if power.is_none() && (sleep_requested || device::idle_lock(settings, last) == Some(true)) {
            typed = Entry::default();
            job.take();
            previous = None;
            device::blank(true)?;
            draw(&mut frame, "", "", "Locked", 0);
            lcd.flush(&mut frame);
            // Acquire the connected HDMI CRTC even when the foreground just released it.
            hdmi.present(settings.hdmi, Scene::new("", "", "Locked", 0), false);
            if let Some(mut out) = hdmi.output.take() {
                out.disable()?;
            }
            hdmi = Display::default();
            power = Some(sleep::Power::enter()?);
            sleep_requested = false;
            blanked = true;
        }
        if power.is_none() {
            if job.as_ref().is_some_and(Job::is_finished) {
                match finish(job.take().unwrap()) {
                    Ok(true) => {
                        let mode = hdmi.output.as_ref().map(hdmi::Output::active_mode);
                        drop(hdmi);
                        if let Some(c) = client {
                            c.resume(mode)?;
                        }
                        fs::remove_file(MARKER)?;
                        return Ok(true);
                    }
                    Ok(false) => notice = "Incorrect passcode".into(),
                    Err(_) => notice = "Passcode storage unavailable".into(),
                }
            }
            if Instant::now() >= next_clock {
                if let Ok(out) = std::process::Command::new("date")
                    .env("TZ", &settings.tz)
                    .arg("+%H:%M|%A, %d %B")
                    .output()
                {
                    date = String::from_utf8_lossy(&out.stdout).trim().into();
                }
                next_clock = Instant::now() + Duration::from_secs(1)
            }
            let (clock, day) = date.split_once('|').unwrap_or(("--:--", ""));
            let active = pin::configured();
            let throttle = pin::throttle();
            // The attempt is counted before its hash, so a running check
            // would otherwise show the delay it might clear.
            locked_out = job.is_none() && matches!(throttle, Ok(pin::Throttle::LockedOut));
            let prompt = match (active, throttle) {
                (Err(_), _) | (_, Err(_)) => "Passcode storage unavailable".into(),
                _ if job.is_some() => notice.clone(),
                (_, Ok(pin::Throttle::LockedOut)) => pin::LOCKED_OUT.into(),
                (_, Ok(pin::Throttle::Wait(n))) => format!("Try again in {n} s"),
                _ if !notice.is_empty() => notice.clone(),
                (Ok(true), _) => "Enter passcode".into(),
                _ => "Press Enter to unlock".into(),
            };
            if locked_out {
                typed = Entry::default();
            }
            let state = (date.clone(), prompt.clone(), typed.dots());
            let changed = previous.as_ref() != Some(&state);
            if changed {
                draw(&mut frame, clock, day, &prompt, typed.dots());
                lcd.flush(&mut frame);
                previous = Some(state);
            }
            hdmi.present(
                settings.hdmi,
                Scene::new(clock, day, &prompt, typed.dots()),
                changed,
            );
            if !dimmed && last.elapsed() >= Duration::from_secs(settings.dim as u64) {
                device::light((settings.brightness / 2).max(1))?;
                dimmed = true;
            }
            if !blanked && last.elapsed() >= Duration::from_secs(settings.blank as u64) {
                blanked = true;
                device::blank(true)?;
            }
        }
        usb.refresh()?;
        let mut fds: Vec<_> = [stop.as_raw_fd(), keyboard.as_raw_fd(), watch.as_raw_fd()]
            .into_iter()
            .chain(usb.fds())
            .map(|fd| libc::pollfd {
                fd,
                events: libc::POLLIN,
                revents: 0,
            })
            .collect();
        if unsafe {
            libc::poll(
                fds.as_mut_ptr(),
                fds.len() as _,
                if power.is_some() { -1 } else { 250 },
            )
        } < 0
        {
            let e = io::Error::last_os_error();
            if e.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(e);
        }
        if fds[0].revents != 0 {
            return Ok(false);
        }
        if fds[2].revents != 0 {
            use std::io::Read;
            let _bytes = (&watch).read(&mut [0u8; 4096])?;
        }
        let mut keys = Vec::new();
        if fds[1].revents != 0 {
            keys.extend(
                keyboard
                    .presses_with_repeat()?
                    .into_iter()
                    .filter_map(|(p, r)| {
                        (!r || matches!(p.key, Key::Text(_) | Key::Backspace)).then_some(p.key)
                    }),
            );
        }
        for (i, fd) in fds[3..].iter().enumerate().rev() {
            if fd.revents & (libc::POLLHUP | libc::POLLNVAL | libc::POLLERR) != 0 {
                usb.disconnected(i);
                continue;
            }
            if fd.revents & libc::POLLIN != 0 {
                match usb.read(i) {
                    Ok(k) => keys.extend(k),
                    Err(e) if e.raw_os_error() == Some(libc::ENODEV) => usb.disconnected(i),
                    Err(e) => return Err(e),
                }
            }
        }
        for key in keys {
            last = Instant::now();
            if power.is_none() && key == Key::Sleep {
                sleep_requested = true;
                break;
            }
            let woke = power.take().is_some();
            if woke || blanked || dimmed {
                lcd.invalidate();
                previous = None;
                device::light(settings.brightness)?;
                device::blank(false)?;
                // A dark screen's first key only wakes it. A dimmed screen
                // is still readable, so its key also counts.
                let dark = woke || blanked;
                blanked = false;
                dimmed = false;
                if dark {
                    break;
                }
            }
            if job.is_some() || locked_out {
                continue;
            }
            if key == Key::Enter {
                match typed.submit() {
                    Ok(passcode) => {
                        job = Some(std::thread::spawn(move || pin::check(&passcode)));
                        notice = "Checking...".into();
                    }
                    Err(e) => notice = e.to_string(),
                }
            } else {
                typed.key(key);
                notice.clear();
            }
        }
    }
}

fn input_watch() -> io::Result<File> {
    use std::os::fd::FromRawFd;
    let fd = unsafe { libc::inotify_init1(libc::IN_CLOEXEC | libc::IN_NONBLOCK) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    let watch = unsafe { File::from_raw_fd(fd) };
    if unsafe {
        libc::inotify_add_watch(
            fd,
            c"/dev/input".as_ptr(),
            libc::IN_CREATE | libc::IN_MOVED_TO,
        )
    } < 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(watch)
}

#[test]
fn entry_limit_and_editor_confirmation() {
    let mut editor = Editor {
        stage: Stage::New,
        typed: Entry::default(),
        notice: String::new(),
        existing: false,
        job: None,
    };
    for c in " é!".chars() {
        editor.key(Key::Text(c)).unwrap();
    }
    editor.key(Key::Enter).unwrap();
    assert!(editor.notice.contains("4 to 128"));
    for _ in 0..129 {
        editor.key(Key::Text('界')).unwrap();
    }
    assert_eq!(editor.typed.dots(), 10);
    editor.key(Key::Enter).unwrap();
    assert!(matches!(editor.stage, Stage::New));
    assert!(editor.notice.contains("Maximum"));
    editor.key(Key::Backspace).unwrap();
    editor.key(Key::Enter).unwrap();
    assert!(matches!(&editor.stage, Stage::Confirm(first) if first.chars().count() == 128));
    editor.key(Key::Enter).unwrap();
    assert!(matches!(editor.stage, Stage::New));
    assert!(editor.notice.contains("differ"));
}
