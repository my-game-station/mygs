//! Comparing a release's own `recomplauncher.json` with the inspected one, and writing what
//! differs as the list the owner is asked about.
use anyhow::Result;
use serde::Serialize;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};

const MAX_ITEMS: usize = 100;
/// The most programs, arguments, environment and setup options the owner is asked to read.
const MAX_RUN_ITEMS: usize = 200;
const MAX_RUN_TEXT: usize = 64 * 1024;
const MAX_TEXT: usize = 200;
/// How much of a cut text comes before the first difference.
const LEAD: usize = 40;

const PROGRAMS: &str = "programs";
const ARGUMENTS: &str = "arguments";
const ENVIRONMENT: &str = "environment";
const REQUIRED_FILE: &str = "required_file";
const SETUP_OPTION: &str = "setup_option";
const SETTING: &str = "setting";
/// In the order they are listed. All but required files and settings are always shown whole.
const KINDS: [&str; 6] = [
    PROGRAMS,
    ARGUMENTS,
    ENVIRONMENT,
    REQUIRED_FILE,
    SETUP_OPTION,
    SETTING,
];

/// The known fields of an entry, in the order a text names them.
const GAME: &[&str] = &["kind", "check", "update", "label"];
const INPUT: &[&str] = &[
    "id", "optional", "role", "formats", "check", "help", "label",
];
const OPTION: &[&str] = &[
    "id", "args", "default", "required", "license", "os", "gpu", "note", "label",
];
const CONFIGURED: &[&str] = &[
    "id", "in", "choices", "defaults", "advanced", "group", "help", "label",
];
const CONFIG: &[&str] = &[
    "id",
    "file",
    "format",
    "always",
    "ensure",
    "new",
    "game_path",
];

/// One difference. `old` and `new` are text to show, `None` when added or removed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RecompChange {
    pub kind: &'static str,
    pub step: Option<&'static str>,
    pub label: Option<String>,
    pub old: Option<String>,
    pub new: Option<String>,
    pub cut: bool,
    /// Which setting or setup option of this list the item is of. Labels can repeat.
    pub setting: Option<usize>,
    pub option: Option<usize>,
    /// It is shown whole or there is no list, since it may decide what runs.
    #[serde(skip)]
    whole: bool,
}

/// What a release changes, and the hash of the exact file a yes is for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RecompChanges {
    pub file: String,
    /// What it was compared with: the file that was `shown`, or the `installed` version's.
    pub against: &'static str,
    pub items: Vec<RecompChange>,
    pub more: usize,
    /// How many settings have a change, listed or not.
    pub settings: usize,
}

impl RecompChanges {
    /// `None` when what will run is too much to show whole: then there is nothing to accept.
    pub(crate) fn new(file: String, mut changes: Vec<RecompChange>) -> Option<Self> {
        changes.sort_by_key(|change| KINDS.iter().position(|kind| *kind == change.kind));
        let texts = changes.iter().filter(|change| change.whole);
        let runs = texts.clone().count();
        let text: usize = texts
            .flat_map(|change| [&change.label, &change.old, &change.new])
            .flatten()
            .map(String::len)
            .sum();
        if runs > MAX_RUN_ITEMS || text > MAX_RUN_TEXT {
            return None;
        }
        let settings: HashSet<_> = changes.iter().filter_map(|change| change.setting).collect();
        let settings = settings.len();
        let mut room = MAX_ITEMS.saturating_sub(runs);
        let all = changes.len();
        changes.retain_mut(|change| {
            if change.whole {
                return true;
            }
            cut(change);
            let fits = room > 0;
            room = room.saturating_sub(1);
            fits
        });
        let more = all - changes.len();
        Some(Self {
            file,
            against: "shown",
            items: changes,
            more,
            settings,
        })
    }
}

/// The hash a yes names: of the release's own file as it was shipped.
pub(crate) fn file_hash(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Shorten the texts around their first difference. Both start at the same place, so two texts
/// that differ still do.
fn cut(change: &mut RecompChange) {
    let long = |text: &Option<String>| {
        text.as_ref()
            .is_some_and(|text| text.chars().count() > MAX_TEXT)
    };
    let shorten = |text: &mut String, start: usize| {
        let rest: Vec<char> = text.chars().skip(start).collect();
        let mut out = String::from(if start > 0 { "…" } else { "" });
        let room = MAX_TEXT - usize::from(start > 0);
        if rest.len() > room {
            out.extend(&rest[..room - 1]);
            out.push('…');
        } else {
            out.extend(rest);
        }
        *text = out;
    };
    if long(&change.old) || long(&change.new) {
        let first = match (&change.old, &change.new) {
            (Some(old), Some(new)) => old
                .chars()
                .zip(new.chars())
                .take_while(|(old, new)| old == new)
                .count(),
            _ => 0,
        };
        for text in [&mut change.old, &mut change.new].into_iter().flatten() {
            shorten(text, first.saturating_sub(LEAD));
        }
        change.cut = true;
    }
    if long(&change.label) {
        change.label.iter_mut().for_each(|text| shorten(text, 0));
        change.cut = true;
    }
}

/// Whether a character shows as nothing, moves its neighbours or looks like a plain space.
pub fn hidden(c: char) -> bool {
    c != ' ' && (c.is_control() || c.is_whitespace())
        || matches!(c,
            '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{115f}' | '\u{1160}' | '\u{17b4}' | '\u{17b5}'
            | '\u{180b}'..='\u{180f}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}' | '\u{2800}' | '\u{3164}' | '\u{fe00}'..='\u{fe0f}'
            | '\u{feff}' | '\u{ffa0}' | '\u{fff0}'..='\u{fffb}' | '\u{1bca0}'..='\u{1bca3}'
            | '\u{1d173}'..='\u{1d17a}' | '\u{e0000}'..='\u{e0fff}')
}

fn write_out(text: &str, double_backslash: bool) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            c if hidden(c) => out.push_str(&format!("\\u{{{:x}}}", c as u32)),
            '\\' if double_backslash => out.push_str("\\\\"),
            c => out.push(c),
        }
    }
    out
}

/// A text with its hidden characters written out. Its own backslashes are doubled, so a typed
/// `\u{202e}` is not taken for the character.
fn visible(text: &str) -> String {
    write_out(text, true)
}

/// Compact JSON with its hidden characters written out. JSON never has `\u{`, so its backslashes
/// can stay.
fn compact(value: &Value) -> String {
    write_out(&value.to_string(), false)
}

/// A text as one entry of a list, quoted when it could be taken for none, several or `special`.
fn entry(text: &str, special: &[char]) -> String {
    let plain = !text.is_empty()
        && !text.contains(|c: char| c.is_whitespace() || c == '"' || c == '\'')
        && !text.contains(special);
    if plain {
        visible(text)
    } else {
        format!("\"{}\"", visible(text).replace('"', "\\\""))
    }
}

/// Programs or arguments, joined with spaces.
fn list(value: &Value) -> String {
    value
        .as_array()
        .and_then(|items| {
            let texts = items.iter().map(|item| Some(entry(item.as_str()?, &[])));
            texts.collect::<Option<Vec<_>>>()
        })
        .map_or_else(|| compact(value), |items| items.join(" "))
}

fn text(value: &Value) -> String {
    value.as_str().map_or_else(|| compact(value), visible)
}

/// A text in a field, quoted when it could be taken for another value than a text.
fn word(text: &str) -> String {
    let other = text == "none"
        || text.ends_with(':')
        || serde_json::from_str::<Value>(text).is_ok_and(|value| !value.is_number());
    if other {
        format!("\"{}\"", visible(text).replace('"', "\\\""))
    } else {
        entry(text, &['(', ')', ';'])
    }
}

/// A known field's value: `(extensions: (iso pkg); type: file)`. No two values have the same
/// text, also when only their type differs, so a change can never hide behind another one.
fn readable(value: &Value) -> String {
    match value {
        Value::String(text) => word(text),
        // No known field takes a number, while many texts are one.
        Value::Number(number) => format!("number({number})"),
        Value::Array(items) => {
            let items: Vec<_> = items.iter().map(readable).collect();
            format!("({})", items.join(" "))
        }
        Value::Object(map) if !map.is_empty() => {
            let fields = map
                .iter()
                .map(|(key, value)| format!("{}: {}", word(key), readable(value)));
            format!("({})", fields.collect::<Vec<_>>().join("; "))
        }
        value => value.to_string(),
    }
}

/// `readable`, or `none` without a value.
fn optional(value: Option<&Value>) -> String {
    value.map_or_else(|| "none".into(), readable)
}

/// The fields of `value`, or only those that differ from `other`.
fn fields(value: &Value, other: Option<&Value>, known: &[&str]) -> String {
    let Some(map) = value.as_object() else {
        return compact(value);
    };
    let others = match other {
        Some(Value::Object(others)) => Some(others),
        Some(_) => return compact(value),
        None => None,
    };
    let mut keys: Vec<&str> = known.to_vec();
    let more = map.keys().chain(others.into_iter().flat_map(Map::keys));
    let mut seen: HashSet<&str> = known.iter().copied().collect();
    keys.extend(more.map(String::as_str).filter(|key| seen.insert(key)));
    let texts: Vec<_> = keys
        .into_iter()
        .filter(|key| match others {
            Some(others) => map.get(*key) != others.get(*key),
            // The entry is named by its label.
            None => map.contains_key(*key) && (*key != "label" || !map[*key].is_string()),
        })
        .map(|key| {
            let value = match map.get(key) {
                Some(value) if !known.contains(&key) => compact(value),
                value => optional(value),
            };
            format!("{}: {value}", word(key))
        })
        .collect();
    if texts.is_empty() {
        compact(value)
    } else {
        texts.join("; ")
    }
}

/// What an entry can pass to a program: the `args` of a setup option, or where a setting goes and
/// what each of its choices passes. The reader passes a setting's `args` when `in` is `args`, and
/// writes its values to the config file `in` names otherwise.
fn passed(entry: &Value, known: &[&str]) -> Option<Value> {
    if known == OPTION {
        return entry.get("args").cloned();
    }
    if known != CONFIGURED {
        return None;
    }
    let choices = entry.get("choices")?.as_array()?;
    let args = choices.iter().any(|choice| choice.get("args").is_some());
    args.then(|| {
        let choices = choices.iter().map(|choice| match choice {
            Value::Object(choice) => {
                let kept = ["label", "args"].iter();
                kept.filter_map(|key| Some((key.to_string(), choice.get(*key)?.clone())))
                    .collect()
            }
            choice => choice.clone(),
        });
        let mut passed = json!({"choices": choices.collect::<Vec<_>>()});
        if let Some(place) = entry.get("in") {
            passed["in"] = place.clone();
        }
        passed
    })
}

/// The text of a setting's `passed`: `in: args; Off: none; On: (--fast)`. `in` is there when it is
/// new or differs.
fn choices(passed: &Value, other: Option<&Value>) -> String {
    let place = passed.get("in");
    let shown = other.is_none_or(|other| other.get("in") != place);
    let place = shown.then(|| format!("in: {}", optional(place)));
    let choices = passed["choices"].as_array().into_iter().flatten();
    let choices = choices.map(|choice| match choice {
        Value::Object(choice) => format!(
            "{}: {}",
            optional(choice.get("label")),
            optional(choice.get("args"))
        ),
        choice => readable(choice),
    });
    place
        .into_iter()
        .chain(choices)
        .collect::<Vec<_>>()
        .join("; ")
}

/// `entry` without what its `arguments` item shows.
fn rest(entry: &Value, known: &[&str], place: bool) -> Value {
    let mut entry = entry.clone();
    let Some(fields) = entry.as_object_mut() else {
        return entry;
    };
    if known == OPTION {
        fields.remove("args");
    } else if known == CONFIGURED {
        if place {
            fields.remove("in");
        }
        let choices = fields.get_mut("choices").and_then(Value::as_array_mut);
        for choice in choices.into_iter().flatten() {
            choice.as_object_mut().map(|choice| choice.remove("args"));
        }
    }
    entry
}

/// Where the differences of one step or section go.
struct Listing<'a> {
    out: &'a mut Vec<RecompChange>,
    kind: &'static str,
    step: Option<&'static str>,
    setting: Option<usize>,
    option: Option<usize>,
    whole: bool,
}

impl<'a> Listing<'a> {
    fn new(out: &'a mut Vec<RecompChange>, kind: &'static str, step: Option<&'static str>) -> Self {
        Self {
            out,
            kind,
            step,
            setting: None,
            option: None,
            whole: false,
        }
    }

    /// `old` and `new` must differ. When their texts do not, both are shown as JSON.
    fn add(
        &mut self,
        label: Option<&str>,
        old: Option<&Value>,
        new: Option<&Value>,
        write: impl Fn(&Value, Option<&Value>) -> String,
    ) {
        let mut texts = (
            old.map(|value| write(value, new)),
            new.map(|value| write(value, old)),
        );
        if texts.0 == texts.1 {
            texts = (old.map(compact), new.map(compact));
        }
        self.out.push(RecompChange {
            kind: self.kind,
            step: self.step,
            label: label.map(visible),
            old: texts.0,
            new: texts.1,
            cut: false,
            setting: self.setting,
            option: self.option,
            // What decides which programs run and what they get. An option that is on passes its
            // arguments, so its other fields count too.
            whole: self.whole || ![REQUIRED_FILE, SETTING].contains(&self.kind),
        });
    }

    /// One item for each variable.
    fn environment(&mut self, old: Option<&Value>, new: Option<&Value>) {
        let before = self.out.len();
        let (olds, news) = (object(old), object(new));
        for key in keys(&olds, &news) {
            let (old, new) = (olds.get(key), news.get(key));
            if old != new {
                self.add(Some(key), old, new, |value, _| text(value));
            }
        }
        self.whole(before, old, new, Value::is_object);
    }

    /// The items for each entry of a list whose entries have an `id`, and one for a new order.
    fn entries(&mut self, old: Option<&Value>, new: Option<&Value>, known: &[&str]) {
        let before = self.out.len();
        let (olds, news) = (by_id(old), by_id(new));
        let (in_old, in_new) = (index(&olds), index(&news));
        let both = |key: &Key| in_old.contains_key(key) && in_new.contains_key(key);
        // The order of the settings that pass arguments is the order of the arguments.
        let passes = |key: &Key| {
            let sides = [in_old.get(key), in_new.get(key)];
            known == CONFIGURED && sides.into_iter().flatten().any(|entry| is_passed(entry))
        };
        let args = |key: &Key| both(key) && passes(key);
        let moved = ids(&olds, args) != ids(&news, args);
        if moved {
            let (olds, news) = names(&kept(&olds, args), &kept(&news, args));
            let (kind, step) = (self.kind, self.step);
            (self.kind, self.step) = (ARGUMENTS, Some("start"));
            self.add(None, Some(&olds), Some(&news), |value, _| {
                format!("order of settings: {}", list(value))
            });
            (self.kind, self.step) = (kind, step);
        }
        // First, so it is not left out before the entries themselves.
        let others = |key: &Key| both(key) && !(moved && passes(key));
        let orders = (ids(&olds, others), ids(&news, others));
        if orders.0 != orders.1 {
            self.add(None, Some(&orders.0), Some(&orders.1), |value, _| {
                list(value)
            });
        }
        let added = news.iter().filter(|(key, _)| !in_old.contains_key(key));
        let pairs = olds
            .iter()
            .map(|(key, old)| (Some(*old), in_new.get(key).copied()))
            .chain(added.map(|(_, new)| (None, Some(*new))))
            .filter(|(old, new)| old != new);
        for (number, (old, new)) in (1..).zip(pairs) {
            if known == CONFIGURED {
                self.setting = Some(number);
            } else if known == OPTION {
                self.option = Some(number);
            }
            self.entry(old, new, known);
        }
        (self.setting, self.option) = (None, None);
        self.whole(before, old, new, Value::is_array);
    }

    /// What one entry passes to a program as `arguments`, which are never cut, and what else of it
    /// differs.
    fn entry(&mut self, old: Option<&Value>, new: Option<&Value>, known: &[&str]) {
        let label = old.or(new).and_then(name);
        let (olds, news) = (
            old.and_then(|entry| passed(entry, known)),
            new.and_then(|entry| passed(entry, known)),
        );
        if olds != news {
            let (kind, step) = (self.kind, self.step);
            (self.kind, self.step) = (ARGUMENTS, step.or(Some("start")));
            self.add(label, olds.as_ref(), news.as_ref(), |value, other| {
                if known == OPTION {
                    list(value)
                } else {
                    choices(value, other)
                }
            });
            (self.kind, self.step) = (kind, step);
        }
        // The reader drops a setting with a field of the wrong type, so any change can switch on
        // what it passes.
        self.whole = known == CONFIGURED && old.into_iter().chain(new).any(is_passed);
        let same = olds
            .as_ref()
            .filter(|olds| self.whole && Some(*olds) == news.as_ref());
        // `in` was shown there for each side that has one.
        let place =
            olds != news && old.is_some() == olds.is_some() && new.is_some() == news.is_some();
        let (old, new) = (
            old.map(|entry| rest(entry, known, place)),
            new.map(|entry| rest(entry, known, place)),
        );
        if old != new {
            self.add(label, old.as_ref(), new.as_ref(), |value, other| {
                let fields = fields(value, other, known);
                match same {
                    Some(same) => format!("{fields}; arguments: ({})", choices(same, Some(same))),
                    None => fields,
                }
            });
        }
    }

    /// What the items since `before` cannot show: a side that is something else than `expected`,
    /// or when there are none, as for an empty list in place of none, the two sides themselves.
    fn whole(
        &mut self,
        before: usize,
        old: Option<&Value>,
        new: Option<&Value>,
        expected: fn(&Value) -> bool,
    ) {
        let (mut old, mut new) = (old, new);
        if self.out.len() > before {
            let odd = |value: &&Value| !value.is_null() && !expected(value);
            (old, new) = (old.filter(odd), new.filter(odd));
        }
        if old != new {
            self.add(None, old, new, |value, _| compact(value));
        }
    }
}

/// An entry with its id, and how many before it have the same.
type Entry<'a> = (Key<'a>, &'a Value);
type Key<'a> = (&'a str, usize);

fn index<'a>(entries: &[Entry<'a>]) -> HashMap<Key<'a>, &'a Value> {
    entries.iter().copied().collect()
}

fn kept<'a>(entries: &[Entry<'a>], keep: impl Fn(&Key) -> bool) -> Vec<Entry<'a>> {
    let entries = entries.iter().filter(|(key, _)| keep(key));
    entries.copied().collect()
}

fn ids(entries: &[Entry], keep: impl Fn(&Key) -> bool) -> Value {
    let entries = kept(entries, keep);
    entries.iter().map(|((id, _), _)| *id).collect()
}

/// What the same entries are called in two orders, with their ids unless each has one name that
/// no other one has.
fn names(olds: &[Entry], news: &[Entry]) -> (Value, Value) {
    fn called<'a>(entries: &[Entry<'a>]) -> HashMap<&'a str, Key<'a>> {
        let named = entries.iter();
        named
            .map(|(key, entry)| (name(entry).unwrap_or_default(), *key))
            .collect()
    }
    let clear = called(olds) == called(news) && called(olds).len() == olds.len();
    let write = |entries: &[Entry]| {
        let texts = entries.iter().map(|((id, _), entry)| {
            let name = name(entry).unwrap_or_default();
            if clear {
                name.to_owned()
            } else {
                format!("{name} ({id})")
            }
        });
        texts.collect()
    };
    (write(olds), write(news))
}

/// Whether a setting's `args` go to the game.
fn is_passed(setting: &Value) -> bool {
    setting.get("in").and_then(Value::as_str) == Some("args")
}

/// The entries of a list, none for a value that is no list.
fn by_id(value: Option<&Value>) -> Vec<Entry<'_>> {
    let mut seen = HashMap::new();
    let entries = value.and_then(Value::as_array).into_iter().flatten();
    let entries = entries.map(|entry| {
        let id = entry.get("id").and_then(Value::as_str).unwrap_or_default();
        let count = seen.entry(id).or_insert(0);
        *count += 1;
        ((id, *count), entry)
    });
    entries.collect()
}

/// What an entry is called: its label, a config's file, else its id.
fn name(entry: &Value) -> Option<&str> {
    let file = entry.get("file");
    let file = file.and_then(|file| file.get(0)?.get("path").or(file.get(0)).or(Some(file)));
    [entry.get("label"), file, entry.get("id")]
        .into_iter()
        .find_map(|text| text?.as_str().filter(|text| !text.is_empty()))
}

/// The fields of an object, none for a value that is no object.
fn object(value: Option<&Value>) -> Map<String, Value> {
    value
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default()
}

/// The keys of both, those of `old` first.
fn keys<'a>(
    old: &'a Map<String, Value>,
    new: &'a Map<String, Value>,
) -> impl Iterator<Item = &'a String> {
    old.keys()
        .chain(new.keys().filter(|key| !old.contains_key(*key)))
}

/// List what differs in `start` or `prepare`.
fn step_changes(
    step: &'static str,
    old: Option<&Value>,
    new: Option<&Value>,
    out: &mut Vec<RecompChange>,
) {
    let before = out.len();
    let mut listing = Listing::new(out, PROGRAMS, Some(step));
    let (olds, news) = (object(old), object(new));
    for key in keys(&olds, &news) {
        let (old, new) = (olds.get(key), news.get(key));
        if old == new {
            continue;
        }
        listing.kind = match key.as_str() {
            "program" => PROGRAMS,
            "args" => ARGUMENTS,
            "env" => ENVIRONMENT,
            _ => SETUP_OPTION,
        };
        match (key.as_str(), step) {
            ("program" | "args", _) => listing.add(None, old, new, |value, _| list(value)),
            ("env", _) => listing.environment(old, new),
            ("options", "setup") => listing.entries(old, new, OPTION),
            ("done", "setup") => listing.add(Some(key), old, new, |value, _| list(value)),
            _ => listing.add(Some(key), old, new, |value, _| compact(value)),
        }
    }
    // An empty step in place of none, or what was no step: it is shown as what may hold programs.
    listing.kind = PROGRAMS;
    listing.whole(before, old, new, Value::is_object);
}

pub(crate) struct Comparison {
    /// The steps that name the image the release is.
    pub renamed: Vec<&'static str>,
    /// Differences that need no answer, for the log.
    pub accepted: Vec<String>,
    pub changes: Vec<RecompChange>,
}

/// Compare what decides a run in a release's own launcher file with the inspected one: programs,
/// arguments, environment, setup options, inputs, settings and config files. The title, saves and
/// the rest may differ, and so may `prepare.label`, the text shown during setup. A program that differs is a
/// change unless it is one of `image_names`, the names of the image the release is, if it is one.
pub(crate) fn compare_launcher_files(
    own: &[u8],
    inspected: &[u8],
    image_names: &[String],
) -> Result<Comparison> {
    // As JSON, so a text from the file cannot break the log line.
    let short = |value: &Value| -> String { value.to_string().chars().take(200).collect() };
    let mut own: Value = serde_json::from_slice(own)?;
    let mut inspected: Value = serde_json::from_slice(inspected)?;
    let take = |file: &mut Value, step: &str, key: &str| {
        file.get_mut(step)
            .and_then(Value::as_object_mut)
            .and_then(|step| step.remove(key))
    };
    let names_image = |name: &Value| image_names.iter().any(|image| name == image.as_str());
    let mut found = Comparison {
        renamed: Vec::new(),
        accepted: Vec::new(),
        changes: Vec::new(),
    };

    let label = |file: &Value| {
        let label = file.get("prepare").and_then(|step| step.get("label"));
        label.cloned().unwrap_or_default()
    };
    let (new, old) = (label(&own), label(&inspected));
    // The reader drops the whole setup step over a label that is not text, so that is a change.
    let harmless = |label: &Value| label.is_null() || label.is_string();
    if harmless(&new) && harmless(&old) {
        take(&mut own, "prepare", "label");
        take(&mut inspected, "prepare", "label");
        if new != old {
            found.accepted.push(format!(
                "the setup label {} for {}",
                short(&new),
                short(&old)
            ));
        }
    }

    for (section, step) in [("prepare", "setup"), ("start", "start")] {
        let program = |file: &Value| file.get(section)?.get("program").cloned();
        if let (Some(new), old) = (program(&own), program(&inspected))
            && Some(&new) != old.as_ref()
            && let Some(names) = new.as_array()
            && names.iter().any(names_image)
        {
            found.renamed.push(section);
            if let Some(old) = old
                && let Some(known) = old.as_array()
                && names
                    .iter()
                    .all(|name| names_image(name) || known.contains(name))
            {
                found.accepted.push(format!(
                    "{} for {} in {section}; its AppRun runs",
                    short(&new),
                    short(&old)
                ));
                take(&mut own, section, "program");
                take(&mut inspected, section, "program");
            }
        }
        step_changes(
            step,
            inspected.get(section),
            own.get(section),
            &mut found.changes,
        );
    }

    for section in ["inputs", "game", "settings", "config"] {
        let (old, new) = (inspected.get(section), own.get(section));
        if old == new {
            continue;
        }
        let mut listing = Listing::new(&mut found.changes, REQUIRED_FILE, None);
        match section {
            "inputs" => listing.entries(old, new, INPUT),
            "game" => {
                let label = [old, new].into_iter().flatten().find_map(name);
                listing.add(label.or(Some("game")), old, new, |value, other| {
                    fields(value, other, GAME)
                });
            }
            section => {
                listing.kind = SETTING;
                let known = if section == "config" {
                    CONFIG
                } else {
                    CONFIGURED
                };
                listing.entries(old, new, known);
            }
        }
    }
    Ok(found)
}

#[cfg(test)]
mod tests;
