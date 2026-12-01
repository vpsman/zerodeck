//! Stream preferences shared by the desk, stream client and WirePlumber.
use serde::{Deserialize, Serialize};
use std::{fs, io, path::Path};

const PATH: &str = "/data/zerodeck/stream-routing.conf";

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Route {
    Jack,
    Bluetooth,
    Usb,
    Internal,
}

impl Route {
    pub fn label(self, input: bool) -> &'static str {
        match self {
            Self::Jack if input => "Jack mic (manual only)",
            Self::Jack => "3.5 mm jack",
            Self::Bluetooth => "Bluetooth",
            Self::Usb => "USB-C",
            Self::Internal if input => "Built-in mic",
            Self::Internal => "Built-in speaker",
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub microphone: [Route; 4],
    pub playback: [Route; 4],
    pub speaker_enabled: bool,
}

impl Default for Settings {
    fn default() -> Self {
        use Route::*;
        let order = [Jack, Bluetooth, Usb, Internal];
        Self {
            microphone: order,
            playback: order,
            speaker_enabled: false,
        }
    }
}

impl Settings {
    pub fn load() -> io::Result<Self> {
        match fs::read(PATH) {
            Ok(bytes) => {
                let mut settings: Self = serde_json::from_slice(&bytes)?;
                for order in [&mut settings.microphone, &mut settings.playback] {
                    if order
                        .iter()
                        .enumerate()
                        .any(|(i, entry)| order[..i].contains(entry))
                    {
                        *order = Self::default().playback;
                    }
                }
                Ok(settings)
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e),
        }
    }

    pub fn save(&self) -> io::Result<()> {
        let path = Path::new(PATH);
        fs::create_dir_all(path.parent().unwrap())?;
        let tmp = path.with_extension("new");
        fs::write(&tmp, serde_json::to_vec(self)?)?;
        fs::rename(tmp, path)
    }
}

pub fn configured_node(data: &[serde_json::Value], input: bool) -> Option<&str> {
    let key = if input {
        "default.configured.audio.source"
    } else {
        "default.configured.audio.sink"
    };
    data.iter()
        .find(|obj| obj["props"]["metadata.name"] == "default")?["metadata"]
        .as_array()?
        .iter()
        .find(|m| m["subject"] == 0 && m["key"] == key)?["value"]["name"]
        .as_str()
}

// PipeWire persists a node name. The codec's two physical ports share it.
pub const JACK_MIC_PIN: &str = "/data/zerodeck/jack-mic-pin";
pub const SPEAKER_PIN: &str = "/data/zerodeck/speaker-pin";

pub fn remember_codec_port(input: bool, jack: bool) -> io::Result<()> {
    let path = Path::new(if input { JACK_MIC_PIN } else { SPEAKER_PIN });
    if input == jack {
        fs::create_dir_all(path.parent().unwrap())?;
        fs::write(path, [])?;
    } else if let Err(e) = fs::remove_file(path)
        && e.kind() != io::ErrorKind::NotFound
    {
        return Err(e);
    }
    Ok(())
}
