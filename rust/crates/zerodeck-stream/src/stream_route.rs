use evdev::{Device, SwitchCode};
use std::{
    fs::{self, File},
    io,
    os::{fd::AsRawFd, unix::fs::symlink},
    sync::mpsc,
    thread,
    time::Duration,
};

const STREAM: &str = "/run/pipewire/stream-audio";
const JACK: &str = "/run/pipewire/stream-jack";

pub struct Guard {
    _speaker: File,
    stop: mpsc::Sender<()>,
    monitor: Option<thread::JoinHandle<()>>,
}

impl Guard {
    pub fn open() -> io::Result<Self> {
        let card = fs::canonicalize("/proc/asound/ES8389Audio")?;
        let index = card
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(|n| n.strip_prefix("card"))
            .ok_or_else(|| io::Error::other("missing ES8389 card index"))?;
        let speaker = File::open(format!("/dev/snd/hwC{index}D0"))?;
        let target = format!("/proc/{}/fd/{}", std::process::id(), speaker.as_raw_fd());
        // A killed client leaves dangling links. The exclusive guard serializes cleanup.
        for marker in [STREAM, JACK] {
            match fs::remove_file(marker) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => (),
                result => result?,
            }
        }
        let jack = evdev::enumerate()
            .map(|(_, d)| d)
            .find(|d| d.name() == Some("ES8389-Audio Headphones"));
        let plugged = |d: &Option<Device>| {
            d.as_ref()
                .and_then(|d| d.get_switch_state().ok())
                .is_some_and(|s| s.contains(SwitchCode::SW_HEADPHONE_INSERT))
        };
        if plugged(&jack) {
            symlink(&target, JACK)?;
        }
        symlink(&target, STREAM)?;
        let (stop, rx) = mpsc::channel();
        let monitor = thread::spawn(move || {
            while rx.recv_timeout(Duration::from_millis(100))
                == Err(mpsc::RecvTimeoutError::Timeout)
            {
                if plugged(&jack) {
                    if !std::path::Path::new(JACK).exists() {
                        let _ = symlink(&target, JACK);
                    }
                } else {
                    let _ = fs::remove_file(JACK);
                }
            }
        });
        Ok(Self {
            _speaker: speaker,
            stop,
            monitor: Some(monitor),
        })
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        let _ = self.stop.send(());
        if let Some(worker) = self.monitor.take() {
            let _ = worker.join();
        }
        for marker in [JACK, STREAM] {
            let _ = fs::remove_file(marker);
        }
    }
}
