//! Where each form draws a setting: the Android stores,
//! when a change takes effect, the phone's and the TV's pages in their order, and the choices
//! only one form offers. Applied once to the built registry.
use super::{Choice, Definition, Form, FormValues, Place, Scope, Store};
use mygs_page::Restart;
use mygs_page::i18n::{Locale, text};
use serde_json::{Value, json};

/// Existing settings Android keeps too, with their `tv_settings` preference (`ClientSettings.kt`).
const ANDROID_STORES: [(&str, &str); 24] = [
    ("display.resolution", "resolution"),
    ("display.fps", "fps"),
    ("display.hdr", "hdr"),
    ("display.aspect", "picture_fit"),
    ("streaming.video_codec", "codec"),
    ("streaming.bitrate", "bitrate_mbps"),
    ("streaming.max_bitrate", "max_bitrate_mbps"),
    ("streaming.audio_codec", "audio_codec"),
    ("streaming.audio_channels", "audio_channels"),
    ("streaming.latency", "latency"),
    ("streaming.fec", "fec"),
    ("streaming.stats_overlay", "stats_overlay"),
    ("streaming.chroma", "chroma"),
    ("streaming.audio", "stream_audio"),
    ("streaming.audio_frame", "audio_frame"),
    ("streaming.microphone", "microphone"),
    ("appearance.sounds", "sounds"),
    ("appearance.sound_volume", "volume"),
    ("appearance.reduced_motion", "reduced_motion"),
    ("appearance.library_layout", "library_layout"),
    ("app.language", "language"),
    ("input.swap_face_buttons", "swap_face_buttons"),
    ("streaming.swap_mouse_buttons", "swap_mouse_buttons"),
    ("streaming.reverse_scroll", "reverse_scroll"),
];

/// "Takes effect" (the inventory's restart column). `streaming.microphone` and
/// `streaming.audio` go with each stream request, so a resume takes them: reconnect.
/// Unlisted: the next launch.
const RESTART: &[(&str, Restart)] = {
    use Restart::{Live, NextLaunch, Reconnect};
    &[
        ("app.language", Live),
        ("appearance.start_at_login", Live),
        ("appearance.reduced_motion", Live),
        ("appearance.library_layout", Live),
        ("appearance.sounds", Live),
        ("appearance.sound_volume", Live),
        ("updates.check_host", Live),
        ("app.update_check", Live),
        ("app.update_channel", Live),
        ("streaming.stats_overlay", Live),
        ("streaming.stats_bar", Live),
        ("streaming.stats_position", Live),
        ("app.picture_in_picture", Live),
        ("display.resolution", NextLaunch),
        ("display.fps", NextLaunch),
        ("display.hdr", NextLaunch),
        ("display.avoid_cutout", NextLaunch),
        ("streaming.video_codec", NextLaunch),
        ("streaming.audio_channels", NextLaunch),
        ("streaming.chroma", NextLaunch),
        ("streaming.show_on_host", NextLaunch),
        ("display.aspect", Reconnect),
        ("streaming.bitrate", Reconnect),
        ("streaming.max_bitrate", Reconnect),
        ("streaming.audio_codec", Reconnect),
        ("streaming.system_audio_effects", Reconnect),
        ("streaming.microphone", Reconnect),
        ("streaming.audio", Reconnect),
        ("streaming.audio_frame", Reconnect),
        ("streaming.latency", Reconnect),
        ("streaming.fec", Reconnect),
        ("streaming.frame_pacing", Reconnect),
        ("streaming.match_refresh", Reconnect),
        ("input.swap_face_buttons", Reconnect),
        ("streaming.swap_mouse_buttons", Reconnect),
        ("streaming.reverse_scroll", Reconnect),
        ("input.touch_mode", Reconnect),
        ("input.touch_sensitivity", Reconnect),
        ("input.deadzone", Reconnect),
        ("input.capture_mouse", Reconnect),
        ("input.on_screen", Reconnect),
        ("input.haptics", Reconnect),
        ("input.haptic_strength", Reconnect),
    ]
};

/// One form's pages: page id, then its groups, each with its rows in drawing order.
pub type Layout = &'static [(
    &'static str,
    &'static [(&'static str, &'static [&'static str])],
)];

/// The phone has no Library layout: Grid upright, Shelf sideways.
const PHONE_LOOK: [&str; 2] = ["appearance.reduced_motion", "app.language"];
const TV_LOOK: [&str; 3] = [
    "appearance.library_layout",
    "appearance.reduced_motion",
    "app.language",
];
const SOUNDS: [&str; 2] = ["appearance.sounds", "appearance.sound_volume"];
const PLAYING: [&str; 3] = [
    "streaming.stats_bar",
    "streaming.stats_position",
    "streaming.stats_overlay",
];
const UPDATES: [&str; 1] = ["updates.check_host"];
const DISPLAY: [&str; 5] = [
    "display.resolution",
    "display.fps",
    "display.hdr",
    "streaming.frame_pacing",
    "streaming.match_refresh",
];
const STREAMING: &[(&str, &[&str])] = &[
    (
        "video",
        &[
            "streaming.video_codec",
            "streaming.bitrate",
            "streaming.max_bitrate",
            "streaming.chroma",
        ],
    ),
    (
        "audio",
        &[
            "streaming.audio",
            "streaming.audio_channels",
            "streaming.microphone",
            "streaming.audio_codec",
            "streaming.system_audio_effects",
            "streaming.audio_frame",
        ],
    ),
    ("delivery", &["streaming.latency", "streaming.fec"]),
];

/// The phone's categories.
pub const PHONE: Layout = &[
    (
        "app",
        &[
            ("look", &PHONE_LOOK),
            ("sounds", &SOUNDS),
            ("updates", &UPDATES),
        ],
    ),
    (
        "picture",
        &[(
            "display",
            &[
                "display.resolution",
                "display.fps",
                "display.hdr",
                "streaming.frame_pacing",
                "streaming.match_refresh",
                "display.avoid_cutout",
                "display.aspect",
            ],
        )],
    ),
    ("streaming", STREAMING),
    (
        "input",
        &[(
            "controller",
            &[
                "input.on_screen",
                "input.haptics",
                "input.haptic_strength",
                "input.swap_face_buttons",
                "streaming.swap_mouse_buttons",
                "streaming.reverse_scroll",
                "input.capture_mouse",
                "input.touch_mode",
                "input.touch_sensitivity",
                "input.deadzone",
            ],
        )],
    ),
    (
        "stats",
        &[(
            "playing",
            &[
                "streaming.stats_bar",
                "streaming.stats_position",
                "streaming.stats_overlay",
                "app.picture_in_picture",
            ],
        )],
    ),
];

/// The TV's: no Controller category, its input values are fixed.
pub const TV: Layout = &[
    (
        "app",
        &[
            ("look", &TV_LOOK),
            ("sounds", &SOUNDS),
            ("playing", &PLAYING),
            ("updates", &UPDATES),
        ],
    ),
    ("picture", &[("display", &DISPLAY)]),
    ("streaming", STREAMING),
];

type FormChoices = (&'static str, Vec<Form>, Vec<(Value, &'static str)>);

/// Choices one form lists instead of the registry's `values`; an empty label is the value.
fn form_values() -> Vec<FormChoices> {
    let android = vec![Form::Phone, Form::Tv];
    let rates = |rates: &[i64]| {
        std::iter::once((json!(-1), "Display refresh"))
            .chain(rates.iter().map(|r| (json!(r), "")))
            .collect::<Vec<_>>()
    };
    vec![
        (
            "display.resolution",
            vec![Form::Desktop],
            vec![
                (json!("current"), "Current screen"),
                (json!("1280x720"), "1280 × 720"),
                (json!("1920x1080"), "1920 × 1080"),
                (json!("2560x1440"), "2560 × 1440"),
                (json!("3840x2160"), "3840 × 2160"),
            ],
        ),
        (
            "display.fps",
            vec![Form::Phone],
            rates(&[30, 50, 60, 75, 90, 100, 120, 144, 165, 240]),
        ),
        ("display.fps", vec![Form::Tv], rates(&[30, 60, 120])),
        (
            "appearance.library_layout",
            vec![Form::Tv],
            vec![(json!("shelf"), "Shelf"), (json!("grid"), "Grid")],
        ),
        (
            "app.language",
            android.clone(),
            vec![
                (json!("system"), "System default"),
                (json!("en"), "English"),
                (json!("ar"), "العربية"),
            ],
        ),
        (
            "streaming.audio_codec",
            android,
            vec![
                (json!("opus"), "Opus"),
                (json!("pcm"), "PCM"),
                (json!("dolby"), "Dolby Digital"),
            ],
        ),
    ]
}

/// The registry categories the desktop draws as pages, in its order (`state/settings.rs`).
pub const DESKTOP_PAGES: [&str; 7] = [
    "appearance",
    "display",
    "compatibility",
    "downloads",
    "streaming",
    "input",
    "hosting",
];

/// Shown definitions the desktop draws on its own page lines or not at all (`CUSTOM`,
/// `UNBOUND`): stage 4.
const DESKTOP_OWN: [&str; 4] = [
    "storage.default_location",
    "compatibility.umu_executable",
    "compatibility.custom_runtimes",
    "compatibility.components",
];

/// The desktop's rule (`state/settings.rs` `bound`): a registry page, not hidden or retired,
/// and a store it keeps: this device's `desktop.json` or autostart entry, else the host's.
fn on_desktop(def: &Definition) -> bool {
    if !DESKTOP_PAGES.contains(&def.category.as_str())
        || def.hidden
        || def.retire.is_some()
        || def.group == "store"
        || DESKTOP_OWN.contains(&def.key.as_str())
    {
        return false;
    }
    match def.stores.iter().find(|s| s.scope == Scope::Device) {
        Some(store) => {
            store
                .location
                .starts_with("mygs-desktop/desktop.json settings")
                || store.location.starts_with("desktop autostart entry")
        }
        None => def.stored_at(Scope::Host),
    }
}

/// The first of `keys` the catalogue has.
fn in_catalogue(keys: &[String]) -> Option<String> {
    keys.iter()
        .find(|k| text(Locale::English, k).is_some())
        .cloned()
}

pub(super) fn apply(all: &mut [Definition]) {
    for def in all.iter_mut() {
        let key = def.key.as_str();
        if let Some((_, pref)) = ANDROID_STORES.iter().find(|(k, _)| *k == key) {
            def.stores.push(Store {
                scope: Scope::Device,
                location: format!("Android tv_settings {pref}"),
            });
            def.stores.sort_by_key(|s| s.scope);
        }
        def.restart = RESTART.iter().find(|(k, _)| *k == key).map(|(_, r)| *r);
        if on_desktop(def) {
            def.forms.push(Form::Desktop);
        }
    }
    for (form, layout) in [(Form::Phone, PHONE), (Form::Tv, TV)] {
        let name = form.platform();
        for (page, groups) in layout {
            for (group, keys) in *groups {
                for key in *keys {
                    let def = all
                        .iter_mut()
                        .find(|d| d.key == *key)
                        .unwrap_or_else(|| panic!("{key} is placed but not defined"));
                    def.places.push(Place {
                        form,
                        category: (*page).into(),
                        group: (*group).into(),
                        label: in_catalogue(&[format!("{key}@android")]),
                        help: in_catalogue(&[
                            format!("{key}.help@{name}"),
                            format!("{key}.help@android"),
                        ]),
                    });
                    def.forms.push(form);
                }
            }
        }
    }
    for (key, forms, values) in form_values() {
        let def = all.iter_mut().find(|d| d.key == key).expect(key);
        let values = values
            .into_iter()
            .map(|(value, label)| Choice {
                label: if label.is_empty() {
                    value.to_string()
                } else {
                    label.into()
                },
                value,
            })
            .collect();
        def.form_values.push(FormValues { forms, values });
    }
}
