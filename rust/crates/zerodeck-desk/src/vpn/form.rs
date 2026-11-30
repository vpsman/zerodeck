const INTERFACE: &[&str] = &["PrivateKey", "Address", "DNS", "MTU"];
const PEER: &[&str] = &[
    "PublicKey",
    "PresharedKey",
    "Endpoint",
    "AllowedIPs",
    "PersistentKeepalive",
];
const ADVANCED: &[&str] = &[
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
    "ListenPort",
    "FwMark",
];

#[derive(Clone, Default)]
pub(super) struct Form {
    pub name: String,
    pub saved: bool,
    pub advanced: bool,
    pub public: String,
    pub lines: Vec<String>,
}
#[derive(Clone, PartialEq)]
pub(super) enum Item {
    Name,
    Field(usize, &'static str, Option<usize>),
    Generate,
    Public,
    Advanced,
    Save,
}
impl Item {
    pub fn label(&self) -> &str {
        match self {
            Self::Name => "Name",
            Self::Field(_, key, _) => key,
            Self::Generate => "Generate private key",
            Self::Public => "Client public key",
            Self::Advanced => "AmneziaWG",
            Self::Save => "Save server",
        }
    }
}
fn kv(line: &str) -> Option<(&str, &str)> {
    let (k, v) = line.split('#').next()?.split_once('=')?;
    Some((k.trim(), v.trim()))
}
fn header(line: &str) -> &str {
    line.split('#').next().unwrap_or("").trim()
}
impl Form {
    pub fn new() -> Self {
        Self::from_config(
            "[Interface]\n\n[Peer]\nAllowedIPs = 0.0.0.0/0, ::/0\nPersistentKeepalive = 25\n",
        )
    }
    pub fn from_config(text: &str) -> Self {
        Self {
            lines: text.lines().map(str::to_owned).collect(),
            ..Self::default()
        }
    }
    pub fn config(&self) -> String {
        self.lines.join("\n") + "\n"
    }
    pub fn items(&self) -> Vec<Item> {
        let lines = &self.lines;
        let mut items = vec![Item::Name];
        for (i, line) in lines.iter().enumerate() {
            let interface = header(line).eq_ignore_ascii_case("[Interface]");
            if !interface && !header(line).eq_ignore_ascii_case("[Peer]") {
                continue;
            }
            let fields = |keys: &[&'static str], items: &mut Vec<Item>| {
                for &key in keys {
                    let mut found = false;
                    for (j, line) in lines
                        .iter()
                        .enumerate()
                        .skip(i + 1)
                        .take_while(|(_, l)| !header(l).starts_with('['))
                    {
                        if kv(line).is_some_and(|(k, _)| k.eq_ignore_ascii_case(key)) {
                            items.push(Item::Field(i, key, Some(j)));
                            found = true;
                        }
                    }
                    if !found {
                        items.push(Item::Field(i, key, None));
                    }
                    if key == "PrivateKey" {
                        items.push(Item::Generate);
                        if !self.public.is_empty() {
                            items.push(Item::Public);
                        }
                    }
                }
            };
            fields(if interface { INTERFACE } else { PEER }, &mut items);
            if interface {
                items.push(Item::Advanced);
                if self.advanced {
                    fields(ADVANCED, &mut items);
                }
            }
        }
        items.push(Item::Save);
        items
    }
    pub fn value(&self, item: &Item) -> String {
        match item {
            Item::Name => self.name.clone(),
            Item::Public => self.public.clone(),
            Item::Field(_, _, Some(i)) => self
                .lines
                .get(*i)
                .and_then(|line| kv(line))
                .map(|v| v.1)
                .unwrap_or("")
                .into(),
            _ => String::new(),
        }
    }
    pub fn set(&mut self, item: &Item, value: &str) {
        match item {
            Item::Name => self.name = value.into(),
            Item::Field(section, key, index) => {
                let lines = &mut self.lines;
                if let Some(i) = index {
                    if value.is_empty() {
                        lines.remove(*i);
                    } else {
                        lines[*i] = format!("{key} = {value}");
                    }
                } else if !value.is_empty() {
                    lines.insert(section + 1, format!("{key} = {value}"));
                }
                if *key == "PrivateKey" {
                    self.public.clear();
                }
            }
            _ => {}
        }
    }
}
#[test]
fn edit_keeps_other_peers_and_extensions() {
    let mut f = Form::from_config(
        "[Interface]\nPrivateKey = example\nAddress = 192.0.2.1/32\n[Peer]\nPublicKey = example-a\n[Peer]\nPublicKey = example-b\nAdvancedSecurity = on\n",
    );
    let last = f
        .items()
        .into_iter()
        .rfind(|i| i.label() == "PublicKey")
        .unwrap();
    f.set(&last, "example-c");
    assert!(
        f.config()
            .contains("example-a\n[Peer]\nPublicKey = example-c\nAdvancedSecurity = on")
    );
}
