//! What a recomp's release has other than the owner confirmed (bridge/API.md "A recomp's
//! changes"), in plain words with the exact values behind them, for the question before it installs.
use crate::i18n::{self, Language};
use serde_json::{Value, json};
use std::time::Instant;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Programs,
    Arguments,
    Environment,
    RequiredFile,
    SetupOption,
    Setting,
}

/// Every kind the app can show, by the host's name for it.
const NAMES: [(&str, Kind); 6] = [
    ("programs", Kind::Programs),
    ("arguments", Kind::Arguments),
    ("environment", Kind::Environment),
    ("required_file", Kind::RequiredFile),
    ("setup_option", Kind::SetupOption),
    ("setting", Kind::Setting),
];

#[derive(Clone, Debug, PartialEq)]
struct Item {
    kind: Kind,
    setup: bool,
    label: Option<String>,
    old: Option<String>,
    new: Option<String>,
    cut: bool,
    setting: Option<u64>,
    /// It is one of the choices the setup offers.
    option: bool,
}

/// The host's `changes`: the release's own file by its hash, and what differs in it.
#[derive(Clone, Debug, PartialEq)]
pub struct Changes {
    pub file: String,
    /// They are compared with the installed version, not with what the owner was shown.
    pub installed: bool,
    settings: u64,
    more: u64,
    items: Vec<Item>,
}

impl Changes {
    /// `None` for a list this app cannot show whole: the owner says yes only to what is shown.
    pub fn read(raw: &Value) -> Option<Self> {
        let file = raw["file"].as_str().filter(|hash| {
            hash.len() == 64 && hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        })?;
        let items = raw["items"].as_array().filter(|items| !items.is_empty())?;
        Some(Self {
            file: file.into(),
            installed: raw["against"] == "installed",
            settings: raw["settings"].as_u64()?,
            more: raw["more"].as_u64()?,
            items: items.iter().map(item).collect::<Option<_>>()?,
        })
    }
}

fn item(raw: &Value) -> Option<Item> {
    // Text or null; anything else cannot be shown.
    let text = |name: &str| match &raw[name] {
        Value::Null => Some(None),
        Value::String(text) => Some(Some(plain(text))),
        _ => None,
    };
    let (old, new) = (text("old")?, text("new")?);
    if old.is_none() && new.is_none() {
        return None;
    }
    let setup = match raw["step"].as_str() {
        Some("setup") => Some(true),
        Some("start") => Some(false),
        _ => None,
    };
    let (_, kind) = *NAMES.iter().find(|(name, _)| raw["kind"] == *name)?;
    // What runs says when it runs.
    let runs = matches!(kind, Kind::Programs | Kind::Arguments | Kind::Environment);
    if runs && setup.is_none() {
        return None;
    }
    Some(Item {
        kind,
        setup: setup == Some(true),
        label: text("label")?,
        old,
        new,
        cut: raw["cut"] == true,
        setting: raw["setting"].as_u64(),
        option: raw["option"].is_u64(),
    })
}

/// Stands before a text from outside, so that it reads left to right.
const FIRST: char = '\u{200e}';

/// Text from outside. It reads left to right whatever it holds (the mark in front decides
/// that), and a character that would hide, break the line or turn it is written out.
pub fn plain(text: &str) -> String {
    let mut out = String::from(FIRST);
    for c in text.chars() {
        if mygs_library::hidden(c) {
            out.extend(c.escape_unicode());
        } else {
            out.push(c);
        }
    }
    out
}

/// `plain` for a text between quotation marks: it cannot close them. What looks like one of
/// them, also two single ones side by side, is written out.
pub fn quoted(text: &str) -> String {
    let mut out = String::new();
    let mut single = false;
    for c in plain(text).chars() {
        let double = matches!(c, '"' | '«' | '»' | '\u{201c}'..='\u{201f}' | '\u{2033}' | '\u{2036}'
            | '\u{275d}' | '\u{275e}' | '\u{301d}'..='\u{301f}' | '\u{ff02}' | '\u{2ba}' | '\u{2dd}');
        let again = std::mem::replace(
            &mut single,
            matches!(c, '\'' | '`' | '´' | '\u{2018}'..='\u{201b}' | '\u{2032}' | '\u{2035}'
                | '\u{2b9}'..='\u{2bd}' | '\u{ff07}'),
        );
        if double || again && single {
            out.extend(c.escape_unicode());
        } else {
            out.push(c);
        }
    }
    out
}

/// The kinds of change by the key of their words, the most important first.
const KINDS: [&str; 18] = [
    "program.start",
    "program.setup",
    "arguments.start",
    "arguments.setup",
    "environment.start",
    "environment.setup",
    "choices",
    "order.choices",
    "runs",
    "another",
    "files.added",
    "files.removed",
    "files.changed",
    "details",
    "settings",
    "configs",
    "order.settings",
    "order.files",
];
/// How many of them, from the first, decide what runs. A setup choice is one of them: its
/// default, its licence or the device it is for can switch on the options it passes, and the
/// order of the choices is the order of those options.
const RUNS: usize = 9;
/// The setup's fields that only say when it is done, not what it runs.
const DETAILS: [&str; 3] = ["done", "timeout", "keeps_copy"];

impl Item {
    /// Which of `KINDS` says what this is. Without words of its own it is "another", or "runs"
    /// when it belongs to the start or the setup: the unknown must not look harmless.
    fn key(&self) -> &'static str {
        let at = |start, setup| if self.setup { setup } else { start };
        match self.kind {
            Kind::Programs => at("program.start", "program.setup"),
            Kind::Environment => at("environment.start", "environment.setup"),
            Kind::Arguments => at("arguments.start", "arguments.setup"),
            Kind::Setting if self.setting.is_some() => "settings",
            Kind::SetupOption if self.setup && self.option => "choices",
            Kind::SetupOption if self.setup && self.label.is_none() && self.reordered() => {
                "order.choices"
            }
            Kind::SetupOption if self.setup && self.is_detail() => "details",
            Kind::SetupOption => "runs",
            _ if self.label.is_none() && !self.reordered() => "another",
            Kind::Setting if self.label.is_none() => "order.settings",
            Kind::RequiredFile if self.label.is_none() => "order.files",
            Kind::Setting => "configs",
            Kind::RequiredFile => match (&self.old, &self.new) {
                (None, _) => "files.added",
                (_, None) => "files.removed",
                _ => "files.changed",
            },
        }
    }

    fn is_detail(&self) -> bool {
        let label = self.label.as_deref().unwrap_or_default();
        DETAILS.contains(&label.trim_start_matches(FIRST))
    }

    /// A setting that can start to pass options with this change: the host lists them after it.
    fn passes(&self) -> bool {
        let passes = |text: &String| text.contains("; arguments: (");
        self.kind == Kind::Setting && [&self.old, &self.new].into_iter().flatten().any(passes)
    }

    /// Both sides hold the same words: only their order can differ.
    fn reordered(&self) -> bool {
        let words = |text: &Option<String>| {
            let text = text.as_deref()?.trim_start_matches(FIRST);
            let mut words: Vec<_> = text.split_whitespace().map(str::to_owned).collect();
            words.sort_unstable();
            Some(words)
        };
        self.old.is_some() && words(&self.old) == words(&self.new)
    }
}

/// One line of a card: a caption, and the value it names when it has one.
pub type Line = (String, Option<String>);

/// One change, or everything about one setting. The project's words are always a value beside
/// a caption: they cannot pass for the app's.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Card {
    pub lines: Vec<Line>,
    /// Where each part ends that the focus stops at: a card can be higher than the window
    /// (`components::change_card::ends`).
    pub ends: Vec<usize>,
}

/// Everything of one kind: what changed in plain words, and the exact values behind it.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub words: String,
    /// It decides what runs, so it stands on top with the warning sign.
    pub warns: bool,
    pub cards: Vec<Card>,
    pub open: bool,
}

fn card(items: &[&Item], language: Language) -> Card {
    let t = |key: &str| i18n::t(language, key);
    let mut lines = Vec::new();
    if let Some(label) = &items[0].label {
        let mut caption = t("recomp.name");
        for piece in pieces(label) {
            lines.push((std::mem::take(&mut caption), Some(piece)));
        }
    }
    for item in items {
        // A setting's card says which of its values are options of the game.
        if item.setting.is_some() && item.kind != Kind::Setting {
            lines.push((words(item.key(), &[item], true, 1, language), None));
        }
        let captions = match (&item.old, &item.new) {
            (None, _) => ["", "recomp.added"],
            (_, None) => ["recomp.removed", ""],
            _ => ["recomp.old", "recomp.new"],
        };
        for (caption, value) in captions.into_iter().zip([&item.old, &item.new]) {
            if let Some(value) = value {
                let mut caption = t(caption);
                for piece in pieces(value) {
                    lines.push((std::mem::take(&mut caption), Some(piece)));
                }
            }
        }
        if item.cut {
            lines.push((t("recomp.shortened"), None));
        }
    }
    let ends = vec![lines.len()];
    Card { lines, ends }
}

/// A long value in pieces that each fit in the smallest window, cut after a space if there is
/// one. Together they are the whole value.
fn pieces(value: &str) -> Vec<String> {
    const LONGEST: usize = 250;
    let mut out = Vec::new();
    let mut rest = value;
    while let Some((end, _)) = rest.char_indices().nth(LONGEST) {
        let end = rest[..end].rfind(' ').map_or(end, |space| space + 1);
        let (piece, after) = rest.split_at(end);
        out.push(piece.to_owned());
        rest = after;
    }
    out.push(rest.to_owned());
    for piece in &mut out[1..] {
        piece.insert(0, FIRST);
    }
    out
}

/// The words of a kind that has `count` changes. `all`: these items are all there are.
fn words(key: &str, items: &[&Item], all: bool, count: u64, language: Language) -> String {
    let mut key = key.to_owned();
    let one = ["program.", "arguments.", "order.", "runs"];
    let counts = !one.iter().any(|kind| key.starts_with(kind));
    let told = ["runs", "another", "details", "files.removed"].contains(&key.as_str());
    if key.starts_with("program.") && items.iter().all(|i| i.old.is_none()) {
        key += ".added";
    } else if all && !told && items.iter().all(|i| i.new.is_none()) {
        key += ".removed";
    }
    if counts {
        counted(&key, count, language)
    } else {
        i18n::t(language, &format!("recomp.{key}"))
    }
}

/// "81 settings changed", with the word forms of Arabic.
fn counted(key: &str, count: u64, language: Language) -> String {
    i18n::t_count(language, &format!("recomp.{key}"), count)
}

fn rows(changes: &Changes, language: Language) -> Vec<Row> {
    let row = |key: &&str| {
        // The host counts the settings, also those it leaves out. What a setting passes stands
        // with what decides what runs too.
        let settings = *key == "settings";
        let ours = |i: &&Item| {
            i.key() == *key || settings && i.setting.is_some() || *key == "runs" && i.passes()
        };
        let mut items: Vec<&Item> = changes.items.iter().filter(ours).collect();
        // Stable: what belongs to one setting comes together, the rest in the host's order.
        if settings {
            items.sort_by_key(|i| i.setting);
        }
        let same = |a: &&Item, b: &&Item| settings && a.setting == b.setting;
        let cards: Vec<_> = items.chunk_by(same).map(|i| card(i, language)).collect();
        let listed = cards.len() as u64;
        let count = if settings {
            listed.max(changes.settings)
        } else {
            listed
        };
        (count > 0).then(|| Row {
            words: words(key, &items, listed == count, count, language),
            warns: KINDS[..RUNS].contains(key),
            cards,
            open: false,
        })
    };
    KINDS.iter().filter_map(row).collect()
}

/// What asks: a direct install with the request it sent, or a job by its key.
#[derive(Clone, Debug, PartialEq)]
pub enum Ask {
    Install(Value),
    Job(String),
}

/// The open question.
#[derive(Clone, Debug, PartialEq)]
pub struct Question {
    pub ask: Ask,
    /// What it asks. The screen writes the project's name and version in, cut to its room.
    pub title: String,
    pub installed: bool,
    /// The project's name, as it came.
    pub name: String,
    /// The hash of the file the rows are about: what a yes accepts.
    pub file: String,
    pub rows: Vec<Row>,
    /// "3 changes aren't listed", for those the host left out.
    pub more: Option<String>,
    /// When it came up.
    pub since: Option<Instant>,
}

impl Question {
    pub fn new(ask: Ask, name: &str, changes: &Changes, language: Language) -> Self {
        Self {
            ask,
            title: i18n::t(language, "recomp.title"),
            installed: changes.installed,
            name: name.into(),
            file: changes.file.clone(),
            rows: rows(changes, language),
            more: (changes.more > 0).then(|| counted("more", changes.more, language)),
            since: None,
        }
    }

    /// Nobody can have read it yet at `now`.
    pub fn unread(&self, now: Instant) -> bool {
        crate::focus::unread(self.since, now)
    }

    /// The same request again with the owner's yes, for exactly the file shown.
    pub fn accepted(&self) -> Option<Value> {
        let Ask::Install(payload) = &self.ask else {
            return None;
        };
        let mut payload = payload.clone();
        payload["accept_file"] = json!(self.file);
        Some(payload)
    }
}

#[cfg(test)]
#[path = "recomp_changes_tests.rs"]
pub(crate) mod tests;
