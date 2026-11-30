//! Global stream preferences shared by the picker and standalone client.
use crate::hosts::{dir, write_private};
use std::{fs, io};

pub const KEYS: [&str; 8] = [
    "size",
    "fps",
    "bitrate",
    "audio",
    "sops",
    "mouse",
    "swap-alt-meta",
    "stats",
];
pub const SIZES: &[&str] = &[
    "auto",
    "640x340",
    "1280x680",
    "1280x720",
    "1280x800",
    "1600x900",
    "1680x1050",
    "1920x1080",
    "1920x1200",
];
pub const LABELS: [&str; 8] = [
    "Resolution",
    "Frame rate",
    "Bitrate",
    "Audio",
    "Optimize games",
    "Mouse",
    "Swap Alt / Meta",
    "Stats",
];
#[derive(Clone)]
pub struct Preferences {
    values: [String; 8],
}
impl Default for Preferences {
    fn default() -> Self {
        Self {
            values: [
                "auto", "auto", "auto", "device", "off", "relative", "off", "off",
            ]
            .map(String::from),
        }
    }
}
fn choices(key: &str) -> &'static [&'static str] {
    match key {
        "size" => SIZES,
        "fps" => &["auto", "30", "60"],
        "audio" => &["device", "host", "mute"],
        "mouse" => &["relative", "absolute"],
        _ => &["off", "on"],
    }
}
fn size(value: &str) -> Option<(i32, i32)> {
    let (w, h) = value.split_once('x')?;
    let (w, h) = (w.parse().ok()?, h.parse().ok()?);
    ((32..=1920).contains(&w) && (32..=1920).contains(&h) && w % 2 == 0 && h % 2 == 0)
        .then_some((w, h))
}
impl Preferences {
    pub fn get(&self, key: &str) -> &str {
        &self.values[KEYS
            .iter()
            .position(|&k| k == key)
            .expect("known preference")]
    }
    pub fn set(&mut self, key: &str, value: &str) -> Result<(), String> {
        let index = KEYS
            .iter()
            .position(|&k| k == key)
            .ok_or_else(|| format!("unknown option {key}"))?;
        let valid = match key {
            "size" => value == "auto" || size(value).is_some(),
            "bitrate" => {
                value == "auto"
                    || value
                        .parse::<i32>()
                        .is_ok_and(|v| (500..=20000).contains(&v))
            }
            _ => choices(key).contains(&value),
        };
        if !valid {
            return Err(format!("invalid {key}: {value}"));
        }
        self.values[index] = value.into();
        Ok(())
    }
    pub fn step(&mut self, index: usize, dir: i32) {
        let key = KEYS[index];
        let current = self.get(key);
        self.values[index] = if key == "bitrate" {
            let n = current.parse::<i32>().unwrap_or(0) / 500;
            let n = (n + dir).rem_euclid(41) * 500;
            if n == 0 { "auto".into() } else { n.to_string() }
        } else {
            let values = choices(key);
            let i = values.iter().position(|&v| v == current).unwrap_or(0) as i32;
            values[(i + dir).rem_euclid(values.len() as i32) as usize].into()
        };
    }
    pub fn load() -> io::Result<Self> {
        let mut prefs = Self::default();
        match fs::read_to_string(dir().join("settings")) {
            Ok(text) => {
                for line in text.lines() {
                    if let Some((key, value)) = line.split_once('=') {
                        let _ = prefs.set(key, value);
                    }
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e),
        }
        Ok(prefs)
    }
    pub fn save(&self) -> io::Result<()> {
        let text = KEYS
            .iter()
            .zip(&self.values)
            .map(|(k, v)| format!("{k}={v}\n"))
            .collect::<String>();
        write_private(&dir(), &dir().join("settings"), text.as_bytes())
    }
    pub fn mode(&self, display: (i32, i32, i32)) -> (i32, i32, i32, i32) {
        let fps = self.get("fps").parse().unwrap_or(display.2);
        let (w, h) = size(self.get("size")).unwrap_or_else(|| {
            // Auto streams at the output mode (at most 1920 on the long side).
            let (w, h, _) = display;
            let divisor = w.max(h).max(1920);
            ((w * 1920 / divisor) & !1, (h * 1920 / divisor) & !1)
        });
        let bitrate = self
            .get("bitrate")
            .parse()
            .unwrap_or_else(|_| auto_bitrate(w * h, fps));
        (w, h, fps, bitrate)
    }
}
// Moonlight Qt interpolates Mbps at 30 fps by pixel count, then scales by fps.
fn auto_bitrate(pixels: i32, fps: i32) -> i32 {
    let table = [
        (640 * 360, 1.),
        (854 * 480, 2.),
        (1280 * 720, 5.),
        (1920 * 1080, 10.),
        (2560 * 1440, 20.),
    ];
    let mut mbps = 1.;
    for pair in table.windows(2) {
        let [(a, low), (b, high)] = [pair[0], pair[1]];
        mbps = low + (high - low) * f64::from((pixels - a).clamp(0, b - a)) / f64::from(b - a);
        if pixels <= b {
            break;
        }
    }
    ((mbps * f64::from(fps) / 30.).round() as i32 * 1000).min(20000)
}
#[test]
fn resolution_and_rate() {
    let mut p = Preferences::default();
    assert_eq!(p.mode((1280, 720, 60)), (1280, 720, 60, 10000));
    assert_eq!(p.mode((1920, 1080, 60)).0, 1920);
    assert_eq!(p.mode((1280, 680, 30)).0, 1280);
    p.set("fps", "30").unwrap();
    assert_eq!(p.mode((1920, 1080, 60)).2, 30);
    p.set("size", "1920x1080").unwrap();
    p.set("fps", "60").unwrap();
    assert_eq!(p.mode((1280, 680, 30)), (1920, 1080, 60, 20000));
    assert!(p.set("size", "2560x1440").is_err());
}
