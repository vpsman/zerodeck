//! Shared paths for the network manager and the desk.
use std::path::{Path, PathBuf};

pub const DIR: &str = "/data/zerodeck/network";
pub const RADIO_OFF: &str = "/data/zerodeck/network/wifi-off";
pub const ASSOCIATION: &str = "/run/zerodeck/wifi-ssid";

pub fn ethernet_profile(ifname: &str) -> PathBuf {
    let path = Path::new(DIR).join(ifname);
    if path.exists() {
        path
    } else {
        Path::new(DIR).join("ethernet")
    }
}

/// Both wpa_cli STATUS and the desk use the supplicant's escaped SSID.
/// Hex preserves case, whitespace and separators. Split long escaped names.
pub fn wifi_profile(ssid: &str) -> PathBuf {
    let mut path = Path::new(DIR).join("wifi");
    for chunk in ssid.as_bytes().chunks(48) {
        path.push(chunk.iter().map(|b| format!("{b:02x}")).collect::<String>());
    }
    path.join("ip")
}

#[test]
fn wifi_profile_names_preserve_distinct_ssids() {
    assert_ne!(wifi_profile("desk/office"), wifi_profile("desk-office"));
    assert_ne!(wifi_profile("Desk"), wifi_profile("desk"));
    assert_ne!(wifi_profile("desk"), wifi_profile("desk "));
    assert!(wifi_profile("../").starts_with(Path::new(DIR).join("wifi")));
    assert!(
        !wifi_profile("../")
            .components()
            .any(|c| c == std::path::Component::ParentDir)
    );
}
