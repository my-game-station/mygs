//! The direct-launch link `mygs://play?host=<device id>&source=<source>&game=<game id>`
//! (FEATURES.md "Direct-launch links"). The device id is the group member's id (its
//! certificate's SHA-256 fingerprint); the game id the host's library id.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LaunchLink {
    pub host: String,
    pub source: String,
    pub game: String,
}

impl LaunchLink {
    pub fn uri(&self) -> String {
        format!(
            "mygs://play?host={}&source={}&game={}",
            encode(&self.host),
            encode(&self.source),
            encode(&self.game)
        )
    }

    /// None for anything that is not a well-formed play link.
    pub fn parse(text: &str) -> Option<Self> {
        if text.len() > 2048 {
            return None;
        }
        let rest = ["mygs://play?", "mygs://play/?"]
            .iter()
            .find_map(|prefix| {
                text.get(..prefix.len())
                    .filter(|head| head.eq_ignore_ascii_case(prefix))
                    .map(|_| &text[prefix.len()..])
            })?;
        let rest = rest.split('#').next().unwrap_or_default();
        let (mut host, mut source, mut game) = (None, String::new(), None);
        for pair in rest.split('&').filter(|p| !p.is_empty()) {
            let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
            let value = decode(value)?;
            match decode(key)?.as_str() {
                "host" => host = Some(value),
                "source" => source = value.chars().take(64).collect(),
                "game" => game = Some(value),
                _ => {}
            }
        }
        let host = host.filter(|h| !h.is_empty() && h.len() <= 256)?;
        let game = game.filter(|g| {
            g.len() == 64 && g.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        })?;
        Some(Self { host, source, game })
    }
}

fn encode(text: &str) -> String {
    text.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// Percent-decoding as Android's `URLDecoder` does it, `+` included.
fn decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' => {
                let hex = std::str::from_utf8(bytes.get(i + 1..i + 3)?).ok()?;
                out.push(u8::from_str_radix(hex, 16).ok()?);
                i += 3;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8(out).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    const GAME: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    #[test]
    fn link_round_trips_and_encodes_every_value() {
        let link = LaunchLink {
            host: "ab cd/&=".into(),
            source: "my store%".into(),
            game: GAME.into(),
        };
        let uri = link.uri();
        assert_eq!(
            uri,
            format!("mygs://play?host=ab%20cd%2F%26%3D&source=my%20store%25&game={GAME}")
        );
        assert_eq!(LaunchLink::parse(&uri), Some(link));
        // Android's URLDecoder reads `+` as a space.
        let android = format!("MyGS://play/?game={GAME}&host=a+b#x");
        assert_eq!(LaunchLink::parse(&android).unwrap().host, "a b");
    }

    #[test]
    fn link_rejects_malformed_input() {
        for bad in [
            "mygs://play?host=h".to_owned(),
            format!("mygs://play?game={GAME}"),
            "mygs://play?host=h&game=XYZ".to_owned(),
            format!("mygs://play?host=%zz&game={GAME}"),
            format!("https://play?host=h&game={GAME}"),
            "mygs".to_owned(),
        ] {
            assert_eq!(LaunchLink::parse(&bad), None, "{bad}");
        }
    }
}
