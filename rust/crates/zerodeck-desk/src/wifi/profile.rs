use super::Security;
use std::io;

pub struct Profile {
    pub ssid: String,
    pub security: Security,
    pub password: String,
    pub hidden: bool,
}

impl Profile {
    pub fn new(ssid: String) -> io::Result<Self> {
        if ssid.is_empty() || ssid.len() > 32 || ssid.chars().any(char::is_control) {
            return Err(io::Error::other("Enter a name of 1 to 32 bytes"));
        }
        Ok(Self {
            ssid,
            security: Security::PRESETS[0],
            password: String::new(),
            hidden: false,
        })
    }

    pub fn from_qr(code: &str) -> io::Result<Self> {
        let invalid = || io::Error::other("Invalid Wi-Fi QR code");
        let body = code
            .strip_prefix("WIFI:")
            .ok_or_else(|| io::Error::other("Expected a Wi-Fi QR code"))?;
        let mut fields = std::collections::HashMap::new();
        let mut field = String::new();
        let mut chars = body.chars();
        while let Some(c) = chars.next() {
            match c {
                '\\' => field.push(chars.next().ok_or_else(invalid)?),
                ';' if field.is_empty() => {
                    if !chars.as_str().is_empty() {
                        return Err(invalid());
                    }
                }
                ';' => {
                    let (key, value) = field.split_once(':').ok_or_else(invalid)?;
                    if fields.insert(key.to_owned(), value.to_owned()).is_some() {
                        return Err(invalid());
                    }
                    field.clear();
                }
                _ => field.push(c),
            }
        }
        if !field.is_empty() {
            return Err(invalid());
        }
        let mut p = Self::new(fields.remove("S").ok_or_else(invalid)?)?;
        p.security = match fields.get("T").map(|s| s.to_ascii_uppercase()).as_deref() {
            None | Some("NOPASS" | "") => Security::Open,
            Some("WPA" | "WPA2") => Security::Psk,
            Some("SAE" | "WPA3") => Security::Sae,
            Some("WPA2/WPA3" | "WPA2/3" | "WPA-PSK SAE") => Security::Mixed,
            Some("WEP") => return Err(io::Error::other("WEP is unsupported")),
            _ => return Err(io::Error::other("Unsupported Wi-Fi security")),
        };
        p.hidden = match fields.get("H").map(|s| s.to_ascii_lowercase()).as_deref() {
            Some("true") => true,
            None | Some("false") => false,
            _ => return Err(invalid()),
        };
        p.password = fields.remove("P").unwrap_or_default();
        p.validate()?;
        Ok(p)
    }

    pub fn validate(&self) -> io::Result<()> {
        if self.password.chars().any(char::is_control) {
            return Err(io::Error::other("Invalid passphrase"));
        }
        match self.security {
            Security::Mixed | Security::Psk if !(8..=63).contains(&self.password.len()) => {
                Err(io::Error::other("Enter 8 to 63 bytes"))
            }
            Security::Sae if self.password.is_empty() => {
                Err(io::Error::other("Enter a passphrase"))
            }
            _ => Ok(()),
        }
    }

    pub fn encoded_ssid(&self) -> String {
        self.ssid
            .as_bytes()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }
}

#[test]
fn wifi_qr_profiles() {
    let p =
        Profile::from_qr(r#"WIFI:T:WPA2/WPA3;S:Mint\;\,\:\\\";P:sample\;words;H:true;;"#).unwrap();
    assert_eq!(p.ssid, r#"Mint;,:\""#);
    assert_eq!(p.password, "sample;words");
    assert!(p.hidden && p.security == Security::Mixed);
    for (mode, security) in [
        ("nopass", Security::Open),
        ("SAE", Security::Sae),
        ("WPA", Security::Psk),
    ] {
        let code = format!("WIFI:S:Paper Mint;T:{mode};P:sample words;;");
        assert!(Profile::from_qr(&code).unwrap().security == security);
    }
    for bad in [
        "WIFI:S:Paper;T:WEP;;",
        "not wifi",
        "WIFI:T:SAE;S:Paper;;",
        "WIFI:S:Paper\\",
    ] {
        assert!(Profile::from_qr(bad).is_err());
    }
}
