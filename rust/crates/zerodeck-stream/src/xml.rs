//! The GameStream HTTP API answers with small, flat XML documents; this pulls
//! out the few elements the client needs without a full parser.

/// The text of the first `<name>...</name>`, entity-decoded.
pub fn tag(xml: &str, name: &str) -> Option<String> {
    let open = format!("<{name}>");
    let close = format!("</{name}>");
    let start = xml.find(&open)? + open.len();
    let end = start + xml[start..].find(&close)?;
    Some(unescape(&xml[start..end]))
}

/// The `status_code` and `status_message` attributes of the root element.
pub fn status(xml: &str) -> (u32, String) {
    let attr = |name: &str| {
        let key = format!("{name}=\"");
        xml.find(&key).and_then(|i| {
            let rest = &xml[i + key.len()..];
            rest.find('"').map(|j| unescape(&rest[..j]))
        })
    };
    let code = attr("status_code")
        .and_then(|c| c.parse().ok())
        .unwrap_or(0);
    (code, attr("status_message").unwrap_or_default())
}

/// Each `<App>` element's title and ID.
pub fn apps(xml: &str) -> Vec<(String, u32)> {
    xml.split("<App>")
        .skip(1)
        .filter_map(|block| {
            let block = block.split("</App>").next()?;
            Some((tag(block, "AppTitle")?, tag(block, "ID")?.parse().ok()?))
        })
        .collect()
}

fn unescape(s: &str) -> String {
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn unhex(s: &str) -> Option<Vec<u8>> {
    let s = s.trim();
    if !s.len().is_multiple_of(2) {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_server_replies() {
        let xml = r#"<?xml version="1.0" encoding="utf-8"?><root status_code="200"><paired>1</paired><hostname>box &amp; co</hostname></root>"#;
        assert_eq!(status(xml), (200, String::new()));
        assert_eq!(tag(xml, "paired").as_deref(), Some("1"));
        assert_eq!(tag(xml, "hostname").as_deref(), Some("box & co"));
        let list = r#"<root status_code="200"><App><IsHdrSupported>0</IsHdrSupported><AppTitle>Desktop</AppTitle><ID>881448767</ID></App><App><AppTitle>Steam Big Picture</AppTitle><ID>1093255277</ID></App></root>"#;
        assert_eq!(
            apps(list),
            vec![
                ("Desktop".into(), 881448767),
                ("Steam Big Picture".into(), 1093255277)
            ]
        );
        let bad =
            r#"<root status_code="401" status_message="The client is not authorized"></root>"#;
        assert_eq!(status(bad), (401, "The client is not authorized".into()));
        assert_eq!(
            unhex(&hex(&[0, 1, 0xab, 0xff])),
            Some(vec![0, 1, 0xab, 0xff])
        );
        assert_eq!(unhex("abc"), None);
    }
}
