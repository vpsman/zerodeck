//! Hold the changed sysfs values until wake, including error and shutdown paths.
use std::{
    fs, io,
    path::{Path, PathBuf},
};

#[derive(Default)]
pub(super) struct Power(Vec<(PathBuf, String)>);

impl Power {
    fn set(&mut self, path: impl AsRef<Path>, value: &str) -> io::Result<()> {
        let path = path.as_ref();
        let old = fs::read_to_string(path)?;
        if old.trim() != value {
            fs::write(path, value)?;
            self.0.push((path.to_owned(), old));
        }
        Ok(())
    }
    pub fn enter() -> io::Result<Self> {
        let mut power = Self::default();
        power.set("/sys/class/backlight/backlight/brightness", "0")?;
        // fb_blank is write-only on some fbdev drivers.
        let fb = fs::canonicalize("/dev/fb_lcd")?;
        let name = fb
            .file_name()
            .ok_or_else(|| io::Error::other("invalid LCD framebuffer"))?;
        let blank = Path::new("/sys/class/graphics").join(name).join("blank");
        fs::write(&blank, "4")?;
        power.0.push((blank, "0".into()));
        for entry in fs::read_dir("/sys/class/rfkill")? {
            let dir = entry?.path();
            if matches!(
                fs::read_to_string(dir.join("type"))?.trim(),
                "wlan" | "bluetooth"
            ) {
                power.set(dir.join("soft"), "1")?;
            }
        }
        for entry in fs::read_dir("/sys/devices/system/cpu/cpufreq")? {
            let dir = entry?.path();
            if dir.join("scaling_governor").exists() {
                power.set(dir.join("scaling_governor"), "powersave")?;
            }
        }
        Ok(power)
    }
}
impl Drop for Power {
    fn drop(&mut self) {
        for (path, old) in self.0.drain(..).rev() {
            if let Err(e) = fs::write(&path, old.trim()) {
                eprintln!("restore {}: {e}", path.display());
            }
        }
    }
}

#[test]
fn sleep_preserves_a_user_blocked_radio() {
    let path = std::env::temp_dir().join(format!("zerodeck-radio-test-{}", std::process::id()));
    for initial in ["0", "1"] {
        fs::write(&path, initial).unwrap();
        let mut sleep = Power::default();
        sleep.set(&path, "1").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "1");
        drop(sleep);
        assert_eq!(fs::read_to_string(&path).unwrap(), initial);
    }
    fs::remove_file(path).unwrap();
}
