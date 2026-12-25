//! The platforms a source names, the drawing each has (`assets/brand/platforms`) and the few
//! letters beside it. Xbox and Switch are known by the drawing: they have a number.

/// Name, drawing, letters.
const ALL: [(&str, &str, &str); 30] = [
    ("PlayStation", "ps1", ""),
    ("PlayStation 2", "ps2", ""),
    ("PlayStation 3", "ps3", ""),
    ("PlayStation 4", "ps4", ""),
    ("PlayStation 5", "ps5", ""),
    ("PSP", "psp", "PSP"),
    ("PS Vita", "vita", "Vita"),
    ("Xbox", "xbox", ""),
    ("Xbox 360", "xbox-360", "360"),
    ("Xbox One", "xbox", "One"),
    ("Xbox Series", "xbox", "Series"),
    ("Nintendo Switch", "switch", ""),
    ("Nintendo Switch 2", "switch-2", "2"),
    ("Wii", "wii", "Wii"),
    ("Wii U", "wii-u", "Wii U"),
    ("GameCube", "gamecube", "GC"),
    ("Nintendo 64", "n64", "N64"),
    ("Super Nintendo", "snes", "SNES"),
    ("NES", "nes", "NES"),
    ("Nintendo 3DS", "3ds", "3DS"),
    ("Nintendo DS", "ds", "DS"),
    ("Game Boy", "game-boy", "GB"),
    ("Game Boy Color", "game-boy", "GBC"),
    ("Game Boy Advance", "gba", "GBA"),
    ("Genesis", "genesis", "GEN"),
    ("Saturn", "saturn", "SAT"),
    ("Dreamcast", "dreamcast", "DC"),
    ("Arcade", "arcade", "ARC"),
    ("PC", "pc", "PC"),
    ("Mobile", "phone", "Phone"),
];

/// A platform's drawing and letters; none for one without a drawing.
pub fn mark(name: &str) -> Option<(&'static str, &'static str)> {
    let known = ALL.iter().find(|(is, ..)| is.eq_ignore_ascii_case(name));
    known.map(|(_, drawing, letters)| (*drawing, *letters))
}

/// The logo of a platform that is wider than high, and how wide for its height: a console with
/// its own lettering. Beside its written name a platform has its plain drawing instead.
pub fn wide(name: &str) -> Option<(&'static str, f32)> {
    Some(match mark(name)?.0 {
        "ps2" => ("ps2-wide", 2.4),
        "ps3" => ("ps3-wide", 2.4),
        "ps4" => ("ps4-wide", 3.5),
        "ps5" => ("ps5-wide", 3.5),
        _ => return None,
    })
}

/// Other words a person types for a platform.
pub fn words(name: &str) -> String {
    let short = mark(name).map_or("", |(_, letters)| letters);
    match name {
        "Super Nintendo" => "snes super famicom".into(),
        "Genesis" => "genesis mega drive".into(),
        "Mobile" => "android ios phone".into(),
        _ if name.starts_with("PlayStation") => {
            let n = name.trim_start_matches("PlayStation").trim();
            ["ps", if n.is_empty() { "1" } else { n }].concat()
        }
        _ => short.to_lowercase(),
    }
}
