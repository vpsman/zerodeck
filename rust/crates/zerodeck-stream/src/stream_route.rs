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

const SPEAKER: &str = "/run/pipewire/stream-speaker";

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
        for marker in [STREAM, JACK, SPEAKER] {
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
        let dump = std::process::Command::new("pw-dump").output()?;
        if !dump.status.success() {
            return Err(io::Error::other("Cannot read PipeWire device preferences"));
        }
        let nodes: Vec<serde_json::Value> = serde_json::from_slice(&dump.stdout)?;
        use zerodeck_stream::route_settings::{
            JACK_MIC_PIN, SPEAKER_PIN, Settings, configured_node,
        };
        let codec_mic = std::path::Path::new(JACK_MIC_PIN).exists()
            && configured_node(&nodes, true).is_some_and(|s| s.starts_with("alsa_input.es8389."));
        let codec_speaker = std::path::Path::new(SPEAKER_PIN).exists()
            && configured_node(&nodes, false).is_some_and(|s| s.starts_with("alsa_output.es8389."));
        let flags = u64::from(Settings::load()?.speaker_enabled || codec_speaker)
            | (u64::from(codec_mic) << 1);
        // _IO('Z', 1) on the exclusive ES8389 guard. Release restores jack policy.
        if unsafe { libc::ioctl(speaker.as_raw_fd(), 0x5a01, flags) } < 0 {
            return Err(io::Error::last_os_error());
        }
        if plugged(&jack) {
            symlink(&target, JACK)?;
        }
        if flags & 1 != 0 {
            symlink(&target, SPEAKER)?;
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
        for marker in [JACK, SPEAKER, STREAM] {
            let _ = fs::remove_file(marker);
        }
    }
}
