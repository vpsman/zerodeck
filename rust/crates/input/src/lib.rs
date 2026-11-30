use evdev::{Device, EventType, KeyCode};
use std::{
    collections::HashSet,
    io::{self, Read, Write},
    os::fd::{AsRawFd, RawFd},
    os::unix::net::UnixStream,
    path::PathBuf,
    sync::{Arc, Mutex, mpsc},
    time::Duration,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Text(char),
    Enter,
    FnEnter,
    Backspace,
    Tab,
    Escape,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    Insert,
    Delete,
    Function(u8),
    Brightness(bool),
    Volume(bool),
    Mute,
    Sleep,
    Modifier,
}
impl Key {
    pub fn menu_arrow(self) -> Self {
        match self {
            Key::Text('f' | 'F') => Key::Up,
            Key::Text('z' | 'Z') => Key::Left,
            Key::Text('x' | 'X') => Key::Down,
            Key::Text('c' | 'C') => Key::Right,
            other => other,
        }
    }
}
#[derive(Clone, Copy, Debug, Default)]
pub struct Modifiers {
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
}
#[derive(Clone, Copy, Debug)]
pub struct Press {
    pub key: Key,
    pub mods: Modifiers,
}

#[derive(Default)]
struct Decoder {
    fn_layer: bool,
    fn_enter: bool,
    mods: Modifiers,
}
impl Decoder {
    fn decode(&mut self, code: u16, value: i32) -> Option<Press> {
        let held = value != 0;
        match code {
            389 => self.fn_layer = held,
            42 | 54 => self.mods.shift = held,
            29 | 97 => self.mods.ctrl = held,
            56 | 100 => self.mods.alt = held,
            _ => {}
        }
        if code == 28 {
            if value == 1 {
                self.fn_enter = self.fn_layer;
            }
            if self.fn_enter {
                self.fn_enter = held;
                return Some(Press {
                    key: Key::FnEnter,
                    mods: self.mods,
                });
            }
        }
        if !held {
            return None;
        }
        use Key::*;
        let key = match code {
            2..=11 => {
                let digits = if self.mods.shift {
                    b"!@#$%^&*()"
                } else {
                    b"1234567890"
                };
                Text(digits[(code - 2) as usize] as char)
            }
            16..=25 | 30..=38 | 44..=50 => {
                let (base, letters): (_, &[u8]) = match code {
                    16..=25 => (16, b"qwertyuiop"),
                    30..=38 => (30, b"asdfghjkl"),
                    _ => (44, b"zxcvbnm"),
                };
                let c = letters[(code - base) as usize] as char;
                Text(if self.mods.shift {
                    c.to_ascii_uppercase()
                } else {
                    c
                })
            }
            224 | 225 => Brightness(code == 225),
            114 | 115 => Volume(code == 115),
            113 => Mute,
            29 | 97 | 42 | 54 | 56 | 100 | 389 | 383 => Modifier,
            1 => Escape,
            14 => Backspace,
            15 => Tab,
            28 => Enter,
            57 if self.fn_layer => Sleep,
            57 => Text(' '),
            59..=68 => Function((code - 58) as u8),
            87 | 88 => Function((code - 76) as u8),
            102 => Home,
            103 => Up,
            104 => PageUp,
            105 => Left,
            106 => Right,
            107 => End,
            108 => Down,
            109 => PageDown,
            110 => Insert,
            111 => Delete,
            // tca8418_keypad_m5stack_keymap.map, indexed by emitted Linux keycode.
            26 => Text('!'),
            27 => Text('@'),
            39 => Text('#'),
            40 => Text('$'),
            41 => Text('%'),
            43 => Text('^'),
            51 => Text('&'),
            52 => Text('*'),
            53 => Text('('),
            94 => Text(')'),
            55 => Text('~'),
            69 => Text('`'),
            70 => Text('_'),
            71 => Text('-'),
            72 => Text('+'),
            73 => Text('='),
            74 => Text('['),
            75 => Text(']'),
            76 => Text('{'),
            77 => Text('}'),
            79 => Text(';'),
            80 => Text(':'),
            81 => Text('\''),
            82 => Text('"'),
            83 => Text('<'),
            85 => Text('>'),
            86 => Text('\\'),
            89 => Text('|'),
            90 => Text(','),
            91 => Text('.'),
            92 => Text('/'),
            93 => Text('?'),
            _ => Modifier,
        };
        Some(Press {
            key,
            mods: self.mods,
        })
    }
}
impl Decoder {
    // The handheld emits dedicated symbol keycodes. USB keyboards use US evdev positions.
    fn usb(&mut self, code: u16, value: i32) -> Option<Key> {
        let press = self.decode(code, value)?;
        if value == 0 {
            return None;
        }
        let pair = match code {
            12 => "-_",
            13 => "=+",
            26 => "[{",
            27 => "]}",
            39 => ";:",
            40 => "'\"",
            41 => "`~",
            43 | 86 => "\\|",
            51 => ",<",
            52 => ".>",
            53 => "/?",
            55 => "**",
            71 => "77",
            72 => "88",
            73 => "99",
            74 => "--",
            75 => "44",
            76 => "55",
            77 => "66",
            78 => "++",
            79 => "11",
            80 => "22",
            81 => "33",
            82 => "00",
            83 => "..",
            98 => "//",
            96 => return (value == 1).then_some(Key::Enter),
            1..=11 | 14..=25 | 28..=38 | 42 | 44..=50 | 54 | 57 => "",
            _ => return None,
        };
        let key = if pair.is_empty() {
            press.key
        } else {
            Key::Text(pair.as_bytes()[usize::from(press.mods.shift)] as char)
        };
        (value == 1 || matches!(key, Key::Backspace | Key::Text(_))).then_some(key)
    }
}
/// Diagnostics: while /run/zerodeck-keylog exists, every built-in keyboard
/// event (kernel timestamp, type, code, value) and the time it was read is
/// appended to /run/zerodeck-keys.log.
fn keylog(events: &[evdev::InputEvent]) {
    if std::fs::metadata("/run/zerodeck-keylog").is_err() {
        return;
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let mut line = format!("read {}.{:06}", now.as_secs(), now.subsec_micros());
    for e in events {
        let t = e
            .timestamp()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default();
        line += &format!(
            " | {}.{:06} {} {} {}",
            t.as_secs(),
            t.subsec_micros(),
            e.event_type().0,
            e.code(),
            e.value()
        );
    }
    use std::os::unix::fs::OpenOptionsExt;
    // It records what is typed: root only.
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open("/run/zerodeck-keys.log")
    {
        let _ = writeln!(f, "{line}");
    }
}
pub struct Keyboard {
    device: Device,
    decoder: Decoder,
}
impl Keyboard {
    /// Held-key repeat for this keyboard (the kernel's, so every reader gets
    /// it): the first repeat after `delay_ms`, then `rate` per second; a rate
    /// of 0 turns repeat off.
    pub fn set_repeat(&mut self, delay_ms: u32, rate: u32) -> io::Result<()> {
        // The kernel's repeat timer fires one tick (4 ms at HZ=250) after the
        // period it's given; ask for that much less so `rate` is what you get.
        let period = 1000u32
            .checked_div(rate)
            .map_or(0, |p| p.saturating_sub(4).max(4));
        self.device.update_auto_repeat(&evdev::AutoRepeat {
            delay: delay_ms,
            period,
        })
    }
    pub fn open() -> io::Result<Self> {
        let (_, mut device) = evdev::enumerate()
            .find(|(_, d)| d.name() == Some("tca8418c"))
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "tca8418c keyboard"))?;
        device.grab()?;
        let mut decoder = Decoder::default();
        let state = device.get_key_state()?;
        decoder.fn_layer = state.contains(KeyCode(389));
        for key in state.iter() {
            decoder.decode(key.0, 1);
        }
        Ok(Self { device, decoder })
    }
    pub fn presses(&mut self) -> io::Result<Vec<Press>> {
        Ok(self
            .presses_with_repeat()?
            .into_iter()
            .filter_map(|(p, _)| (p.key != Key::Modifier).then_some(p))
            .collect())
    }
    pub fn presses_with_repeat(&mut self) -> io::Result<Vec<(Press, bool)>> {
        Ok(self
            .transitions()?
            .into_iter()
            .filter_map(|(mut p, value)| {
                if p.key == Key::FnEnter {
                    p.key = Key::Enter;
                }
                (value != 0).then_some((p, value == 2))
            })
            .collect())
    }
    /// Includes Fn+Enter release for push-to-talk. Values are release, press and repeat (0, 1, 2).
    pub fn transitions(&mut self) -> io::Result<Vec<(Press, i32)>> {
        let events: Vec<_> = self.device.fetch_events()?.collect();
        keylog(&events);
        Ok(events
            .into_iter()
            .filter(|e| e.event_type() == EventType::KEY)
            .filter_map(|e| {
                self.decoder
                    .decode(e.code(), e.value())
                    .map(|press| (press, e.value()))
            })
            .collect())
    }
}
impl AsRawFd for Keyboard {
    fn as_raw_fd(&self) -> RawFd {
        self.device.as_raw_fd()
    }
}
impl Drop for Keyboard {
    fn drop(&mut self) {
        let _ = self.device.ungrab();
    }
}

/// Volume and mute buttons on every other input device: headsets (Bluetooth
/// AVRCP through uinput, USB HID) and media keys on external keyboards. They
/// are read without grabbing, so a stream or the lock screen can take a
/// device over by grabbing it. Each device has a reader thread; `fd` becomes
/// readable when presses are waiting.
pub struct MediaKeys {
    keys: mpsc::Receiver<Key>,
    wake: UnixStream,
}
impl MediaKeys {
    pub fn start() -> io::Result<Self> {
        let (wake, notify) = UnixStream::pair()?;
        wake.set_nonblocking(true)?;
        let (tx, keys) = mpsc::channel();
        let open = Arc::new(Mutex::new(HashSet::<PathBuf>::new()));
        std::thread::spawn(move || {
            loop {
                for (path, mut device) in evdev::enumerate() {
                    if device.name() == Some("tca8418c")
                        || !device.supported_keys().is_some_and(|k| {
                            k.contains(KeyCode::KEY_VOLUMEUP) || k.contains(KeyCode::KEY_MUTE)
                        })
                        || !open.lock().unwrap().insert(path.clone())
                    {
                        continue;
                    }
                    let (tx, open, mut notify) = (tx.clone(), open.clone(), notify.try_clone());
                    std::thread::spawn(move || {
                        while let Ok(events) = device.fetch_events() {
                            for e in events {
                                // Presses and auto-repeat, for holding a volume button.
                                if e.event_type() != EventType::KEY || e.value() == 0 {
                                    continue;
                                }
                                let key = match e.code() {
                                    115 => Key::Volume(true),
                                    114 => Key::Volume(false),
                                    113 if e.value() == 1 => Key::Mute,
                                    _ => continue,
                                };
                                if tx.send(key).is_err() {
                                    return;
                                }
                                if let Ok(n) = &mut notify {
                                    let _ = n.write(&[1]);
                                }
                            }
                        }
                        open.lock().unwrap().remove(&path);
                    });
                }
                std::thread::sleep(Duration::from_secs(2));
            }
        });
        Ok(Self { keys, wake })
    }
    /// Presses since the last call.
    pub fn presses(&self) -> Vec<Key> {
        let mut buf = [0; 64];
        while matches!((&self.wake).read(&mut buf), Ok(n) if n > 0) {}
        self.keys.try_iter().collect()
    }
}
impl AsRawFd for MediaKeys {
    fn as_raw_fd(&self) -> RawFd {
        self.wake.as_raw_fd()
    }
}

/// Additional keyboards are grabbed while the lock owns input. The VT guard
/// also disables console translation during USB hotplug and device discovery.
#[derive(Default)]
pub struct LockKeyboards(Vec<(std::path::PathBuf, Device, Decoder)>);
impl LockKeyboards {
    pub fn refresh(&mut self) -> io::Result<()> {
        self.0.retain(|(p, _, _)| p.exists());
        for (p, mut device) in evdev::enumerate() {
            if device.name() == Some("tca8418c")
                || self.0.iter().any(|(path, _, _)| path == &p)
                || device.supported_keys().is_none()
            {
                continue;
            }
            device.grab()?;
            let mut decoder = Decoder::default();
            for code in device.get_key_state()?.iter() {
                decoder.usb(code.0, 1);
            }
            self.0.push((p, device, decoder));
        }
        Ok(())
    }
    pub fn disconnected(&mut self, index: usize) {
        self.0.remove(index);
    }
    pub fn fds(&self) -> impl Iterator<Item = RawFd> + '_ {
        self.0.iter().map(|(_, d, _)| d.as_raw_fd())
    }
    pub fn read(&mut self, i: usize) -> io::Result<Vec<Key>> {
        let (_, device, decoder) = &mut self.0[i];
        Ok(device
            .fetch_events()?
            .filter(|e| e.event_type() == EventType::KEY)
            .filter_map(|e| decoder.usb(e.code(), e.value()))
            .collect())
    }
}

#[test]
fn fn_space_follows_the_kernel_layer() {
    let mut decoder = Decoder::default();
    decoder.decode(389, 1);
    assert_eq!(decoder.decode(57, 1).unwrap().key, Key::Sleep);
    decoder.decode(389, 0);
    assert_eq!(decoder.decode(57, 1).unwrap().key, Key::Text(' '));
}

#[test]
fn fn_enter_stays_latched_until_enter_release() {
    let mut decoder = Decoder::default();
    decoder.decode(389, 1);
    assert_eq!(decoder.decode(28, 1).unwrap().key, Key::FnEnter);
    decoder.decode(389, 0);
    assert_eq!(decoder.decode(28, 2).unwrap().key, Key::FnEnter);
    assert_eq!(decoder.decode(28, 0).unwrap().key, Key::FnEnter);
    assert_eq!(decoder.decode(28, 1).unwrap().key, Key::Enter);
    assert!(decoder.decode(28, 0).is_none());
}

#[test]
fn external_symbols_repeat_and_modifiers() {
    let mut d = Decoder::default();
    d.usb(42, 1);
    assert_eq!(d.usb(30, 1), Some(Key::Text('A')));
    assert_eq!(d.usb(26, 1), Some(Key::Text('{')));
    d.usb(42, 0);
    assert_eq!(d.usb(26, 1), Some(Key::Text('[')));
    assert_eq!(d.usb(14, 2), Some(Key::Backspace));
    assert_eq!(d.usb(28, 2), None);
}
