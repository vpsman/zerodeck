use serde_json::Value;
use std::{
    io::{self, Write},
    process::Stdio,
};
pub use zerodeck_desk::profile_settings::run;
use zerodeck_desk::profile_settings::{profile_modes, set_profile_mode};

#[derive(Clone)]
pub struct Profile {
    pub card: String,
    pub mode: String,
    pub active: String,
}

impl Profile {
    pub fn next(&self) -> io::Result<()> {
        let next = match self.mode.as_str() {
            "music" | "recovered" => "headset",
            "headset" => "automatic",
            _ => "music",
        };
        set_profile_mode(&self.card, next)
    }

    pub fn label(&self) -> &str {
        match self.mode.as_str() {
            "headset" => "Headset",
            "recovered" => "Music (call failed)",
            "automatic" => "Automatic",
            _ => "Music",
        }
    }
}

#[derive(Clone)]
pub struct Node {
    pub id: u32,
    pub label: String,
    pub codec_jack: Option<bool>,
    pub profile: Option<Profile>,
    pub active: bool,
    pub pinned_usb: bool,
    pub volume: String,
    pub level: i32,
}
use zerodeck_stream::route_settings::configured_node;

#[test]
fn pins_are_directional() {
    let metadata = serde_json::json!({"props":{"metadata.name":"default"}, "metadata":[
        {"subject":0,"key":"default.audio.source","value":{"name":"automatic"}},
        {"subject":0,"key":"default.configured.audio.sink","value":{"name":"usb"}}]});
    let data = [metadata];
    assert_eq!(configured_node(&data, false), Some("usb"));
    assert_eq!(configured_node(&data, true), None);
}

pub fn nodes(input: bool) -> io::Result<Vec<Node>> {
    let data: Vec<Value> = serde_json::from_str(&run("pw-dump", &[])?)?;
    let default = run(
        "wpctl",
        &[
            "inspect",
            if input {
                "@DEFAULT_AUDIO_SOURCE@"
            } else {
                "@DEFAULT_AUDIO_SINK@"
            },
        ],
    )
    .unwrap_or_default();
    let jack = run(
        "amixer",
        &[
            "-c",
            "ES8389Audio",
            "cget",
            "iface=CARD,name=Headphones Jack",
        ],
    )
    .unwrap_or_default();
    let mut nodes = Vec::new();
    for item in &data {
        let p = &item["info"]["props"];
        if p["media.class"] != if input { "Audio/Source" } else { "Audio/Sink" } {
            continue;
        }
        let Some(name) = p["node.name"].as_str() else {
            continue;
        };
        let id = item["id"].as_u64().unwrap_or(0) as u32;
        let card = data.iter().find(|obj| {
            obj["type"] == "PipeWire:Interface:Device"
                && obj["id"].as_u64().is_some_and(|id| {
                    let device = &p["device.id"];
                    device.as_u64() == Some(id)
                        || device.as_str().and_then(|s| s.parse().ok()) == Some(id)
                })
        });
        let headset = card.filter(|obj| {
            obj["info"]["props"]["device.api"] == "bluez5"
                && obj["info"]["params"]["EnumProfile"]
                    .as_array()
                    .is_some_and(|profiles| {
                        profiles.iter().any(|p| {
                            p["name"]
                                .as_str()
                                .is_some_and(|s| s.starts_with("headset-head-unit"))
                        })
                    })
        });
        let profile = if let Some(obj) = headset.filter(|_| !input) {
            let card = obj["info"]["props"]["device.name"]
                .as_str()
                .unwrap_or_default();
            let modes = profile_modes()?;
            let mode = modes.get(card).and_then(Value::as_str).unwrap_or("music");
            let codec = p["api.bluez5.codec"].as_str().unwrap_or("unknown codec");
            let hfp = obj["info"]["params"]["Profile"][0]["name"]
                .as_str()
                .is_some_and(|name| name.starts_with("headset-head-unit"));
            Some(Profile {
                card: card.into(),
                mode: mode.into(),
                active: format!(
                    "{} {}",
                    if hfp { "HFP" } else { "A2DP" },
                    codec.to_ascii_uppercase()
                ),
            })
        } else {
            None
        };
        let card = card.map(|obj| &obj["info"]["props"]);
        let usb_label;
        let bt_label;
        let label = if let Some(props) = card.filter(|props| props["device.bus"] == "usb") {
            let product = props["device.product.name"]
                .as_str()
                .or_else(|| props["device.description"].as_str())
                .or_else(|| p["node.description"].as_str())
                .unwrap_or("Audio device");
            // Many headsets already call themselves "USB Audio".
            usb_label = if product
                .get(..4)
                .is_some_and(|p| p.eq_ignore_ascii_case("usb "))
            {
                product.to_string()
            } else {
                format!("USB {product}")
            };
            &usb_label
        } else if input && headset.is_some() {
            bt_label = format!(
                "{} (call quality)",
                p["node.description"].as_str().unwrap_or("Headset mic")
            );
            &bt_label
        } else if name.starts_with("alsa_output.vc4-hdmi.") {
            if !std::fs::read_dir("/sys/class/drm")?.flatten().any(|d| {
                d.file_name().to_string_lossy().contains("-HDMI-")
                    && std::fs::read_to_string(d.path().join("status"))
                        .is_ok_and(|s| s.trim() == "connected")
            }) {
                continue;
            }
            "HDMI"
        } else if name.starts_with("alsa_input.es8389.") || name.starts_with("alsa_output.es8389.")
        {
            match (
                input,
                jack.contains("values=on"),
                jack.contains("values=off"),
            ) {
                (true, true, _) => "Headset jack mic",
                (true, _, _) => "Built-in mic",
                (false, true, _) => "Built-in: headphones",
                (false, _, true) => "Built-in: speaker",
                _ => "Built-in: jack unknown",
            }
        } else {
            p["node.description"].as_str().unwrap_or(name)
        };
        let volume = run("wpctl", &["get-volume", &id.to_string()])?;
        let level = volume
            .split_whitespace()
            .nth(1)
            .and_then(|v| v.parse::<f32>().ok())
            .unwrap_or_default();
        nodes.push(Node {
            id,
            label: label.into(),
            codec_jack: if name.starts_with("alsa_input.es8389.")
                || name.starts_with("alsa_output.es8389.")
            {
                if jack.contains("values=on") {
                    Some(true)
                } else if jack.contains("values=off") {
                    Some(false)
                } else {
                    None
                }
            } else {
                None
            },
            profile,
            pinned_usb: card.is_some_and(|p| p["device.bus"] == "usb")
                && configured_node(&data, input) == Some(name),
            active: default.starts_with(&format!("id {id},")),
            level: (level * 100.).round() as i32,
            volume: if volume.contains("MUTED") {
                "Muted".into()
            } else {
                format!("{}%", (level * 100.).round())
            },
        });
    }
    Ok(nodes)
}
pub fn test_sound() -> io::Result<()> {
    let mut child = ui::device::timed("aplay", "3")
        .args([
            "-q", "-D", "default", "-t", "raw", "-f", "S16_LE", "-r", "48000", "-c", "2",
        ])
        .stdin(Stdio::piped())
        .spawn()?;
    let mut samples = Vec::with_capacity(96000);
    for n in 0..24000 {
        let t = n as f32 / 48000.;
        let f = if n < 12000 { 660. } else { 880. };
        let env = ((n % 12000).min(11999 - n % 12000) as f32 / 480.).min(1.);
        let v = ((t * f * std::f32::consts::TAU).sin() * 8000. * env) as i16;
        for _ in 0..2 {
            samples.extend(v.to_le_bytes())
        }
    }
    let sent = child.stdin.take().unwrap().write_all(&samples);
    let status = child.wait()?;
    sent?;
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other("Playback failed"))
    }
}
