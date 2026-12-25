use super::*;
use crate::origins::Control;
use crate::pads::PadFamily;
use std::path::Path;

/// Every origin Steam Input reports for the families MyGS draws.
const RANGES: [(&str, std::ops::RangeInclusive<u32>); 5] = [
    ("dualshock4", 50..=103),
    ("xbox_series", 114..=147),
    ("xbox_360", 153..=181),
    ("switch_pro", 192..=225),
    ("dualsense", 258..=316),
];

const BASES: [GlyphBase; 3] = [GlyphBase::Knockout, GlyphBase::Light, GlyphBase::Dark];
const FACES: [FaceColor; 3] = [FaceColor::Neutral, FaceColor::Color, FaceColor::Solid];
const OWN: &str = "/r/native/sdk64/steamclient.so";

fn style(base: GlyphBase, face: FaceColor) -> GlyphStyle {
    GlyphStyle { base, face }
}

fn shipped() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../stores/steam/runtime/native/glyphs")
}

#[test]
fn every_origin_of_each_family_has_a_glyph() {
    let own = Path::new(OWN);
    let dark = style(GlyphBase::Dark, FaceColor::Neutral);
    for (family, range) in RANGES {
        for origin in range {
            assert_eq!(
                glyph_file(own, origin, GlyphSize::Small, dark),
                Some(PathBuf::from(format!(
                    "/r/native/glyphs/{family}/{origin}-dark-32.png"
                ))),
                "origin {origin}"
            );
        }
    }
    let pads = [
        PadFamily::Xbox,
        PadFamily::Xbox360,
        PadFamily::DualShock4,
        PadFamily::DualSense,
        PadFamily::DualSenseEdge,
        PadFamily::SwitchPro,
    ];
    for family in pads {
        for c in (0..29).map(Control) {
            assert!(
                glyph_file(own, c.origin(family), GlyphSize::Large, GlyphStyle::LEGACY).is_some()
            );
        }
    }
    for origin in [0, 104, 317] {
        assert_eq!(glyph_file(own, origin, GlyphSize::Small, dark), None);
    }
}

#[test]
fn faces_take_colour_and_other_buttons_ignore_it() {
    let own = Path::new(OWN);
    let file = |origin, base, face| {
        glyph_file(own, origin, GlyphSize::Medium, style(base, face))
            .unwrap()
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned()
    };
    assert_eq!(
        file(114, GlyphBase::Light, FaceColor::Color),
        "114-light-color-128.png"
    );
    assert_eq!(
        file(258, GlyphBase::Knockout, FaceColor::Solid),
        "258-knockout-solid-128.png"
    );
    assert_eq!(
        file(50, GlyphBase::Dark, FaceColor::Neutral),
        "50-dark-128.png"
    );
    // Switch faces stay neutral, as in Steam; a bumper has no colour.
    assert_eq!(
        file(192, GlyphBase::Dark, FaceColor::Color),
        "192-dark-128.png"
    );
    assert_eq!(
        file(118, GlyphBase::Knockout, FaceColor::Solid),
        "118-knockout-128.png"
    );
}

#[test]
fn steam_style_flags_map_to_base_and_face() {
    let from = GlyphStyle::from_flags;
    assert_eq!(from(0), style(GlyphBase::Knockout, FaceColor::Color));
    assert_eq!(from(1), style(GlyphBase::Light, FaceColor::Color));
    assert_eq!(from(2), style(GlyphBase::Dark, FaceColor::Color));
    assert_eq!(from(0x11), style(GlyphBase::Light, FaceColor::Neutral));
    assert_eq!(from(0x22), style(GlyphBase::Dark, FaceColor::Solid));
    assert_eq!(from(0x30), style(GlyphBase::Knockout, FaceColor::Neutral));
}

#[test]
fn every_origin_has_a_name() {
    for (_, range) in RANGES {
        for origin in range {
            assert!(!origin_name(origin).is_empty(), "origin {origin}");
        }
    }
    assert_eq!(origin_name(50), "Cross");
    assert_eq!(origin_name(114), "A");
    assert_eq!(origin_name(192), "A");
    assert_eq!(origin_name(193), "B");
    assert_eq!(origin_name(265), "Create");
    assert_eq!(origin_name(312), "D-pad");
    assert_eq!(origin_name(0), "");
    assert_eq!(origin_name(400), "");
}

#[test]
fn renders_exist_for_every_svg() {
    let own = shipped().join("../sdk64/steamclient.so");
    for (_, range) in RANGES {
        for origin in range {
            for base in BASES {
                for face in FACES {
                    for size in [GlyphSize::Small, GlyphSize::Medium, GlyphSize::Large] {
                        let png = glyph_file(&own, origin, size, style(base, face)).unwrap();
                        let meta =
                            std::fs::symlink_metadata(&png).unwrap_or_else(|_| panic!("{png:?}"));
                        assert!(meta.is_file() && meta.len() > 0, "{png:?}");
                    }
                    let large = glyph_file(&own, origin, GlyphSize::Large, style(base, face));
                    // The stand-in answers SVG requests with the large render's name.
                    let svg = large.unwrap().with_extension("svg");
                    assert!(svg.is_file(), "{svg:?}");
                }
            }
        }
    }
}
