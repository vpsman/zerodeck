//! Keyboards and mice to the host while streaming. Every keyboard and mouse
//! is grabbed so nothing else reacts to them; Ctrl+Alt+Shift+Q (Moonlight's
//! combo) ends the stream. A stream in the background leaves the built-in
//! keyboard to the desk and keeps the rest.
//!
//! Keys go as Windows virtual-key codes, which is what the GameStream input
//! protocol carries. The built-in keyboard's Sym layer reuses spare Linux
//! keycodes for symbols (see docs/hardware.md); those are sent as text.

use std::collections::HashMap;
use std::ffi::CString;
use std::os::fd::AsRawFd;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use evdev::{Device, EventSummary, KeyCode, RelativeAxisCode};
use moonlight_sys as ml;

const BUILT_IN: &str = "tca8418c";

/// Linux keycode → Windows virtual-key code, for standard keyboards.
fn vk(code: u16) -> Option<u8> {
    Some(match code {
        1 => 0x1B,
        2..=10 => 0x31 + (code - 2) as u8,
        11 => 0x30,
        12 => 0xBD,
        13 => 0xBB,
        14 => 0x08,
        15 => 0x09,
        16..=25 => b"QWERTYUIOP"[(code - 16) as usize],
        26 => 0xDB,
        27 => 0xDD,
        28 | 96 => 0x0D,
        29 => 0xA2,
        30..=38 => b"ASDFGHJKL"[(code - 30) as usize],
        39 => 0xBA,
        40 => 0xDE,
        41 => 0xC0,
        42 => 0xA0,
        43 => 0xDC,
        44..=50 => b"ZXCVBNM"[(code - 44) as usize],
        51 => 0xBC,
        52 => 0xBE,
        53 => 0xBF,
        54 => 0xA1,
        56 => 0xA4,
        57 => 0x20,
        58 => 0x14,
        59..=68 => 0x70 + (code - 59) as u8,
        87 => 0x7A,
        88 => 0x7B,
        97 => 0xA3,
        100 => 0xA5,
        102 => 0x24,
        103 => 0x26,
        104 => 0x21,
        105 => 0x25,
        106 => 0x27,
        107 => 0x23,
        // Media keys (headset buttons): play/pause, next, previous, stop.
        164 | 200 | 201 => 0xB3,
        163 => 0xB0,
        165 => 0xB1,
        166 => 0xB2,
        108 => 0x28,
        109 => 0x22,
        110 => 0x2D,
        111 => 0x2E,
        125 => 0x5B,
        126 => 0x5C,
        _ => return None,
    })
}

/// The built-in keyboard's Sym-layer keycodes and the symbols they mean.
fn sym(code: u16) -> Option<char> {
    Some(match code {
        26 => '!',
        27 => '@',
        39 => '#',
        40 => '$',
        41 => '%',
        43 => '^',
        51 => '&',
        52 => '*',
        53 => '(',
        94 => ')',
        55 => '~',
        69 => '`',
        70 => '_',
        71 => '-',
        72 => '+',
        73 => '=',
        74 => '[',
        75 => ']',
        76 => '{',
        77 => '}',
        79 => ';',
        80 => ':',
        81 => '\'',
        82 => '"',
        83 => '<',
        85 => '>',
        86 => '\\',
        89 => '|',
        90 => ',',
        91 => '.',
        92 => '/',
        93 => '?',
        _ => return None,
    })
}

#[derive(Default, Clone, Copy)]
struct Mods {
    shift: bool,
    ctrl: bool,
    alt: bool,
    meta: bool,
}

impl Mods {
    fn update(&mut self, code: u16, down: bool) {
        match code {
            42 | 54 => self.shift = down,
            29 | 97 => self.ctrl = down,
            56 | 100 => self.alt = down,
            125 | 126 => self.meta = down,
            _ => {}
        }
    }
    fn bits(self) -> libc::c_char {
        let mut b: libc::c_char = 0;
        if self.shift {
            b |= ml::MODIFIER_SHIFT;
        }
        if self.ctrl {
            b |= ml::MODIFIER_CTRL;
        }
        if self.alt {
            b |= ml::MODIFIER_ALT;
        }
        if self.meta {
            b |= ml::MODIFIER_META;
        }
        b
    }
}

struct Input {
    device: Device,
    built_in: bool,
}

/// Who has the LCD and the built-in keyboard while the stream plays.
#[derive(Clone, Copy, PartialEq)]
pub enum Mode {
    /// The stream, lent them by the desk. It can hand them back.
    Foreground,
    /// The stream, on its own console.
    Standalone,
    /// The desk. The stream plays on the monitor.
    Background,
}

/// Why forwarding ended.
pub enum Stop {
    Quit,
    Lock { sleep: bool, last: Instant },
    Background,
}

fn scan(open: &mut HashMap<PathBuf, Input>, mode: Mode) {
    for (path, device) in evdev::enumerate() {
        if open.contains_key(&path) {
            continue;
        }
        // Keyboards, mice, and headsets' media buttons (Bluetooth AVRCP or
        // USB HID), so play/pause reaches the host instead of the desk.
        let keys = device.supported_keys().is_some_and(|k| {
            [
                KeyCode::KEY_A,
                KeyCode::BTN_LEFT,
                KeyCode::KEY_PLAYPAUSE,
                KeyCode::KEY_PLAYCD,
                KeyCode::KEY_VOLUMEUP,
            ]
            .into_iter()
            .any(|c| k.contains(c))
        });
        let rel = device
            .supported_relative_axes()
            .is_some_and(|r| r.contains(RelativeAxisCode::REL_X));
        if !keys && !rel {
            continue;
        }
        let built_in = device.name() == Some(BUILT_IN);
        if built_in && mode == Mode::Background {
            continue;
        }
        let mut device = device;
        if device.grab().is_err() {
            continue;
        }
        let _ = device.set_nonblocking(true);
        open.insert(path, Input { device, built_in });
    }
}

/// Forward input until `stop` is set or a key asks for something else. Run
/// on its own thread while the stream is up.
pub fn forward(
    stop: Arc<AtomicBool>,
    mut settings: ui::device::Settings,
    absolute: bool,
    swap: bool,
    (width, height): (i32, i32),
    mode: Mode,
) -> Stop {
    // In the background the LCD, its timers and the lock are the desk's.
    let screen = mode != Mode::Background;
    let (mut x, mut y) = (width / 2, height / 2);
    let mut physical = Mods::default();
    let mut last = Instant::now();
    let mut esc = None::<Instant>;
    // The built-in Tab: a tap goes to the host on release, a hold sleeps.
    let mut tab = None::<Instant>;
    let mut open: HashMap<PathBuf, Input> = HashMap::new();
    let mut mods = Mods::default();
    let mut fn_layer = false;
    let mut dimmed = false;
    let mut blanked = false;
    let mut last_scan = Instant::now() - Duration::from_secs(10);
    // Idle lock and sleep count from the later of the last input and the
    // last moment video went to HDMI: a stream being watched on a monitor
    // keeps Wi-Fi and the VPN up. The LCD still dims and blanks.
    let mut lock_from = last;
    while !stop.load(Ordering::Relaxed) {
        if crate::video::ON_HDMI.load(Ordering::Relaxed) {
            lock_from = Instant::now();
        } else if last > lock_from {
            lock_from = last;
        }
        if screen && let Some(sleep) = ui::device::idle_lock(&settings, lock_from) {
            release_all(mods);
            return Stop::Lock { sleep, last };
        }
        if screen && !dimmed && last.elapsed().as_secs() >= settings.dim as u64 {
            let _ = ui::device::light((settings.brightness / 2).max(1));
            dimmed = true;
        }
        if screen && !blanked && last.elapsed().as_secs() >= settings.blank as u64 {
            let _ = ui::device::blank(true);
            blanked = true;
        }
        if esc.is_some_and(|t| t.elapsed() >= Duration::from_secs(1)) {
            release_all(mods);
            return Stop::Quit;
        }
        if tab.is_some_and(|t| t.elapsed() >= ::input::TAB_HOLD) {
            release_all(mods);
            return Stop::Lock { sleep: true, last };
        }
        if last_scan.elapsed() > Duration::from_secs(2) {
            scan(&mut open, mode);
            last_scan = Instant::now();
        }
        let mut fds: Vec<libc::pollfd> = open
            .values()
            .map(|i| libc::pollfd {
                fd: i.device.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            })
            .collect();
        unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, 100) };
        let mut gone = Vec::new();
        for (path, input) in open.iter_mut() {
            let axes = input.device.supported_relative_axes();
            let hi_v = axes.is_some_and(|a| a.contains(RelativeAxisCode::REL_WHEEL_HI_RES));
            let hi_h = axes.is_some_and(|a| a.contains(RelativeAxisCode::REL_HWHEEL_HI_RES));
            let events: Vec<_> = match input.device.fetch_events() {
                Ok(e) => e.collect(),
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => continue,
                Err(_) => {
                    gone.push(path.clone());
                    continue;
                }
            };
            for ev in events {
                if matches!(
                    ev.destructure(),
                    EventSummary::Key(..)
                        | EventSummary::RelativeAxis(..)
                        | EventSummary::AbsoluteAxis(..)
                ) {
                    last = Instant::now();
                    if screen && (blanked || dimmed) {
                        let _ = ui::device::blank(false);
                        let _ = ui::device::light(settings.brightness);
                        blanked = false;
                        dimmed = false;
                    }
                }
                match ev.destructure() {
                    EventSummary::Key(_, key, value) => {
                        let code = key.code();
                        let down = value != 0;
                        if input.built_in && code == 389 {
                            fn_layer = down;
                            continue;
                        }
                        if input.built_in && fn_layer && code == 57 && value == 1 {
                            release_all(mods);
                            return Stop::Lock { sleep: true, last };
                        }
                        // Fn+Tab gives the deck back to the desk while the
                        // monitor shows the stream. It never reaches the host,
                        // and the desk ignores a Tab it did not see go down.
                        if input.built_in && fn_layer && code == 15 {
                            if value == 1
                                && mode == Mode::Foreground
                                && crate::video::ON_HDMI.load(Ordering::Relaxed)
                            {
                                release_all(mods);
                                return Stop::Background;
                            }
                            continue;
                        }
                        // The stream's audio plays here: volume stays local.
                        if matches!(code, 113..=115) {
                            if value != 0 {
                                let _ = if code == 113 {
                                    if value == 1 {
                                        ui::device::audio(None)
                                    } else {
                                        Ok(())
                                    }
                                } else {
                                    settings.adjust(ui::device::Adjustment::Volume, code == 115)
                                };
                            }
                            continue;
                        }
                        physical.update(code, down);
                        if screen && code == 38 && physical.ctrl && physical.alt && down {
                            release_all(mods);
                            return Stop::Lock { sleep: false, last };
                        }
                        if code == 15 && input.built_in {
                            if value == 1 {
                                tab = Some(Instant::now());
                            }
                            if value == 0 && tab.take().is_some() {
                                key_event(code, 1, mods, true);
                                key_event(code, 0, mods, true);
                            }
                            continue;
                        }
                        if code == 1 && input.built_in {
                            if value == 1 {
                                esc = Some(Instant::now());
                            }
                            if value == 0 && esc.take().is_some() {
                                key_event(code, 1, mods, true);
                                key_event(code, 0, mods, true);
                            }
                            continue;
                        }
                        match code {
                            0x110 => mouse_button(ml::BUTTON_LEFT, down),
                            0x111 => mouse_button(ml::BUTTON_RIGHT, down),
                            0x112 => mouse_button(ml::BUTTON_MIDDLE, down),
                            _ => {
                                let code = match (swap, code) {
                                    (true, 56) => 125,
                                    (true, 125) => 56,
                                    (true, 100) => 126,
                                    (true, 126) => 100,
                                    _ => code,
                                };
                                mods.update(code, down);
                                if down
                                    && code == 16
                                    && physical.ctrl
                                    && physical.alt
                                    && physical.shift
                                {
                                    release_all(mods);
                                    return Stop::Quit;
                                }
                                key_event(code, value, mods, input.built_in);
                            }
                        }
                    }
                    EventSummary::RelativeAxis(_, axis, value) => unsafe {
                        match axis {
                            RelativeAxisCode::REL_X | RelativeAxisCode::REL_Y if absolute => {
                                if axis == RelativeAxisCode::REL_X {
                                    x = x.saturating_add(value).clamp(0, width - 1);
                                } else {
                                    y = y.saturating_add(value).clamp(0, height - 1);
                                }
                                ml::LiSendMousePositionEvent(
                                    x as _,
                                    y as _,
                                    width as _,
                                    height as _,
                                )
                            }
                            RelativeAxisCode::REL_X => {
                                send_chunks(value.into(), |n| ml::LiSendMouseMoveEvent(n, 0))
                            }
                            RelativeAxisCode::REL_Y => {
                                send_chunks(value.into(), |n| ml::LiSendMouseMoveEvent(0, n))
                            }
                            RelativeAxisCode::REL_WHEEL_HI_RES => {
                                send_chunks(value.into(), |n| ml::LiSendHighResScrollEvent(n))
                            }
                            RelativeAxisCode::REL_HWHEEL_HI_RES => {
                                send_chunks(value.into(), |n| ml::LiSendHighResHScrollEvent(n))
                            }
                            RelativeAxisCode::REL_WHEEL if !hi_v => {
                                send_chunks(i64::from(value) * 120, |n| {
                                    ml::LiSendHighResScrollEvent(n)
                                })
                            }
                            RelativeAxisCode::REL_HWHEEL if !hi_h => {
                                send_chunks(i64::from(value) * 120, |n| {
                                    ml::LiSendHighResHScrollEvent(n)
                                })
                            }
                            _ => 0,
                        };
                    },
                    _ => {}
                }
            }
        }
        for path in gone {
            open.remove(&path);
        }
    }
    release_all(mods);
    Stop::Quit
}

fn send_chunks(mut remaining: i64, mut send: impl FnMut(i16) -> i32) -> i32 {
    while remaining != 0 {
        let chunk = remaining.clamp(i16::MIN.into(), i16::MAX.into()) as i16;
        let result = send(chunk);
        if result != 0 {
            return result;
        }
        remaining -= i64::from(chunk);
    }
    0
}

fn mouse_button(button: i32, down: bool) {
    let action = if down {
        ml::BUTTON_ACTION_PRESS
    } else {
        ml::BUTTON_ACTION_RELEASE
    };
    unsafe { ml::LiSendMouseButtonEvent(action, button) };
}

fn key_event(code: u16, value: i32, mods: Mods, built_in: bool) {
    // value: 1 press, 0 release, 2 autorepeat (the host repeats by itself).
    if value == 2 {
        return;
    }
    if built_in && let Some(c) = sym(code) {
        if value == 1 {
            let text = CString::new(c.to_string()).unwrap();
            unsafe { ml::LiSendUtf8TextEvent(text.as_ptr(), 1) };
        }
        return;
    }
    if let Some(k) = vk(code) {
        let action = if value == 1 {
            ml::KEY_ACTION_DOWN
        } else {
            ml::KEY_ACTION_UP
        };
        unsafe { ml::LiSendKeyboardEvent(0x8000u16 as i16 | k as i16, action, mods.bits()) };
    }
}

/// Lift held modifiers so the host is not left with a stuck Ctrl or Alt.
fn release_all(mods: Mods) {
    for (held, vk) in [
        (mods.shift, 0xA0),
        (mods.ctrl, 0xA2),
        (mods.alt, 0xA4),
        (mods.meta, 0x5B),
    ] {
        if held {
            unsafe { ml::LiSendKeyboardEvent(0x8000u16 as i16 | vk, ml::KEY_ACTION_UP, 0) };
        }
    }
}
