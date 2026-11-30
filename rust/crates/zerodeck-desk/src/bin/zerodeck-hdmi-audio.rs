use std::{fs, io};

fn eld_supports_audio(text: &str) -> bool {
    let field = |name: &str| {
        text.lines().find_map(|s| {
            let mut words = s.split_whitespace();
            (words.next()? == name).then(|| words.next()).flatten()
        })
    };
    match (field("monitor_present"), field("eld_valid")) {
        (Some("1"), Some("1")) => true,
        // The VC4 ASoC codec exports snd_parsed_hdmi_eld without HDA's flags.
        (None, None) => {
            matches!(field("eld_version"), Some("[0x2]" | "[0x1f]"))
                && field("sad_count")
                    .and_then(|n| n.parse::<usize>().ok())
                    .is_some_and(|n| n > 0)
        }
        _ => false,
    }
}

fn connected_edid() -> Option<Vec<u8>> {
    fs::read_dir("/sys/class/drm")
        .into_iter()
        .flatten()
        .flatten()
        .find_map(|e| {
            (e.file_name().to_string_lossy().contains("-HDMI-")
                && fs::read_to_string(e.path().join("status"))
                    .is_ok_and(|s| s.trim() == "connected"))
            .then(|| fs::read(e.path().join("edid")).ok())
            .flatten()
            .filter(|edid| !edid.is_empty())
        })
}

fn hdmi_audio() -> bool {
    std::fs::read_dir("/proc/asound")
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("card"))
        .flat_map(|e| fs::read_dir(e.path()).into_iter().flatten().flatten())
        .filter(|e| e.file_name().to_string_lossy().starts_with("eld#"))
        .any(|e| fs::read_to_string(e.path()).is_ok_and(|s| eld_supports_audio(&s)))
}

fn main() -> io::Result<()> {
    let marker = std::path::Path::new("/run/pipewire/hdmi-audio");
    let mut previous = None;
    let mut next_probe = std::time::Instant::now();
    loop {
        let edid = connected_edid();
        let now = std::time::Instant::now();
        if previous != edid || now >= next_probe {
            let ready = edid.is_some() && hdmi_audio();
            previous = edid;
            next_probe = now + std::time::Duration::from_secs(60);
            if ready != marker.exists() {
                if ready {
                    std::fs::write(marker, [])?;
                } else {
                    std::fs::remove_file(marker)?;
                }
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
}

#[test]
fn eld_formats() {
    assert!(eld_supports_audio("eld_valid 1\nmonitor_present 1"));
    assert!(!eld_supports_audio("eld_valid 0\nmonitor_present 1"));
    assert!(!eld_supports_audio(
        "eld_version [0x0] reserved\nsad_count 0"
    ));
    assert!(eld_supports_audio(
        "eld_version [0x2] CEA-861D\nsad_count 1"
    ));
}
