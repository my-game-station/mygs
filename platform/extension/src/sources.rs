//! Extension source indexes: strict parsing, ed25519 signature and MyGS certificate checks,
//! and the address rule for images. Pure: no I/O.
use crate::install::name_ok;
use crate::manifest::valid_id;
use anyhow::{Result, anyhow, bail};
use base64::{Engine, engine::general_purpose::STANDARD};
use ring::signature::{ED25519, UnparsedPublicKey};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::net::{IpAddr, Ipv4Addr};

pub const INDEX_LIMIT: u64 = 2 * 1024 * 1024;
pub const SIGNATURE_LIMIT: u64 = 1024;
pub const MAX_ENTRIES: usize = 2000;
// The key that certifies sources as MyGS's. The owner holds the private half, offline.
pub const MYGS_SOURCE_KEYS: &[&str] = &["qXQX6bwP1T86SKVB5US3T/PYQajWiYpgmqWqNmboB+k="];
/// The record id of the source that ships with MyGS. Added sources have hex ids.
pub const BUILT_IN_ID: &str = "mygs-extensions";
// Where the shipped source publishes its index, a repository of the owner's.
pub const BUILT_IN_URL: &str = "https://files.mygamestation.app/addons/index.json";
// The key that signs the shipped index. The owner holds the private half. Empty would mean a
// build without the built-in source.
pub const BUILT_IN_KEY: &str = "Jx5QIrqPTH8YCil+A3T+rXnGpZqclQWHdK582oaXEDQ=";

/// The built-in source's pinned address and key.
#[derive(Debug, Clone, PartialEq)]
pub struct BuiltIn {
    pub url: String,
    pub key: String,
}

/// `None` in a build without a pinned key.
pub fn built_in() -> Option<BuiltIn> {
    (!BUILT_IN_KEY.is_empty()).then(|| BuiltIn {
        url: BUILT_IN_URL.to_string(),
        key: BUILT_IN_KEY.to_string(),
    })
}

const NAME_MAX: usize = 80;
const GAME_MAX: usize = 80;
const ORIGIN_MAX: usize = 80;
const DESCRIPTION_MAX: usize = 400;
const TAGS_MAX: usize = 8;
const TAG_MAX: usize = 24;
const UPDATED_MAX: usize = 32;
const URL_MAX: usize = 2048;
const FEATURES_MAX: usize = 12;
const DATE_MAX: usize = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EntryKind {
    Emulator,
    Launcher,
    Store,
    Recomp,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub id: String,
    pub kind: EntryKind,
    pub repository: String,
    /// Lowercase DNS name.
    pub host: String,
    /// One to four path segments joined by `/`.
    pub owner: String,
    pub repo: String,
    pub name: String,
    pub publisher: String,
    pub updated: String,
    pub description: Option<String>,
    pub tags: Vec<String>,
    pub game: Option<String>,
    pub origin: Option<String>,
    pub icon: Option<String>,
    pub logo: Option<String>,
    /// What the Store shows of it; a listing kept before these has none.
    #[serde(default)]
    pub shown: Shown,
}

/// The optional facts of an entry. A bad one is ignored and the entry stays.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Shown {
    /// The game's cover, 2:3, and its wide picture.
    pub cover: Option<String>,
    pub hero: Option<String>,
    pub genre: Option<String>,
    pub features: Vec<String>,
    pub stars: Option<u64>,
    /// The download, in bytes.
    pub size: Option<u64>,
    /// When it was first listed, `YYYY-MM-DD`.
    pub added: Option<String>,
    /// The game's own year and developer.
    pub year: Option<u16>,
    pub developer: Option<String>,
}

impl Entry {
    /// Lowercase `host/owner/repo`: the item's identity.
    pub fn identity(&self) -> String {
        format!("{}/{}/{}", self.host, self.owner, self.repo).to_lowercase()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Index {
    pub serial: u64,
    pub name: String,
    pub publisher: String,
    pub key: String,
    pub certified: bool,
    pub entries: Vec<Entry>,
}

macro_rules! marker {
    ($(#[$doc:meta] $name:ident = $text:expr;)*) => {$(
        #[$doc]
        #[derive(Debug)]
        pub struct $name;
        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str($text)
            }
        }
        impl std::error::Error for $name {}
    )*};
}

marker! {
    /// The index is signed by a key other than the remembered one.
    KeyChanged = "source key changed";
    /// The signature does not verify.
    SignatureInvalid = "source signature does not verify";
    /// The index `format` is not 1.
    FormatUnsupported = "unsupported index format";
    /// The signed `url` is not the address the index came from.
    UrlMismatch = "source index url mismatch";
    /// The index serial is lower than the highest seen; raised by the host, not here.
    Rollback = "source index is older than one already seen";
}

fn decode(text: &str) -> Option<Vec<u8>> {
    STANDARD.decode(text.trim()).ok()
}

fn check(key: &[u8], message: &[u8], signature: &[u8]) -> bool {
    UnparsedPublicKey::new(&ED25519, key)
        .verify(message, signature)
        .is_ok()
}

/// First 16 hex characters of SHA-256 over the raw key bytes, in groups of 4.
pub fn fingerprint(key: &str) -> String {
    let digest = Sha256::digest(decode(key).unwrap_or_default());
    let hex: String = digest.iter().take(8).map(|b| format!("{b:02x}")).collect();
    hex.as_bytes()
        .chunks(4)
        .map(|c| String::from_utf8_lossy(c).into_owned())
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn certificate_text(name: &str, key: &str) -> String {
    format!("mygs-source-certificate-v1\n{name}\n{key}")
}

/// `text` when it is a string of at most `max` characters without control characters.
fn text(v: &Value, max: usize) -> Option<String> {
    let s = v.as_str()?;
    (s.chars().count() <= max && !s.chars().any(char::is_control)).then(|| s.to_string())
}

fn optional_text(v: Option<&Value>, max: usize) -> Option<String> {
    text(v?, max)
}

fn image(v: Option<&Value>) -> Option<String> {
    let s = v?.as_str()?;
    let rest = s.strip_prefix("https://")?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    (s.chars().count() <= URL_MAX
        && !authority.is_empty()
        && !authority.contains('@')
        && !s.chars().any(|c| c.is_control() || c.is_whitespace()))
    .then(|| s.to_string())
}

/// The lowercase DNS name or canonical dotted-quad IPv4 in `host`: no port, user, IPv6,
/// trailing dot or other IPv4 spelling (`127.1`, `0x7f.0.0.1`, `2130706433`, `010.0.0.1`).
pub fn canonical_host(host: &str) -> Option<String> {
    let host = host.to_ascii_lowercase();
    let label_ok = |l: &&str| {
        !l.is_empty()
            && l.len() <= 63
            && !l.starts_with('-')
            && !l.ends_with('-')
            && l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
    };
    let labels: Vec<&str> = host.split('.').collect();
    let numeric = labels.last()?.chars().all(|c| c.is_ascii_digit());
    let ipv4 = host
        .parse::<Ipv4Addr>()
        .is_ok_and(|ip| ip.to_string() == host);
    (host.len() <= 253 && labels.iter().all(label_ok) && (!numeric || ipv4)).then_some(host)
}

/// `(host, owner path, repo)` of exactly `https://<host>/<owner path>/<repo>`, host lowercase.
/// GitHub has one owner segment; other hosts up to four (GitLab groups).
fn repository(url: &str) -> Option<(String, String, String)> {
    let rest = url.strip_prefix("https://")?;
    let (host, path) = rest.split_once('/')?;
    let host = canonical_host(host)?;
    if host.rsplit('.').next()?.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let segments: Vec<&str> = path.split('/').collect();
    let (repo, owner) = segments.split_last()?;
    let owners = if host == "github.com" { 1..=1 } else { 1..=4 };
    (owners.contains(&owner.len())
        && segments.iter().all(|s| name_ok(s))
        && !repo.ends_with(".git"))
    .then(|| (host, owner.join("/"), repo.to_string()))
}

/// The lowercase (host, owner path, repo) a repository address names: an item's identity.
pub fn repository_identity(url: &str) -> Option<(String, String, String)> {
    let (host, owner, repo) = repository(url)?;
    Some((host, owner.to_lowercase(), repo.to_lowercase()))
}

fn entry(v: &Value) -> Option<Entry> {
    let id = text(v.get("id")?, 32)?;
    if !valid_id(&id) {
        return None;
    }
    let kind = match v.get("type")?.as_str()? {
        "emulator" => EntryKind::Emulator,
        "launcher" => EntryKind::Launcher,
        "store" => EntryKind::Store,
        "recomp" => EntryKind::Recomp,
        _ => return None,
    };
    let repository_url = text(v.get("repository")?, URL_MAX)?;
    let (host, owner, repo) = repository(&repository_url)?;
    let description = match v.get("description") {
        None | Some(Value::Null) => None,
        Some(d) => Some(text(d, DESCRIPTION_MAX)?),
    };
    let tags = match v.get("tags") {
        None | Some(Value::Null) => Vec::new(),
        Some(t) => {
            let list = t.as_array()?;
            if list.len() > TAGS_MAX {
                return None;
            }
            list.iter()
                .map(|t| text(t, TAG_MAX))
                .collect::<Option<Vec<_>>>()?
        }
    };
    Some(Entry {
        id,
        kind,
        repository: repository_url,
        host,
        owner,
        repo,
        name: text(v.get("name")?, NAME_MAX)?,
        publisher: text(v.get("publisher")?, NAME_MAX)?,
        updated: text(v.get("updated")?, UPDATED_MAX)?,
        description,
        tags,
        game: optional_text(v.get("game"), GAME_MAX),
        origin: optional_text(v.get("origin"), ORIGIN_MAX),
        icon: image(v.get("icon")),
        logo: image(v.get("logo")),
        shown: shown(v),
    })
}

fn shown(v: &Value) -> Shown {
    let number = |field: &str| v.get(field).and_then(Value::as_u64);
    let words = |v, max| optional_text(v, max).filter(|s| !s.trim().is_empty());
    let features = v.get("features").and_then(Value::as_array);
    Shown {
        cover: image(v.get("cover")),
        hero: image(v.get("hero")),
        genre: words(v.get("genre"), TAG_MAX),
        features: features
            .into_iter()
            .flatten()
            .filter_map(|f| words(Some(f), TAG_MAX))
            .take(FEATURES_MAX)
            .collect(),
        stars: number("stars"),
        size: number("size"),
        added: optional_text(v.get("added"), DATE_MAX).filter(|d| date(d)),
        year: number("year")
            .and_then(|y| u16::try_from(y).ok())
            .filter(|y| (1950..=2100).contains(y)),
        developer: words(v.get("developer"), NAME_MAX),
    }
}

/// `YYYY-MM-DD`, so that text order is time order.
fn date(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() == 10
        && bytes.iter().enumerate().all(|(i, b)| match i {
            4 | 7 => *b == b'-',
            _ => b.is_ascii_digit(),
        })
}

/// Checks the signature and parses the index. With `pinned` set, the signature is checked
/// against that key first; only an index that verifies under a different key it names itself
/// gives `KeyChanged`. The signed `url` must equal `index_url`.
pub fn verify(
    index_url: &str,
    bytes: &[u8],
    signature: &[u8],
    pinned: Option<&str>,
    mygs_keys: &[&str],
) -> Result<Index> {
    if bytes.len() as u64 > INDEX_LIMIT || signature.len() as u64 > SIGNATURE_LIMIT {
        bail!("source index too large");
    }
    let root: Value = serde_json::from_slice(bytes).map_err(|_| anyhow!("source index invalid"))?;
    let raw_sig = std::str::from_utf8(signature)
        .ok()
        .and_then(decode)
        .ok_or(SignatureInvalid)?;
    let verifies = |k: &str| decode(k).is_some_and(|k| check(&k, bytes, &raw_sig));
    let own = root.get("key").and_then(Value::as_str);
    let key = match (pinned, own) {
        (Some(p), _) if verifies(p) => p,
        (Some(p), Some(k)) if k != p && verifies(k) => return Err(KeyChanged.into()),
        (Some(_), _) => return Err(SignatureInvalid.into()),
        (None, Some(k)) if verifies(k) => k,
        _ => return Err(SignatureInvalid.into()),
    };
    if own != Some(key) {
        return Err(SignatureInvalid.into());
    }
    if root.get("format").and_then(Value::as_i64) != Some(1) {
        return Err(FormatUnsupported.into());
    }
    if root.get("url").and_then(Value::as_str) != Some(index_url) {
        return Err(UrlMismatch.into());
    }
    let serial = root
        .get("serial")
        .and_then(Value::as_u64)
        .ok_or_else(|| anyhow!("source index has no serial"))?;
    let name = root.get("name").and_then(|v| text(v, NAME_MAX));
    let publisher = root.get("publisher").and_then(|v| text(v, NAME_MAX));
    let (Some(name), Some(publisher)) = (name, publisher) else {
        bail!("source index invalid");
    };
    let message = certificate_text(&name, key);
    let certified = root
        .pointer("/certificate/signature")
        .and_then(Value::as_str)
        .and_then(decode)
        .is_some_and(|cert| {
            mygs_keys
                .iter()
                .filter_map(|k| decode(k))
                .any(|k| check(&k, message.as_bytes(), &cert))
        });
    let mut entries: Vec<Entry> = Vec::new();
    let list = root.get("entries").and_then(Value::as_array);
    for e in list.into_iter().flatten().take(MAX_ENTRIES) {
        if let Some(e) = entry(e)
            && !entries.iter().any(|x| x.id == e.id)
        {
            entries.push(e);
        }
    }
    Ok(Index {
        serial,
        name,
        publisher,
        key: key.to_string(),
        certified,
        entries,
    })
}

fn public_v4(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    !(ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || ip.is_unspecified()
        || ip.is_broadcast()
        || ip.is_multicast()
        || ip.is_documentation()
        || (o[0] == 100 && (o[1] & 0xc0) == 64)
        || (o[0] == 198 && (o[1] & 0xfe) == 18)
        || (o[0] == 192 && o[1] == 0 && o[2] == 0)
        || o[0] == 0
        || o[0] >= 240)
}

/// Whether an image fetch may go to this address: public unicast only, denied by default.
pub fn public_address(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => public_v4(v4),
        IpAddr::V6(v6) => {
            let s = v6.segments();
            let embedded = |a: u16, b: u16| {
                public_v4(Ipv4Addr::new(
                    (a >> 8) as u8,
                    a as u8,
                    (b >> 8) as u8,
                    b as u8,
                ))
            };
            if s[..5] == [0; 5] && (s[5] == 0xffff || s[5] == 0) {
                return embedded(s[6], s[7]); // IPv4-mapped and IPv4-compatible
            }
            if s[0] == 0x64 && s[1] == 0xff9b && s[2..6] == [0; 4] {
                return embedded(s[6], s[7]); // NAT64
            }
            if s[0] == 0x2002 {
                return embedded(s[1], s[2]); // 6to4
            }
            (s[0] & 0xe000) == 0x2000 && !(s[0] == 0x2001 && (s[1] == 0x0db8 || s[1] == 0))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::rand::SystemRandom;
    use ring::signature::{Ed25519KeyPair, KeyPair};
    use serde_json::json;

    const URL: &str = "https://x/index.json";

    struct Key(Ed25519KeyPair);
    impl Key {
        fn new() -> Key {
            let pkcs8 = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).unwrap();
            Key(Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap())
        }
        fn public(&self) -> String {
            STANDARD.encode(self.0.public_key().as_ref())
        }
        fn sign(&self, data: &[u8]) -> String {
            STANDARD.encode(self.0.sign(data).as_ref())
        }
    }

    fn good(id: &str) -> Value {
        json!({"id": id, "type": "emulator", "repository": format!("https://github.com/o/{id}"),
            "name": "Name", "publisher": "Pub", "updated": "2026-12-21"})
    }

    fn index(key: &Key, name: &str, entries: Vec<Value>, cert: Option<&str>) -> Vec<u8> {
        let mut v = json!({"format": 1, "serial": 1, "url": URL, "name": name, "publisher": "Pub", "key": key.public(),
            "entries": entries});
        if let Some(c) = cert {
            v["certificate"] = json!({"signature": c});
        }
        serde_json::to_vec(&v).unwrap()
    }

    fn parse(key: &Key, bytes: &[u8]) -> Result<Index> {
        verify(
            "https://x/index.json",
            bytes,
            key.sign(bytes).as_bytes(),
            None,
            &[],
        )
    }

    #[test]
    fn pinned_owner_values_are_well_formed() {
        let built_in = (!BUILT_IN_KEY.is_empty()).then_some(BUILT_IN_KEY);
        for key in built_in.iter().chain(MYGS_SOURCE_KEYS) {
            // Keys are compared as text with the index's own, so only the canonical form works.
            let raw = STANDARD.decode(key).unwrap();
            assert_eq!((raw.len(), STANDARD.encode(&raw).as_str()), (32, *key));
        }
        let rest = BUILT_IN_URL.strip_prefix("https://").unwrap();
        let (host, path) = rest.split_once('/').unwrap();
        assert_eq!(canonical_host(host).as_deref(), Some(host));
        let odd = |c: char| c.is_whitespace() || c.is_control() || "?#".contains(c);
        assert!(!path.is_empty() && !path.contains(odd));
    }

    #[test]
    fn a_signed_index_parses_and_reports_its_key() {
        let k = Key::new();
        let bytes = index(&k, "Src", vec![good("one"), good("two")], None);
        let i = parse(&k, &bytes).unwrap();
        assert_eq!((i.name.as_str(), i.publisher.as_str()), ("Src", "Pub"));
        assert_eq!(i.entries.len(), 2);
        assert_eq!(i.key, k.public());
        assert!(!i.certified);
        assert_eq!(fingerprint(&i.key).len(), 19);
    }

    #[test]
    fn a_wrong_signature_is_refused() {
        let k = Key::new();
        let mut bytes = index(&k, "Src", vec![good("one")], None);
        let sig = k.sign(&bytes);
        let at = bytes.windows(4).position(|w| w == b"Name").unwrap();
        bytes[at] = b'X';
        assert!(verify(URL, &bytes, sig.as_bytes(), None, &[]).is_err());
    }

    #[test]
    fn a_changed_index_key_is_refused() {
        let (old, new) = (Key::new(), Key::new());
        let bytes = index(&new, "Src", vec![], None);
        let err = verify(
            "u",
            &bytes,
            new.sign(&bytes).as_bytes(),
            Some(&old.public()),
            &[],
        )
        .unwrap_err();
        assert!(err.downcast_ref::<KeyChanged>().is_some());
    }

    #[test]
    fn a_certificate_from_a_mygs_key_certifies() {
        let (k, mygs) = (Key::new(), Key::new());
        let cert = mygs.sign(certificate_text("Src", &k.public()).as_bytes());
        let run = |name: &str, keys: &[&str]| {
            let bytes = index(&k, name, vec![], Some(&cert));
            verify(URL, &bytes, k.sign(&bytes).as_bytes(), None, keys)
                .unwrap()
                .certified
        };
        let public = mygs.public();
        assert!(run("Src", &[public.as_str()]));
        assert!(!run("Src", &[]));
        assert!(!run("Other", &[public.as_str()]));
    }

    #[test]
    fn bad_entries_are_dropped_one_by_one() {
        let k = Key::new();
        let with = |id: &str, repo: &str| {
            let mut e = good(id);
            e["repository"] = json!(repo);
            e
        };
        let entries = vec![
            good("fine"),
            with("tree", "https://github.com/o/r/tree/v1"),
            with("plain", "http://github.com/o/r"),
            with("dotgit", "https://github.com/o/r.git"),
            good("local"),
        ];
        let i = parse(&k, &index(&k, "Src", entries, None)).unwrap();
        assert_eq!(i.entries.len(), 1);
        assert_eq!(
            (i.entries[0].owner.as_str(), i.entries[0].repo.as_str()),
            ("o", "fine")
        );
    }

    #[test]
    fn entries_on_any_code_host_parse() {
        let k = Key::new();
        let urls = [
            "https://gitlab.com/group/sub/repo",
            "https://git.example.org/ExampleOrg/Example",
            "https://bitbucket.org/o/r",
            "https://codeberg.org/o/r",
        ];
        let entries = urls
            .iter()
            .enumerate()
            .map(|(n, u)| {
                let mut e = good(&format!("e{n}"));
                e["repository"] = json!(u);
                e
            })
            .collect();
        let i = parse(&k, &index(&k, "Src", entries, None)).unwrap();
        let got: Vec<_> = i
            .entries
            .iter()
            .map(|e| (e.host.as_str(), e.owner.as_str(), e.repo.as_str()))
            .collect();
        assert_eq!(
            got,
            [
                ("gitlab.com", "group/sub", "repo"),
                ("git.example.org", "ExampleOrg", "Example"),
                ("bitbucket.org", "o", "r"),
                ("codeberg.org", "o", "r"),
            ]
        );
        assert_eq!(
            i.entries[1].identity(),
            "git.example.org/exampleorg/example"
        );
        assert_eq!(
            repository_identity("https://Git.Example.Org/ExampleOrg/Example"),
            Some((
                "git.example.org".into(),
                "exampleorg".into(),
                "example".into()
            ))
        );
    }

    #[test]
    fn bad_repository_urls_are_dropped() {
        for url in [
            "https://github.com/a/b/c",
            "https://host:8443/o/r",
            "https://10.0.0.1/o/r",
            "https://h.example/o/r?x",
            "https://h.example/o/r#x",
            "https://h.example/o/r/",
            "https://h.example/o/r.git",
            "https://h.example/a/b/c/d/e/r",
            "https://u@h.example/o/r",
            "https://h.example./o/r",
            "https://h.example/o",
            "https://h.example",
            "http://h.example/o/r",
        ] {
            assert!(repository_identity(url).is_none(), "{url}");
        }
        assert!(repository_identity("https://h.example/a/b/c/d/r").is_some());
    }

    #[test]
    fn canonical_hosts() {
        assert_eq!(canonical_host("IMG.Example"), Some("img.example".into()));
        for h in ["127.1", "img.example.", "a..b", "-a.b", "img.example:1", ""] {
            assert!(canonical_host(h).is_none(), "{h}");
        }
    }

    #[test]
    fn image_urls_must_be_plain_https() {
        let k = Key::new();
        let long = format!("https://cdn.example/{}", "a".repeat(2049 - 20));
        assert_eq!(long.len(), 2049);
        let urls = [
            "https://cdn.example/a.png",
            "https://raw.githubusercontent.com/o/r/main/icon.png",
            "http://cdn.example/a.png",
            "https://user@cdn.example/a.png",
            long.as_str(),
        ];
        let entries = urls
            .iter()
            .enumerate()
            .map(|(n, u)| {
                let mut e = good(&format!("e{n}"));
                e["icon"] = json!(u);
                e
            })
            .collect();
        let i = parse(&k, &index(&k, "Src", entries, None)).unwrap();
        let icons: Vec<_> = i.entries.iter().map(|e| e.icon.is_some()).collect();
        assert_eq!(icons, [true, true, false, false, false]);
    }

    #[test]
    fn recomp_entries_parse_with_game_and_origin() {
        let k = Key::new();
        let mut recomp = good("recomp");
        recomp["type"] = json!("recomp");
        recomp["game"] = json!("The Legend of Zelda: Majora's Mask");
        recomp["origin"] = json!("Nintendo 64");
        let old = good("old");
        let mut long = good("long");
        long["game"] = json!("g".repeat(81));
        long["origin"] = json!("o".repeat(80));
        let mut bad = good("bad");
        bad["game"] = json!(42);
        bad["origin"] = json!("bad\norigin");
        let i = parse(&k, &index(&k, "Src", vec![recomp, old, long, bad], None)).unwrap();
        assert_eq!(i.entries.len(), 4);
        let field = |id: &str, key: &str| {
            let entry = i.entries.iter().find(|e| e.id == id).unwrap();
            serde_json::to_value(entry).unwrap()[key].clone()
        };
        assert_eq!(field("recomp", "kind"), "recomp");
        assert_eq!(
            field("recomp", "game"),
            "The Legend of Zelda: Majora's Mask"
        );
        assert_eq!(field("recomp", "origin"), "Nintendo 64");
        assert_eq!(field("old", "game"), Value::Null);
        assert_eq!(field("old", "origin"), Value::Null);
        assert_eq!(field("long", "game"), Value::Null);
        assert_eq!(field("long", "origin"), "o".repeat(80));
        assert_eq!(field("bad", "game"), Value::Null);
        assert_eq!(field("bad", "origin"), Value::Null);
    }

    #[test]
    fn public_addresses_only() {
        for ok in ["8.8.8.8", "2606:4700::1", "2002:0808:0808::"] {
            assert!(public_address(ok.parse().unwrap()), "{ok}");
        }
        for bad in [
            "127.0.0.1",
            "10.1.2.3",
            "172.20.0.1",
            "192.168.7.5",
            "169.254.1.1",
            "100.100.1.1",
            "0.0.0.0",
            "::1",
            "fe80::1",
            "fd12::1",
            "::ffff:192.168.7.5",
        ] {
            assert!(!public_address(bad.parse().unwrap()), "{bad}");
        }
    }

    #[test]
    fn limits_hold() {
        let k = Key::new();
        let many = (0..2001).map(|n| good(&format!("e{n}"))).collect();
        let i = parse(&k, &index(&k, "Src", many, None)).unwrap();
        assert_eq!(i.entries.len(), 2000);
        assert_eq!(i.entries[0].id, "e0");
        let mut long = good("long");
        long["name"] = json!("n".repeat(81));
        let i = parse(&k, &index(&k, "Src", vec![long, good("ok")], None)).unwrap();
        assert_eq!(i.entries.len(), 1);
        assert!(parse(&k, &index(&k, &"s".repeat(81), vec![], None)).is_err());
    }

    #[test]
    fn duplicates_keep_the_first_and_other_formats_are_refused() {
        let k = Key::new();
        let mut second = good("one");
        second["name"] = json!("Second");
        let i = parse(&k, &index(&k, "Src", vec![good("one"), second], None)).unwrap();
        assert_eq!((i.entries.len(), i.entries[0].name.as_str()), (1, "Name"));
        let bytes = serde_json::to_vec(&json!({"format": 2, "name": "S", "publisher": "P",
            "key": k.public(), "entries": []}))
        .unwrap();
        assert!(parse(&k, &bytes).is_err());
    }

    #[test]
    fn a_pinned_matching_key_refreshes() {
        let k = Key::new();
        let bytes = index(&k, "Src", vec![good("one")], None);
        let i = verify(
            URL,
            &bytes,
            k.sign(&bytes).as_bytes(),
            Some(&k.public()),
            &[],
        )
        .unwrap();
        assert_eq!(i.entries.len(), 1);
        let other = Key::new();
        let err = verify(
            URL,
            &bytes,
            k.sign(&bytes).as_bytes(),
            Some(&other.public()),
            &[],
        )
        .unwrap_err();
        assert!(err.downcast_ref::<KeyChanged>().is_some());
        let err = verify(
            URL,
            &bytes,
            other.sign(&bytes).as_bytes(),
            Some(&other.public()),
            &[],
        )
        .unwrap_err();
        assert!(err.downcast_ref::<SignatureInvalid>().is_some());
    }

    #[test]
    fn the_signed_url_must_match() {
        let k = Key::new();
        let bytes = index(&k, "Src", vec![], None);
        let err = verify(
            "https://x/other.json",
            &bytes,
            k.sign(&bytes).as_bytes(),
            None,
            &[],
        )
        .unwrap_err();
        assert!(err.downcast_ref::<UrlMismatch>().is_some());
    }

    #[test]
    fn serial_is_required() {
        let k = Key::new();
        let mut v: Value = serde_json::from_slice(&index(&k, "Src", vec![], None)).unwrap();
        assert_eq!(
            parse(&k, &serde_json::to_vec(&v).unwrap()).unwrap().serial,
            1
        );
        v.as_object_mut().unwrap().remove("serial");
        assert!(parse(&k, &serde_json::to_vec(&v).unwrap()).is_err());
    }

    #[test]
    fn dot_names_are_not_repositories() {
        assert!(repository("https://github.com/../r").is_none());
        assert!(repository("https://github.com/o/..").is_none());
        assert!(repository("https://github.com/o/.").is_none());
        assert!(repository("https://gitlab.com/o/../r").is_none());
        assert!(repository("https://github.com/o/r").is_some());
    }

    #[test]
    fn the_facts_for_the_store_are_optional_and_a_bad_one_is_ignored() {
        let mut v = json!({
            "id": "alpha", "type": "recomp", "name": "Alpha", "publisher": "p",
            "repository": "https://github.com/o/alpha", "updated": "2026-12-01"
        });
        assert_eq!(entry(&v).unwrap().shown, Shown::default());
        let facts = json!({
            "cover": "https://example.org/c.jpg", "hero": "https://example.org/h.jpg",
            "genre": "rpg", "features": ["60 FPS", "Mods"], "stars": 12, "size": 1500000,
            "added": "2026-10-26", "year": 1998, "developer": "Studio"
        });
        for (k, value) in facts.as_object().unwrap() {
            v[k] = value.clone();
        }
        let good = entry(&v).unwrap().shown;
        assert_eq!(good.cover.as_deref(), Some("https://example.org/c.jpg"));
        assert_eq!(
            (good.stars, good.size, good.year),
            (Some(12), Some(1_500_000), Some(1998))
        );
        assert_eq!(good.features, ["60 FPS", "Mods"]);
        assert_eq!(good.added.as_deref(), Some("2026-10-26"));
        for (k, bad) in [
            ("cover", json!("http://example.org/c.jpg")),
            ("hero", json!(7)),
            ("genre", json!("g".repeat(25))),
            ("features", json!([1, "f".repeat(25)])),
            ("stars", json!(-1)),
            ("size", json!("148 MB")),
            ("added", json!("yesterday")),
            ("year", json!(3)),
            ("developer", json!("")),
        ] {
            v[k] = bad;
        }
        assert_eq!(
            entry(&v).unwrap().shown,
            Shown::default(),
            "the entry stays"
        );
        v["features"] = json!(vec!["f"; 40]);
        assert_eq!(entry(&v).unwrap().shown.features.len(), FEATURES_MAX);
    }
}
