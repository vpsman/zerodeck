//! wg-quick / awg-quick style config files: the keys `awg setconf` takes,
//! and the ones the quick scripts handle themselves (addresses, DNS, MTU),
//! which we handle instead. Unknown keys are dropped (with a note) rather
//! than failing, since configs from other apps carry extra keys.

/// Keys `awg setconf` accepts in [Interface] (amneziawg-tools 3.1).
const INTERFACE_KEYS: &[&str] = &[
    "PrivateKey",
    "ListenPort",
    "FwMark",
    "Jc",
    "Jmin",
    "Jmax",
    "S1",
    "S2",
    "S3",
    "S4",
    "H1",
    "H2",
    "H3",
    "H4",
    "I1",
    "I2",
    "I3",
    "I4",
    "I5",
    "HeaderProtectionKey",
    "ContentPaddingAddition",
    "RekeyAfterTime",
    "RekeyTimeout",
    "RejectAfterTime",
    "KeepaliveTimeout",
    "MaxHandshakeAttempts",
    "RandomTrailers",
    "DisableCookies",
];
/// Keys `awg setconf` accepts in [Peer].
const PEER_KEYS: &[&str] = &[
    "PublicKey",
    "PresharedKey",
    "Endpoint",
    "AllowedIPs",
    "PersistentKeepalive",
    "AdvancedSecurity",
];
/// AmneziaWG's obfuscation keys: any of them makes the server an AWG one.
const OBFUSCATION: &[&str] = &[
    "Jc",
    "Jmin",
    "Jmax",
    "S1",
    "S2",
    "S3",
    "S4",
    "H1",
    "H2",
    "H3",
    "H4",
    "I1",
    "I2",
    "I3",
    "I4",
    "I5",
    "HeaderProtectionKey",
    "ContentPaddingAddition",
    "RandomTrailers",
];

#[derive(Debug, Default, Clone, PartialEq)]
pub struct Config {
    /// What `awg setconf` gets.
    pub setconf: String,
    pub addresses: Vec<String>,
    pub dns: Vec<String>,
    pub mtu: Option<u32>,
    /// Every peer's AllowedIPs, in order.
    pub allowed_ips: Vec<String>,
    pub endpoints: Vec<String>,
    /// Uses AmneziaWG obfuscation (else it is plain WireGuard).
    pub amnezia: bool,
    /// Keys that were dropped.
    pub ignored: Vec<String>,
}

impl Config {
    /// Routes all traffic (an IPv4 or IPv6 default route among AllowedIPs).
    pub fn full_tunnel(&self) -> bool {
        self.allowed_ips
            .iter()
            .any(|a| a == "0.0.0.0/0" || a == "::/0")
    }
}

fn list(value: &str) -> impl Iterator<Item = String> + '_ {
    value
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

pub fn parse(text: &str) -> Result<Config, String> {
    let mut c = Config::default();
    let mut section = "";
    let mut peers = 0;
    let mut private_key = false;
    for (n, raw) in text.lines().enumerate() {
        let line = raw.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') {
            section = match line.to_ascii_lowercase().as_str() {
                "[interface]" => "interface",
                "[peer]" => {
                    peers += 1;
                    "peer"
                }
                _ => return Err(format!("line {}: unknown section {line}", n + 1)),
            };
            c.setconf.push_str(line);
            c.setconf.push('\n');
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            return Err(format!("line {}: expected key = value", n + 1));
        };
        let (k, v) = (k.trim(), v.trim());
        let known = |keys: &'static [&'static str]| -> Option<&'static str> {
            keys.iter().find(|x| x.eq_ignore_ascii_case(k)).copied()
        };
        match section {
            "interface" => match k.to_ascii_lowercase().as_str() {
                "address" => c.addresses.extend(list(v)),
                "dns" => c.dns.extend(list(v)),
                "mtu" => c.mtu = Some(v.parse().map_err(|_| format!("line {}: bad MTU", n + 1))?),
                _ => match known(INTERFACE_KEYS) {
                    Some(key) => {
                        if key == "PrivateKey" {
                            private_key = true;
                        }
                        if OBFUSCATION.contains(&key) && !matches!(v, "0" | "") {
                            c.amnezia = true;
                        }
                        c.setconf.push_str(&format!("{key} = {v}\n"));
                    }
                    None => c.ignored.push(k.to_string()),
                },
            },
            "peer" => match known(PEER_KEYS) {
                Some(key) => {
                    match key {
                        "AllowedIPs" => c.allowed_ips.extend(list(v)),
                        "Endpoint" => c.endpoints.push(v.to_string()),
                        _ => {}
                    }
                    c.setconf.push_str(&format!("{key} = {v}\n"));
                }
                None => c.ignored.push(k.to_string()),
            },
            _ => return Err(format!("line {}: key outside a section", n + 1)),
        }
    }
    if !private_key {
        return Err("no PrivateKey in [Interface]".into());
    }
    if peers == 0 {
        return Err("no [Peer]".into());
    }
    if c.addresses.is_empty() {
        return Err("no Address in [Interface]".into());
    }
    Ok(c)
}

/// Check values before publishing a new config. Never include key material
/// in diagnostics, which the desk presents alongside the corresponding row.
pub fn validate_save(text: &str) -> Result<Config, String> {
    let config = parse(text)?;
    let mut peer = false;
    let mut public = false;
    for line in text.lines() {
        let line = line.split('#').next().unwrap_or("").trim();
        if line.starts_with('[') {
            if peer && !public {
                return Err("Missing PublicKey in [Peer]".into());
            }
            peer = line.eq_ignore_ascii_case("[Peer]");
            public = false;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = value.trim();
        let valid = match key.trim().to_ascii_lowercase().as_str() {
            "privatekey" | "publickey" | "presharedkey" => {
                public |= peer && key.trim().eq_ignore_ascii_case("PublicKey");
                value.len() == 44
                    && value.ends_with('=')
                    && value.as_bytes()[..43]
                        .iter()
                        .all(|b| b.is_ascii_alphanumeric() || *b == b'+' || *b == b'/')
            }
            "address" | "allowedips" => value.split(',').all(|part| {
                let (ip, prefix) = part
                    .trim()
                    .split_once('/')
                    .map_or((part.trim(), None), |(ip, p)| (ip, Some(p)));
                ip.parse::<std::net::IpAddr>().is_ok_and(|ip| {
                    prefix.is_none_or(|p| {
                        p.parse::<u8>()
                            .is_ok_and(|n| n <= if ip.is_ipv4() { 32 } else { 128 })
                    })
                })
            }),
            "persistentkeepalive" => {
                value.eq_ignore_ascii_case("off") || value.parse::<u16>().is_ok()
            }
            "endpoint" => value.rsplit_once(':').is_some_and(|(host, port)| {
                !host.is_empty() && port.parse::<u16>().is_ok_and(|p| p > 0)
            }),
            _ => true,
        };
        if !valid {
            return Err(format!("Invalid {}", key.trim()));
        }
    }
    if peer && !public {
        return Err("Missing PublicKey in [Peer]".into());
    }
    Ok(config)
}

#[test]
fn invalid_fields_do_not_echo_the_value() {
    let text = "[Interface]\nAddress=192.0.2.1/32\nPrivateKey=example-invalid\n[Peer]";
    assert_eq!(validate_save(text).unwrap_err(), "Invalid PrivateKey");
}

#[cfg(test)]
mod tests {
    use super::*;

    const AWG: &str = "[Interface]
PrivateKey = cHJpdmF0ZQ==
Address = 10.8.0.2/32, fd00::2/128
DNS = 1.1.1.1
MTU = 1380
Jc = 4
Jmin = 40
Jmax = 70
S1 = 0
H1 = 1
PostUp = iptables -A FORWARD # wg-quick only
J1 = <b 0x01>   # an AWG 1.5 key current awg rejects

[Peer]
PublicKey = cHVibGlj
Endpoint = vpn.example.org:51820
AllowedIPs = 0.0.0.0/0, ::/0
PersistentKeepalive = 25
";

    #[test]
    fn splits_awg_and_quick_keys() {
        let c = parse(AWG).unwrap();
        assert!(c.amnezia);
        assert!(c.full_tunnel());
        assert_eq!(c.addresses, ["10.8.0.2/32", "fd00::2/128"]);
        assert_eq!(c.dns, ["1.1.1.1"]);
        assert_eq!(c.mtu, Some(1380));
        assert_eq!(c.endpoints, ["vpn.example.org:51820"]);
        assert_eq!(c.ignored, ["PostUp", "J1"]);
        assert!(c.setconf.contains("Jc = 4\n") && c.setconf.contains("[Peer]\n"));
        assert!(!c.setconf.contains("Address") && !c.setconf.contains("PostUp"));
    }

    #[test]
    fn plain_wireguard_and_errors() {
        let wg = "[Interface]\nPrivateKey = a\nAddress = 10.0.0.2/24\n[Peer]\nPublicKey = b\nAllowedIPs = 10.0.0.0/24\n";
        let c = parse(wg).unwrap();
        assert!(!c.amnezia && !c.full_tunnel());
        assert!(parse("[Interface]\nAddress = 10.0.0.2/24\n[Peer]\nPublicKey = b\n").is_err());
        assert!(parse("[Interface]\nPrivateKey = a\nAddress = x\n").is_err());
        assert!(parse("PrivateKey = a\n").is_err());
    }
}
