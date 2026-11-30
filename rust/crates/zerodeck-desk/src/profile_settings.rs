use serde_json::Value;
use std::io;
pub fn run(tool: &str, args: &[&str]) -> io::Result<String> {
    let result = ui::device::timed(tool, "5")
        .env("PIPEWIRE_RUNTIME_DIR", "/run/pipewire")
        .args(args)
        .output()?;
    if !result.status.success() {
        return Err(io::Error::other(format!(
            "{tool}: {}",
            String::from_utf8_lossy(&result.stderr).trim()
        )));
    }
    Ok(String::from_utf8_lossy(&result.stdout).into_owned())
}
const PROFILES: &str = "zerodeck.bluetooth.profiles";

pub fn profile_modes() -> io::Result<serde_json::Map<String, Value>> {
    let output = run("wpctl", &["settings", PROFILES])?;
    let json = output
        .trim()
        .strip_prefix("Value: ")
        .ok_or_else(|| io::Error::other("Bluetooth profile settings unavailable"))?;
    serde_json::Deserializer::from_str(json)
        .into_iter()
        .next()
        .ok_or_else(|| io::Error::other("Missing profile settings"))?
        .map_err(Into::into)
}

pub fn set_profile_mode(card: &str, mode: &str) -> io::Result<()> {
    let mut modes = profile_modes()?;
    modes.insert(card.to_owned(), mode.into());
    run(
        "wpctl",
        &[
            "settings",
            "--save",
            PROFILES,
            &serde_json::to_string(&modes)?,
        ],
    )
    .map(drop)
}
