//! The message catalogues in `assets/i18n/`, read as they are. Ported from the web app's
//! `i18n/index.ts`.
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::fmt::Display;
use std::sync::OnceLock;

const EN: &str = include_str!("../assets/i18n/en.json");
const AR: &str = include_str!("../assets/i18n/ar.json");
const SETTINGS_AR: &str = include_str!("../assets/i18n/settings.ar.json");

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum Language {
    #[default]
    En,
    Ar,
}

impl Language {
    /// The tag a host reads a `locale` from.
    pub fn tag(self) -> &'static str {
        match self {
            Language::En => "en",
            Language::Ar => "ar",
        }
    }
}

/// The language of the window: `App` opens it before it updates or draws.
mod window {
    use super::Language::{self, Ar, En};
    use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

    #[cfg(not(test))]
    static ARABIC: AtomicBool = AtomicBool::new(false);
    // Tests run side by side, each in a language of its own.
    #[cfg(test)]
    thread_local! { static ARABIC: &'static AtomicBool = Box::leak(Box::new(AtomicBool::new(false))); }

    #[cfg(not(test))]
    fn arabic() -> &'static AtomicBool {
        &ARABIC
    }
    #[cfg(test)]
    fn arabic() -> &'static AtomicBool {
        ARABIC.with(|arabic| *arabic)
    }
    pub fn open(language: Language) {
        arabic().store(language == Ar, Relaxed);
    }
    pub fn current() -> Language {
        if arabic().load(Relaxed) { Ar } else { En }
    }
}
pub use window::{current, open};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Ltr,
    Rtl,
}

fn parse(text: &str) -> Map<String, Value> {
    // The catalogues are bundled and checked by the tests below; a broken one is a build bug.
    serde_json::from_str(text).expect("bundled catalogue is a JSON object")
}

fn catalogue(language: Language) -> &'static Map<String, Value> {
    static EN_MAP: OnceLock<Map<String, Value>> = OnceLock::new();
    static AR_MAP: OnceLock<Map<String, Value>> = OnceLock::new();
    match language {
        Language::En => EN_MAP.get_or_init(|| parse(EN)),
        Language::Ar => AR_MAP.get_or_init(|| {
            let mut map = parse(AR);
            for text in map.values_mut() {
                // A line reads the way of its first letter. One that opens with a name or a
                // number, or may, says with an invisible mark that it reads from the right.
                if let Value::String(text) = text
                    && !text.starts_with(|c| matches!(c, '\u{0600}'..='\u{06ff}' | '\u{200f}'))
                {
                    text.insert(0, '\u{200f}');
                }
            }
            map
        }),
    }
}

fn registry_ar() -> &'static Map<String, Value> {
    static MAP: OnceLock<Map<String, Value>> = OnceLock::new();
    MAP.get_or_init(|| parse(SETTINGS_AR))
}

/// The `app.language` setting ("system", "en", "ar") against the system's locale.
pub fn resolve_language(setting: &str, system: &str) -> Language {
    match setting {
        "en" => Language::En,
        "ar" => Language::Ar,
        _ if system.to_ascii_lowercase().starts_with("ar") => Language::Ar,
        _ => Language::En,
    }
}

/// The system locale as the web view reports `navigator.language`: `LC_ALL`, `LC_MESSAGES`, `LANG`.
pub fn system_locale() -> String {
    ["LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .filter_map(|name| std::env::var(name).ok())
        .find(|value| !value.is_empty())
        .unwrap_or_default()
}

/// The language of the saved settings, for a process without the app's window.
pub fn saved() -> Language {
    let settings = mygs_bridge::bridge::saved_settings()
        .inspect_err(|e| mygs_library::log::line("i18n", &format!("settings unavailable: {e}")))
        .unwrap_or_default();
    let setting = settings["language"].as_str().unwrap_or("system");
    resolve_language(setting, &system_locale())
}

pub fn direction(language: Language) -> Direction {
    match language {
        Language::Ar => Direction::Rtl,
        Language::En => Direction::Ltr,
    }
}

/// The text of `key` in `language`, English when it has none, the key itself when neither does.
pub fn t(language: Language, key: &str) -> String {
    catalogue(language)
        .get(key)
        .or_else(|| catalogue(Language::En).get(key))
        .and_then(Value::as_str)
        .unwrap_or(key)
        .to_owned()
}

/// A version or another Latin word group beside translated words, for the screen only. In an
/// Arabic line its parts would change places.
pub fn isolated(language: Language, text: String) -> String {
    match language {
        Language::Ar => format!("\u{2066}{text}\u{2069}"),
        Language::En => text,
    }
}

/// `t` with `{name}` placeholders filled from `vars`; unknown placeholders stay as written.
pub fn t_with(language: Language, key: &str, vars: &[(&str, &str)]) -> String {
    let vars: Vec<(&str, &dyn Display)> = vars.iter().map(|(n, v)| (*n, v as _)).collect();
    fill(&t(language, key), &vars)
}

/// The Arabic of an English text: its own entry in ar.json, else that of the key with this text.
fn arabic() -> &'static HashMap<&'static str, &'static str> {
    static MAP: OnceLock<HashMap<&str, &str>> = OnceLock::new();
    MAP.get_or_init(|| {
        let (en, ar) = (catalogue(Language::En), catalogue(Language::Ar));
        let mut map = HashMap::new();
        for (key, text) in ar {
            let english = en.get(key).and_then(Value::as_str);
            let text = text.as_str().unwrap_or_default();
            match english {
                Some(english) => _ = map.entry(english).or_insert(text),
                None => _ = map.insert(key.as_str(), text),
            }
        }
        map
    })
}

/// A text of this app in the window's language. Its English is its key in ar.json; it may be
/// that of a named key as well. Only literals: a host's or a store's words are never looked up.
pub fn tr(english: &'static str) -> &'static str {
    match current() {
        Language::En => english,
        Language::Ar => arabic().get(english).copied().unwrap_or(english),
    }
}

/// Marks a text that `tr` or `tr_with` gets from a variable, so the catalogue is checked for it.
pub const fn later(english: &'static str) -> &'static str {
    english
}

/// `tr` of a whole sentence with its changing parts as `{name}`.
pub fn tr_with(english: &'static str, vars: &[(&str, &dyn Display)]) -> String {
    fill(tr(english), vars)
}

/// `one` or `many` with its `{n}`. Arabic has a form for two, for a few and for many, kept
/// under `many` and `#one`, `#two` or `#few`.
pub fn count(n: usize, one: &'static str, many: &'static str) -> String {
    count_with(n, one, many, &[])
}

pub fn count_with(
    n: usize,
    one: &'static str,
    many: &'static str,
    vars: &[(&str, &dyn Display)],
) -> String {
    let mut vars = vars.to_vec();
    vars.push(("n", &n));
    let text = match (current(), n) {
        (Language::En, 1) => one,
        (Language::En, _) => many,
        (Language::Ar, _) => {
            let form = match (n, n % 100) {
                (1, _) => "#one",
                (2, _) => "#two",
                (_, 3..=10) => "#few",
                (_, 0..=2) if n >= 100 => "#hundreds",
                _ => "",
            };
            let own = arabic().get(format!("{many}{form}").as_str());
            own.copied().unwrap_or_else(|| tr(many))
        }
    };
    fill(text, &vars)
}

fn fill(text: &str, vars: &[(&str, &dyn Display)]) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        match after.find('}') {
            Some(close)
                if after[..close]
                    .chars()
                    .all(|c| c.is_alphanumeric() || c == '_') =>
            {
                let name = &after[..close];
                match vars.iter().find(|(n, _)| *n == name) {
                    Some((_, value)) => out.push_str(&value.to_string()),
                    None => out.push_str(&rest[open..open + close + 2]),
                }
                rest = &after[close + 1..];
            }
            _ => {
                out.push('{');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// `key` for `count` things as `{n}`, in the word forms of Arabic: `<key>.one` to `<key>.other`.
pub fn t_count(language: Language, key: &str, count: u64) -> String {
    let form = match (count, count % 100) {
        (1, _) => "one",
        (2, _) => "two",
        (_, 3..=10) => "few",
        (_, 11..=99) => "many",
        _ => "other",
    };
    t_with(
        language,
        &format!("{key}.{form}"),
        &[("n", &count.to_string())],
    )
}

/// A registry label in `language`: `id` is the setting key or `key=value`, `english` the
/// registry's own text.
pub fn setting_text(language: Language, id: &str, english: &str) -> String {
    match language {
        Language::Ar => registry_ar().get(id).and_then(Value::as_str),
        Language::En => None,
    }
    .unwrap_or(english)
    .to_owned()
}

/// Words as a search compares them: small letters, and Arabic as it is typed, without its vowel
/// signs and with one form of alef, of teh and heh, and of yeh.
pub fn searched(words: &str) -> String {
    let same = |c| match c {
        'أ' | 'إ' | 'آ' | 'ٱ' => Some('ا'),
        'ة' => Some('ه'),
        'ى' => Some('ي'),
        // Vowel signs, the long stroke, and the marks that turn a line round.
        '\u{64b}'..='\u{65f}' | '\u{670}' | '\u{640}' | '\u{200e}' | '\u{200f}' => None,
        c => Some(c),
    };
    words.to_lowercase().chars().filter_map(same).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_search_reads_arabic_as_it_is_typed() {
        assert_eq!(searched("إحصاءات البثّ"), searched("احصاءات البث"));
        assert_eq!(searched("الدِّقَّة"), "الدقه");
        assert_eq!(searched("المستوى أـولًا"), "المستوي اولا");
        assert_eq!(searched("\u{200f}Wi-Fi"), "wi-fi");
    }
    use std::collections::BTreeSet;

    fn placeholders(text: &str) -> Vec<String> {
        let mut found: Vec<String> = text
            .split('{')
            .skip(1)
            .filter_map(|part| part.split_once('}'))
            .map(|(name, _)| name.to_owned())
            .filter(|name| name.chars().all(|c| c.is_alphanumeric() || c == '_'))
            .collect();
        found.sort();
        found
    }

    fn without_placeholders(text: &str) -> String {
        let mut parts = text.split('{');
        let first = parts.next().unwrap_or_default().to_owned();
        parts.fold(first, |all, part| {
            all + part.split_once('}').map_or(part, |p| p.1)
        })
    }

    #[test]
    fn catalogue_parity_every_key_in_english_and_arabic_with_the_same_placeholders() {
        let (en, ar) = (catalogue(Language::En), catalogue(Language::Ar));
        assert!(en.len() > 100);
        for (key, text) in en {
            let text = text.as_str().unwrap_or_else(|| panic!("{key} is text"));
            let arabic = ar.get(key).and_then(Value::as_str);
            let arabic = arabic.unwrap_or_else(|| panic!("{key} has no Arabic"));
            assert_eq!(placeholders(arabic), placeholders(text), "{key}");
        }
    }

    mod support {
        include!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/support/rs_files.rs"
        ));
    }

    /// Every literal of a source file with the call it stands in and every call around that one;
    /// tests and comments left out.
    fn literals(source: &str) -> Vec<(String, Vec<String>)> {
        let chars: Vec<char> = source.chars().collect();
        let at = |i: usize, text: &str| {
            text.chars()
                .enumerate()
                .all(|(n, c)| chars.get(i + n) == Some(&c))
        };
        let (mut found, mut calls, mut skip) = (Vec::new(), Vec::<String>::new(), None);
        let mut i = 0;
        while i < chars.len() {
            match chars[i] {
                '/' if at(i, "//") => {
                    while chars.get(i).is_some_and(|c| *c != '\n') {
                        i += 1;
                    }
                }
                '#' if at(i, "#[cfg(test)]") || at(i, "#[test]") => {
                    skip = skip.or(Some(calls.len()));
                    while chars[i] != ']' {
                        i += 1;
                    }
                }
                'r' if at(i, "r#\"") => {
                    i += 3;
                    while !at(i, "\"#") {
                        i += 1;
                    }
                    i += 1;
                }
                // A character, not a lifetime.
                '\'' if chars.get(i + 1) == Some(&'\\') => {
                    i += 3;
                    while chars[i] != '\'' {
                        i += 1;
                    }
                }
                '\'' if chars.get(i + 2) == Some(&'\'') => i += 2,
                '"' => {
                    let mut text = String::new();
                    i += 1;
                    while chars[i] != '"' {
                        match (chars[i], chars.get(i + 1)) {
                            // A line that goes on in the next one.
                            ('\\', Some('\n')) => {
                                while chars[i + 1].is_whitespace() {
                                    i += 1;
                                }
                            }
                            ('\\', Some(next)) => {
                                text.push(*next);
                                i += 1;
                            }
                            (c, _) => text.push(c),
                        }
                        i += 1;
                    }
                    if skip.is_none() {
                        found.push((text, calls.clone()));
                    }
                }
                open @ ('(' | '[' | '{') => {
                    let name =
                        |c: &&char| c.is_alphanumeric() || matches!(c, '_' | '!' | ':' | '.');
                    let end = if open == '{' { 0 } else { i };
                    let name: String = chars[..end].iter().rev().take_while(name).collect();
                    calls.push(name.chars().rev().collect());
                }
                ')' | ']' | '}' => {
                    calls.pop();
                    if chars[i] == '}' && skip == Some(calls.len()) {
                        skip = None;
                    }
                }
                ';' if skip == Some(calls.len()) => skip = None,
                _ => {}
            }
            i += 1;
        }
        found
    }

    fn last(call: &str) -> &str {
        let last = call.rsplit("::").next().unwrap_or_default();
        // A field of `json!` before the call.
        last.trim_start_matches(':')
    }

    /// The sources in `areas`, tests and test scenes left out.
    fn sources(areas: &[&str]) -> Vec<(String, String)> {
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let shown = |path: &std::path::PathBuf| {
            let name = path.strip_prefix(&src).unwrap().to_string_lossy();
            areas.iter().any(|a| name.starts_with(a))
                && ![
                    "tests",
                    "testing",
                    "test_support",
                    "shots",
                    "gallery",
                    "fixtures",
                    "gpu.rs",
                ]
                .iter()
                .any(|word| name.contains(word))
        };
        let files = support::rs_files(&src).into_iter().filter(shown);
        files
            .map(|p| {
                (
                    p.display().to_string(),
                    std::fs::read_to_string(&p).unwrap(),
                )
            })
            .collect()
    }

    /// The words a person reads are asked for with `tr`, so they have an Arabic text. Names,
    /// units and words of the code itself are not; each is here because it is one of those.
    #[test]
    fn no_words_are_shown_without_asking_for_their_language() {
        const ASKS: &[&str] = &[
            "tr",
            "tr_with",
            "later",
            "count",
            "count_with",
            "t",
            "t_with",
        ];
        // The overlay is a program of its own, with its own test.
        const AREAS: &[&str] = &["views/", "ui/", "shell/", "state/", "components/"];
        const NOT_SHOWN: &[&str] = &[
            "log::line",
            "expect",
            "panic!",
            "assert!",
            "assert_eq!",
            "debug_assert!",
            "unreachable!",
            "concat!",
            "include_bytes!",
            "with_name",
            "write_str",
            "debug_struct",
        ];
        // Settings categories and the groups of the stream's settings: compared, shown by key.
        const KEYS: &[&str] = &[
            "Appearance",
            "Picture",
            "Compatibility",
            "Downloads",
            "Streaming",
            "Input",
            "Hosting",
            "Extensions",
            "Accounts",
            "Game information",
            // The name of a reply.
            "Sources",
            "About",
            "Stream",
            "Sound",
            "Controls",
            "Info",
            "MyGS",
        ];
        // What a host, a store or a pad's model sends, compared here.
        const SENT: &[&str] = &[
            "Needs ",
            "Failed",
            "Unknown",
            "Controller",
            "This host",
            "Steam account …",
            "TZif",
            "test server",
            "public test",
        ];
        const NAMES: &[&str] = &[
            // As they stand on the page where the key is made.
            "OAuth Redirect URL:",
            "Client Type:",
            "Confidential",
            // The platforms, by the names the sources give them.
            "Arcade",
            "Dreamcast",
            "GameCube",
            "Genesis",
            "Mobile",
            "One",
            "Phone",
            "Saturn",
            "Series",
            "Vita",
            "Wii",
            "PlayStation 2",
            "PlayStation 3",
            "PlayStation 4",
            "PlayStation 5",
            "PS Vita",
            "Xbox One",
            "Xbox Series",
            "Nintendo Switch",
            "Nintendo Switch 2",
            "Wii U",
            "Nintendo 64",
            "Super Nintendo",
            "Nintendo 3DS",
            "Nintendo DS",
            "Game Boy",
            "Game Boy Color",
            "Game Boy Advance",
            "super famicom",
            "genesis mega drive",
            "android ios phone",
            "snes super famicom",
            "Steam",
            "Epic Games",
            "Epic Games Store",
            "Amazon Games",
            "KytyPS5",
            "AstroPort",
            "Proton",
            "Wine-GE",
            "Steam Linux Runtime",
            "Steam Linux Runtime 2",
            "Steam Linux Runtime 3",
            "Steam Linux Runtime 4",
            "Lucide",
            "Nunito Sans",
            "MyGS Fonts",
            "Xalia",
            "Linux",
            "Windows",
            "AppImage",
            "Bluetooth",
            "Xbox",
            "Xbox 360",
            "PlayStation",
            "Nintendo",
            "Switch Pro",
            "DualSense",
            "DualSense Edge",
            "DualShock 4",
            "Options",
            "Menu",
            "Start/Menu",
            "Home",
            "Backspace",
            "Shift",
            "Ctrl",
            "Alt",
            "Caps Lock",
            "Insert",
            "Delete",
            "End",
            "Page Up",
            "Page Down",
        ];
        // Names of animations and requests, log lines, a layout's name on the host, an example, a
        // folder of the system,
        // the end of a host's sentence.
        const CODE: &[&str] = &[
            "section slide",
            "grid focus",
            "list focus",
            "cover flight",
            "game panel",
            "library backdrop",
            "queue reorder",
            "Custom",
            "GameName/saves",
            "Applications",
            "Moving",
            "desktop autostart entry",
            "no device id",
            "configuration transfer failed ({})",
            "source request refused ({code})",
            "the update could not be read ({code})",
            " on its host",
        ];
        let allowed = |text: &str| [KEYS, SENT, NAMES, CODE].concat().contains(&text);
        // A capital and a small letter, or two words of small letters. A path, a key or a
        // pattern of units is not read as words.
        let words = |text: &str| {
            let bare: String = without_placeholders(text);
            let capital = bare.starts_with(|c: char| c.is_ascii_uppercase())
                && bare.contains(|c: char| c.is_ascii_lowercase())
                && !text.starts_with('{');
            let small = |word: &str| word.len() > 1 && word.chars().all(|c| c.is_ascii_lowercase());
            let phrase = bare.split(' ').filter(|w| small(w)).count() > 1;
            let code = bare.contains(['/', '<', '>', '=', '_', ';', '[', '\\']);
            capital || (phrase && !code)
        };
        let mut missed = Vec::new();
        for (path, source) in sources(AREAS) {
            for (text, calls) in literals(&source) {
                let asked = calls.last().is_some_and(|call| ASKS.contains(&last(call)));
                let quiet = calls
                    .iter()
                    .any(|call| NOT_SHOWN.iter().any(|q| call.ends_with(q)));
                // "Enter / A": the names of keys.
                let keys = ["Enter / ", "Esc / ", "Shift F10 / "]
                    .iter()
                    .any(|k| text.starts_with(k));
                if words(&text) && !asked && !quiet && !keys && !allowed(&text) {
                    missed.push(format!("{path}: {text}"));
                }
            }
        }
        assert!(
            missed.is_empty(),
            "not asked for with tr:\n{}",
            missed.join("\n")
        );
    }

    /// Every text asked for with `tr` has an Arabic one with the same places, and no Arabic
    /// text is left of one that is gone.
    #[test]
    fn every_text_has_its_arabic() {
        const ASKS: &[&str] = &["tr", "tr_with", "later", "count", "count_with"];
        let mut used = BTreeSet::new();
        for (_, source) in sources(&[""]) {
            for (text, calls) in literals(&source) {
                if calls.last().is_some_and(|call| ASKS.contains(&last(call))) {
                    used.insert(text);
                }
            }
        }
        assert!(
            used.len() > 500,
            "the scan found few texts: the call form changed"
        );
        for text in &used {
            let words = arabic().get(text.as_str());
            let words = words.unwrap_or_else(|| panic!("no Arabic for: {text}"));
            assert_eq!(placeholders(words), placeholders(text), "{text}");
        }
        let en = catalogue(Language::En);
        let own = catalogue(Language::Ar)
            .keys()
            .filter(|k| !en.contains_key(*k));
        let forms = ["#one", "#two", "#few", "#hundreds"];
        let text = |key: &'static String| {
            let form = forms.iter().find_map(|form| key.strip_suffix(form));
            form.unwrap_or(key)
        };
        for text in own.map(text) {
            assert!(used.contains(text), "nothing asks for {text}");
        }
    }

    /// A game's setup has a word of its own, apart from a setting.
    #[test]
    fn a_setup_is_not_called_a_setting_in_arabic() {
        let en = catalogue(Language::En);
        for (key, words) in catalogue(Language::Ar) {
            let english = en.get(key).and_then(Value::as_str).unwrap_or(key);
            let english = english.to_lowercase();
            // The story of the app speaks of setting up streaming, not of a game.
            let setup = ["setup", "set up", "setting up"]
                .iter()
                .any(|w| english.contains(w));
            let wrong = if setup && key != "about.story1" {
                "إعداد"
            } else {
                "التجهيز"
            };
            let words = words.as_str().unwrap_or_default();
            assert!(!words.contains(wrong), "{key}: {words}");
        }
    }

    #[test]
    fn a_number_takes_the_arabic_form_it_needs() {
        open(Language::Ar);
        let said = |n| count(n, "1 game", "{n} games").replace('\u{200f}', "");
        assert_eq!([1, 2].map(said), ["لعبة واحدة", "لعبتان"]);
        assert_eq!([3, 10, 103].map(said), ["3 ألعاب", "10 ألعاب", "103 ألعاب"]);
        assert_eq!([11, 99].map(said), ["11 لعبة", "99 لعبة"]);
        assert_eq!([100, 200].map(said), ["100 لعبة", "200 لعبة"]);
        open(Language::En);
        assert_eq!([0, 1, 2].map(said), ["0 games", "1 game", "2 games"]);
    }

    /// Every literal key the native app asks for (`t(…, "key")`) is in the catalogue.
    #[test]
    fn every_literal_key_in_the_native_sources_is_in_the_catalogue() {
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut used = Vec::new();
        for path in support::rs_files(&src) {
            let text = std::fs::read_to_string(&path).expect("source");
            for part in text
                .split("t(language, \"")
                .skip(1)
                .chain(text.split("t_with(language, \"").skip(1))
            {
                if let Some((key, _)) = part.split_once('"') {
                    used.push(key.to_owned());
                }
            }
        }
        assert!(
            !used.is_empty(),
            "the scan found no keys: the call form changed"
        );
        let en = catalogue(Language::En);
        let missing: Vec<_> = used.iter().filter(|k| !en.contains_key(*k)).collect();
        assert!(missing.is_empty(), "keys missing from en.json: {missing:?}");
    }

    #[test]
    fn language_follows_the_setting_then_the_system_with_english_as_the_fallback() {
        assert_eq!(resolve_language("system", "ar-EG"), Language::Ar);
        assert_eq!(resolve_language("system", "ar_EG.UTF-8"), Language::Ar);
        assert_eq!(resolve_language("system", "fr-FR"), Language::En);
        assert_eq!(resolve_language("en", "ar"), Language::En);
        assert_eq!(resolve_language("ar", "en-US"), Language::Ar);
        assert_eq!(t(Language::En, "nav.settings"), "Settings");
        assert_eq!(t(Language::Ar, "nav.settings"), "الإعدادات");
        assert_eq!(
            t_with(Language::Ar, "common.removeNamed", &[("name", "GE-Proton")]),
            "إزالة GE-Proton"
        );
        assert_eq!(
            setting_text(Language::Ar, "perf.render_scale=50", "Performance"),
            "الأداء"
        );
        // A value without an Arabic name keeps the registry's text.
        assert_eq!(setting_text(Language::Ar, "display.fps=60", "60"), "60");
        assert_eq!(t(Language::En, "no.such.key"), "no.such.key");
        assert_eq!(direction(Language::Ar), Direction::Rtl);
        assert_eq!(direction(Language::En), Direction::Ltr);
    }

    #[test]
    fn unknown_placeholders_stay_as_written() {
        assert_eq!(
            t_with(Language::En, "about.creditLicense", &[]),
            "{name} license"
        );
    }
}
