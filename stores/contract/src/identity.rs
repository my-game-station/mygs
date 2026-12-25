//! Game ids and platform names: the vocabulary MyGS owns (STANDARD.md, game ids). Every game
//! source sends ids as `{scheme, value}`; a known scheme's value has a fixed shape, an unknown
//! well-formed scheme is kept for grouping but drives no metadata match.
pub use mygs_extension::protocol::{Identity, MAX_IDS, merge_ids};

/// A scheme name and its value check.
pub type Scheme = (&'static str, fn(&str) -> bool);

/// Known id schemes, each with its value check.
pub const SCHEMES: &[Scheme] = &[
    ("steam-app", |v| digits(v, 10)),
    ("gog-product", |v| digits(v, 12)),
    ("epic-catalog", |v| {
        v.len() == 32
            && v.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    }),
    ("amazon-adg", |v| {
        v.strip_prefix("amzn1.adg.product.").is_some_and(|rest| {
            (1..=64).contains(&rest.len())
                && rest.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
        })
    }),
    ("itch", |v| digits(v, 12)),
    ("ps5-title", title_id),
    ("ps4-title", title_id),
    ("rom-sha1", |v| {
        v.len() == 40 && v.bytes().all(|b| b.is_ascii_hexdigit())
    }),
    ("igdb", |v| digits(v, 12)),
];

fn digits(v: &str, max: usize) -> bool {
    (1..=max).contains(&v.len()) && v.bytes().all(|b| b.is_ascii_digit())
}

/// A PlayStation title id: four capital letters, five digits (`PPSA01325`, `CUSA00552`).
fn title_id(v: &str) -> bool {
    let b = v.as_bytes();
    b.len() == 9
        && b[..4].iter().all(u8::is_ascii_uppercase)
        && b[4..].iter().all(u8::is_ascii_digit)
}

pub fn known_scheme(scheme: &str) -> bool {
    SCHEMES.iter().any(|(s, _)| *s == scheme)
}

/// Well-formed, and for a known scheme a value of the right shape.
pub fn check_id(id: &Identity) -> Result<(), String> {
    id.validate().map_err(|e| format!("{e:#}"))?;
    match SCHEMES.iter().find(|(s, _)| *s == id.scheme) {
        Some((s, ok)) if !ok(&id.value) => Err(format!("invalid {s} value")),
        _ => Ok(()),
    }
}

/// The ids that pass `check_id`, without duplicates, at most `MAX_IDS`, plus how many were
/// dropped. For sources whose games must keep working when one id is wrong.
pub fn keep_valid_ids(ids: Vec<Identity>) -> (Vec<Identity>, usize) {
    let total = ids.len();
    let mut kept: Vec<Identity> = Vec::new();
    for id in ids {
        if kept.len() < MAX_IDS && check_id(&id).is_ok() && !kept.contains(&id) {
            kept.push(id);
        }
    }
    let dropped = total - kept.len();
    (kept, dropped)
}

/// Canonical platform names, each with its aliases.
pub const PLATFORMS: &[(&str, &[&str])] = &[
    ("pc", &[]),
    ("windows", &["win"]),
    ("linux", &[]),
    ("macos", &["mac", "osx"]),
    ("ps1", &["psx", "playstation"]),
    ("ps2", &["playstation2"]),
    ("ps3", &["playstation3"]),
    ("ps4", &["playstation4"]),
    ("ps5", &["playstation5"]),
    ("psp", &[]),
    ("vita", &["psvita"]),
    ("xbox", &[]),
    ("xbox360", &["x360"]),
    ("xboxone", &[]),
    ("xboxseries", &["xsx"]),
    ("nes", &["famicom"]),
    ("snes", &["superfamicom", "sfc", "supernintendo"]),
    ("n64", &["nintendo64"]),
    ("gamecube", &["gc", "ngc"]),
    ("wii", &[]),
    ("wiiu", &[]),
    ("switch", &["ns", "nintendoswitch"]),
    ("switch2", &["nintendoswitch2"]),
    ("gb", &["gameboy"]),
    ("gbc", &["gameboycolor"]),
    ("gba", &["gameboyadvance"]),
    ("nds", &["ds", "nintendods"]),
    ("3ds", &["n3ds", "nintendo3ds"]),
    ("genesis", &["megadrive", "md"]),
    ("mastersystem", &["sms"]),
    ("saturn", &[]),
    ("dreamcast", &["dc"]),
    ("gamegear", &["gg"]),
    ("segacd", &["megacd"]),
    ("32x", &[]),
    ("atari2600", &["2600"]),
    ("arcade", &["mame"]),
    ("tg16", &["pcengine", "turbografx16"]),
    ("neogeo", &[]),
];

/// The canonical name for a platform name or alias, ignoring case; `None` when unknown.
pub fn canonical_platform(name: &str) -> Option<&'static str> {
    PLATFORMS
        .iter()
        .find(|(c, aliases)| {
            c.eq_ignore_ascii_case(name) || aliases.iter().any(|a| a.eq_ignore_ascii_case(name))
        })
        .map(|(c, _)| *c)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(scheme: &str, value: &str) -> Identity {
        Identity {
            scheme: scheme.into(),
            value: value.into(),
        }
    }

    #[test]
    fn known_schemes_check_their_value_shape() {
        for (s, good, bad) in [
            ("steam-app", "440", "abc"),
            ("gog-product", "1207658924", "12x"),
            (
                "epic-catalog",
                "4fe75bbc5a674f4f9b356b5c90567da5",
                "4FE75BBC",
            ),
            (
                "amazon-adg",
                "amzn1.adg.product.5ab4e2a1-0000-4c4b-9a5e-2b1f3c4d5e6f",
                "5ab4",
            ),
            ("itch", "12345", ""),
            ("ps5-title", "PPSA01325", "ppsa01325"),
            ("ps4-title", "CUSA00552", "CUSA0055"),
            ("rom-sha1", &"a".repeat(40), "abc"),
            ("igdb", "1942", "-1"),
        ] {
            assert!(known_scheme(s));
            assert!(check_id(&id(s, good)).is_ok(), "{s} {good}");
            assert!(check_id(&id(s, bad)).is_err(), "{s} {bad}");
        }
        assert!(!known_scheme("some-new-store"));
        assert!(check_id(&id("some-new-store", "anything")).is_ok());
        assert!(check_id(&id("Bad", "1")).is_err());
    }

    #[test]
    fn keep_valid_ids_drops_bad_and_repeated_ids() {
        let (kept, dropped) = keep_valid_ids(vec![
            id("steam-app", "440"),
            id("steam-app", "x"),
            id("steam-app", "440"),
            id("igdb", "7"),
        ]);
        assert_eq!(kept, vec![id("steam-app", "440"), id("igdb", "7")]);
        assert_eq!(dropped, 2);
        let many = (0..20).map(|n| id("igdb", &n.to_string())).collect();
        assert_eq!(keep_valid_ids(many).0.len(), MAX_IDS);
    }

    #[test]
    fn merge_puts_ids_first_then_the_old_identity() {
        let old = id("ps5-title", "PPSA01325");
        assert_eq!(
            merge_ids(Some(&old), &[id("igdb", "1"), old.clone()]),
            vec![id("igdb", "1"), old.clone()]
        );
        assert_eq!(merge_ids(Some(&old), &[]), vec![old]);
    }

    #[test]
    fn platform_names_are_canonical_ignoring_case() {
        assert_eq!(canonical_platform("PS5"), Some("ps5"));
        assert_eq!(canonical_platform("MegaDrive"), Some("genesis"));
        assert_eq!(canonical_platform("PCEngine"), Some("tg16"));
        assert_eq!(canonical_platform("windows"), Some("windows"));
        assert_eq!(canonical_platform("toaster"), None);
        let mut names: Vec<&str> = PLATFORMS
            .iter()
            .flat_map(|(c, a)| std::iter::once(*c).chain(a.iter().copied()))
            .collect();
        let total = names.len();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), total, "a name or alias is listed twice");
    }
}
