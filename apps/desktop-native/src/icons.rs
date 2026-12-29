//! The one icon registry: Lucide 0.468.0 drawings (ISC, `assets/icons/LICENSE`), one SVG
//! file per name in `assets/icons/`. Add a name here and its SVG from the same Lucide release.
//! `devices`, `emulators`, `myinput`, `recomps` and `store` are MyGS's own.
use iced::widget::svg;

macro_rules! registry {
    ($($name:literal),* $(,)?) => {
        #[cfg(test)]
        const NAMES: &[&str] = &[$($name),*];
        fn bytes(name: &str) -> Option<&'static [u8]> {
            match name {
                $($name => Some(include_bytes!(concat!("../assets/icons/", $name, ".svg"))),)*
                _ => None,
            }
        }
    };
}

registry![
    "alert-circle",
    "alert-triangle",
    "arrow-left",
    "arrow-left-right",
    "arrow-right",
    "arrow-up",
    "arrow-up-to-line",
    "ban",
    "bell",
    "bell-ring",
    "blocks",
    "check",
    "chevron-down",
    "chevron-left",
    "chevron-right",
    "chevron-up",
    "circle-alert",
    "circle-check",
    "circuit-board",
    "clock",
    "clock-3",
    "copy",
    "corner-down-left",
    "cpu",
    "devices",
    "download",
    "ellipsis",
    "emulators",
    "external-link",
    "eye",
    "eye-off",
    "folder",
    "gamepad-2",
    "gauge",
    "hard-drive",
    "heart",
    "hourglass",
    "info",
    "key-round",
    "keyboard",
    "languages",
    "laptop",
    "layers",
    "library",
    "list",
    "loader-circle",
    "lock",
    "maximize-2",
    "memory-stick",
    "minimize-2",
    "minus",
    "monitor",
    "monitor-smartphone",
    "more-horizontal",
    "myinput",
    "package",
    "palette",
    "pause",
    "pencil",
    "play",
    "plus",
    "power",
    "puzzle",
    "qr-code",
    "radar",
    "radio",
    "recomps",
    "refresh-cw",
    "rotate-ccw",
    "rotate-cw",
    "save",
    "search",
    "server",
    "settings",
    "settings-2",
    "shield",
    "shield-alert",
    "sliders-horizontal",
    "smartphone",
    "sparkles",
    "square",
    "star",
    "store",
    "tablet",
    "thermometer",
    "trash-2",
    "trophy",
    "tv",
    "unplug",
    "user-round",
    "volume-2",
    "volume-x",
    "wifi-off",
    "wrench",
    "x",
    "zap",
];

/// The app's own icon: the white cross on its blue box.
const APP_ICON: &[u8] = include_bytes!("../../../assets/brand/app-icon/app-icon.svg");
/// The icon with the name beside it, for About.
const BOX_LOGO: &str = include_str!("../../../assets/brand/app-icon/logo.svg");
/// MyGS's logo: the blue cross with the name.
const LOGO: &str = include_str!("../../../assets/brand/svg/horizontal-color.svg");
/// The blue cross alone.
const CROSS: &[u8] = include_bytes!("../../../assets/brand/svg/icon-color.svg");

/// An icon by registry name; `None` for a name outside the registry.
#[cfg(test)]
pub fn handle(name: &str) -> Option<svg::Handle> {
    bytes(name).map(svg::Handle::from_memory)
}

/// The drawing of an icon that must exist. The app icon stands in for a missing one, but in a test
/// that fails.
fn drawing(name: &str) -> &'static [u8] {
    bytes(name).unwrap_or_else(|| {
        if cfg!(test) {
            panic!("no icon {name:?} in assets/icons")
        }
        APP_ICON
    })
}

pub fn known(name: &str) -> svg::Handle {
    svg::Handle::from_memory(drawing(name))
}

macro_rules! platforms {
    ($($name:literal $rest:literal),* $(,)?) => {
        /// A platform's drawing (`state::platforms`), in its own colours or without: flat tones or
        /// grey, whichever is clearer for that logo at the size of a card.
        pub fn platform(name: &str, colour: bool) -> Option<svg::Handle> {
            let [plain, coloured]: [&'static [u8]; 2] = match name {
                $($name => [
                    include_bytes!(concat!("../../../assets/brand/platforms/", $name, "-", $rest, ".svg")),
                    include_bytes!(concat!("../../../assets/brand/platforms/", $name, "-color.svg")),
                ],)*
                _ => return None,
            };
            Some(svg::Handle::from_memory(if colour { coloured } else { plain }))
        }
    };
}

platforms![
    "ps1" "flat",
    "ps2" "grey",
    "ps3" "grey",
    "ps4" "grey",
    "ps5" "flat",
    "ps2-wide" "grey",
    "ps3-wide" "grey",
    "ps4-wide" "grey",
    "ps5-wide" "grey",
    "psp" "grey",
    "vita" "flat",
    "xbox" "flat",
    "xbox-360" "grey",
    "switch" "flat",
    "switch-2" "grey",
    "wii" "flat",
    "wii-u" "flat",
    "gamecube" "flat",
    "n64" "grey",
    "snes" "grey",
    "nes" "grey",
    "3ds" "flat",
    "ds" "flat",
    "game-boy" "grey",
    "gba" "grey",
    "genesis" "grey",
    "saturn" "grey",
    "dreamcast" "flat",
    "arcade" "grey",
    "pc" "flat",
    "phone" "flat"
];

/// A device in the hand of the controllers' drawings (`views/devices/controllers/art.rs`), its
/// screen lit in `color`.
pub fn device(kind: crate::state::devices::DeviceType, color: Option<&str>) -> svg::Handle {
    use crate::state::devices::DeviceType;
    let drawing = match kind {
        DeviceType::Phone => include_str!("../assets/devices/phone.svg"),
        DeviceType::Tablet => include_str!("../assets/devices/tablet.svg"),
        DeviceType::Tv => include_str!("../assets/devices/tv.svg"),
        _ => include_str!("../assets/devices/pc.svg"),
    };
    let Some(color) = color else {
        return svg::Handle::from_memory(drawing.as_bytes());
    };
    let lit = format!("fill=\"{color}\" fill-opacity=\".4\"");
    let drawing = drawing.replace("fill=\"#4c8dff\" fill-opacity=\".16\"", &lit);
    svg::Handle::from_memory(drawing.replace("#4c8dff", color).into_bytes())
}

pub fn favorite() -> svg::Handle {
    static HEART: std::sync::OnceLock<svg::Handle> = std::sync::OnceLock::new();
    HEART
        .get_or_init(|| {
            svg::Handle::from_memory(
                include_str!("../assets/icons/heart.svg")
                    .replace("fill=\"none\"", "fill=\"currentColor\"")
                    .into_bytes(),
            )
        })
        .clone()
}

pub fn app_icon() -> svg::Handle {
    svg::Handle::from_memory(APP_ICON)
}

pub fn cross() -> svg::Handle {
    svg::Handle::from_memory(CROSS)
}

pub fn box_logo() -> svg::Handle {
    svg::Handle::from_memory(BOX_LOGO.as_bytes())
}

// The fixed-size masks are built from the registry SVG files with
// tools/icon-pixels.mjs. Keep the vector source at every other display scale.
thread_local! { static UNIT_SCALE: std::cell::Cell<bool> = const { std::cell::Cell::new(true) }; }

pub fn set_scale(scale: f32) {
    UNIT_SCALE.set(scale == 1.);
}

pub fn optical(key: &str) -> Option<svg::Handle> {
    if !UNIT_SCALE.get() {
        return None;
    }
    type Handles = std::collections::HashMap<String, svg::Handle>;
    static ASSETS: std::sync::OnceLock<Handles> = std::sync::OnceLock::new();
    ASSETS
        .get_or_init(|| {
            let files: std::collections::HashMap<String, String> =
                serde_json::from_str(include_str!("../assets/icons/optical.json"))
                    .expect("bundled optical icons");
            files
                .into_iter()
                .map(|(key, data)| (key, svg::Handle::from_memory(data.into_bytes())))
                .collect()
        })
        .get(key)
        .cloned()
}

pub fn wordmark() -> svg::Handle {
    // Supply the CSS viewport before resvg fits the original viewBox. Otherwise
    // the backend rounds the intrinsic height after scaling to the widget width.
    static MARK: std::sync::OnceLock<svg::Handle> = std::sync::OnceLock::new();
    MARK.get_or_init(|| {
        let viewport = format!(
            r#"<svg width="{}" height="{}" "#,
            crate::tokens::BRAND_MARK,
            crate::tokens::BRAND_HEIGHT
        );
        svg::Handle::from_memory(LOGO.replacen("<svg ", &viewport, 1).into_bytes())
    })
    .clone()
}

/// TopNav requests Lucide at 1.7 units, independently of the 24-unit viewBox.
pub fn nav(name: &str) -> svg::Handle {
    optical(&format!("tab/{name}")).unwrap_or_else(|| styled(name, "1.7", false))
}

pub fn styled(name: &str, stroke: &str, filled: bool) -> svg::Handle {
    let xml = std::str::from_utf8(drawing(name)).expect("bundled icon");
    svg::Handle::from_memory(
        xml.replace(
            r#"stroke-width="2""#,
            &format!(r#"stroke-width="{stroke}""#),
        )
        .replace(
            r#"fill="none""#,
            if filled {
                r#"fill="currentColor""#
            } else {
                r#"fill="none""#
            },
        )
        .into_bytes(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn optical_sizes_have_a_scalable_fallback() {
        for key in [
            "window/bell",
            "tab/library",
            "rail/monitor",
            "source/other/28",
        ] {
            assert!(optical(key).is_some(), "{key}");
        }
        set_scale(1.5);
        assert!(optical("window/bell").is_none());
        set_scale(1.);
    }

    /// The names written where an icon is drawn. One that comes from a table is caught as soon
    /// as a test or a scene of the gallery draws it.
    #[test]
    fn every_icon_named_in_the_code_exists() {
        fn read(folder: &std::path::Path, seen: &mut usize) {
            for entry in std::fs::read_dir(folder).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    read(&path, seen);
                    continue;
                }
                if path.extension().is_none_or(|kind| kind != "rs") {
                    continue;
                }
                let mut code = std::fs::read_to_string(&path).unwrap();
                code.retain(|c| !c.is_whitespace());
                for call in ["icon", "icon_maybe", "tool", "styled"] {
                    for rest in code.split(&format!("{call}(\"")).skip(1) {
                        let name = rest.split('"').next().unwrap();
                        assert!(bytes(name).is_some(), "{name:?} in {}", path.display());
                        *seen += 1;
                    }
                }
            }
        }
        let mut seen = 0;
        let code = concat!(env!("CARGO_MANIFEST_DIR"), "/src");
        read(std::path::Path::new(code), &mut seen);
        assert!(seen > 40, "{seen}");
    }

    #[test]
    fn every_icon_is_an_svg_and_unknown_names_have_none() {
        for name in NAMES {
            let svg = std::str::from_utf8(bytes(name).unwrap()).unwrap();
            assert!(
                svg.starts_with("<svg") && svg.contains("currentColor"),
                "{name}"
            );
        }
        assert!(handle("no-such-icon").is_none());
        assert!(std::panic::catch_unwind(|| known("no-such-icon")).is_err());
        assert!(LOGO.contains("<svg") && BOX_LOGO.contains("<svg"));
        // The footer's box has the drawing's own proportions.
        let brand = crate::tokens::BRAND_MARK / crate::tokens::BRAND_HEIGHT;
        assert!(LOGO.contains(r#"viewBox="0 0 321 144""#) && (brand - 321. / 144.).abs() < 0.01);
    }
}
