//! Settings as data: the categories (which show, LT and RT), the open category, its Advanced sub-page and Back, and search. A category's rows are the page
//! the host serves for it (`settings.page.get`, form `desktop`); every write goes to the host
//! (`settings.page.set`), which checks it against that page. A host setting the host writes
//! itself; a device setting it hands back, and this keeps it where it always lived through the
//! key's binding (`settings.save`, `app.autostart`).
use super::described::{Described, inert, visible_on};
use crate::i18n::{self, searched, tr, tr_with};
use mygs_library::settings_registry::{self as registry, Definition, Kind, Scope};
use mygs_page::{Description, Item, Kind as Served, Presentation, Restart};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// The Settings categories in the web app's order, with their message keys.
pub const CATEGORIES: [(&str, &str); 10] = [
    ("Appearance", "category.appearance"),
    ("Picture", "category.picture"),
    ("Compatibility", "category.compatibility"),
    ("Downloads", "category.downloads"),
    ("Streaming", "category.streaming"),
    ("Input", "category.input"),
    ("Hosting", "category.hosting"),
    ("Extensions", "category.extensions"),
    ("Game information", "category.gameInformation"),
    ("About", "category.about"),
];

/// The served page a category draws (`settings_page::pages(Form::Desktop)`).
const PAGES: [(&str, &str); 7] = [
    ("Appearance", "appearance"),
    ("Picture", "display"),
    ("Compatibility", "compatibility"),
    ("Downloads", "downloads"),
    ("Streaming", "streaming"),
    ("Input", "input"),
    ("Hosting", "hosting"),
];

pub fn page_id(category: &str) -> Option<&'static str> {
    PAGES.iter().find(|(c, _)| *c == category).map(|(_, p)| *p)
}

/// `categoryShown`: game information lives on this device's own host.
pub fn category_shown(category: &str, local_available: bool) -> bool {
    category != "Game information" || local_available
}

pub fn shown_categories(local_available: bool) -> Vec<&'static str> {
    CATEGORIES
        .iter()
        .map(|(name, _)| *name)
        .filter(|name| category_shown(name, local_available))
        .collect()
}

/// Where one registry key's value lives for this app (`settingBindings`).
#[derive(Clone, Debug, PartialEq)]
pub enum Binding {
    /// A field of this device's desktop settings (`settings.save`).
    Desktop(String),
    /// A field of the receiver profile inside them.
    Receiver(String),
    /// The receiver's width and height as `WxH`, or `current`.
    Resolution,
    /// The receiver's `bitrateKbps`, shown in Mbps.
    Bitrate,
    /// The desktop's autostart entry (`app.autostart`).
    Autostart,
    /// A value the host's registry owns (`settings.set`, scope host).
    Host,
    /// A value a page draws itself in the web app (a path, a list): shown, not written here.
    Info,
}

/// Bound definitions the web app's pages draw themselves (`CUSTOM`).
const CUSTOM: [&str; 3] = [
    "storage.default_location",
    "compatibility.umu_executable",
    "compatibility.custom_runtimes",
];
/// Shown definitions the web app has no row for (`UNBOUND`, the desktop half).
const UNBOUND: [&str; 1] = ["compatibility.components"];
/// Store-owned rows: bound only while a store offers them (the stores group).
const STORE_GROUP: &str = "store";

/// `settingsScope`: Settings writes defaults only, this device's first, else the host's.
pub fn settings_scope(def: &Definition) -> Option<Scope> {
    [Scope::Device, Scope::Host]
        .into_iter()
        .find(|s| def.stored_at(*s))
}

/// `inSettings`: not hidden, not retired, and it has a default to set.
pub fn in_settings(def: &Definition) -> bool {
    !def.hidden && def.retire.is_none() && settings_scope(def).is_some()
}

/// The binding a definition's store location names, or none when this app has no row for it.
pub fn binding(def: &Definition) -> Option<Binding> {
    if UNBOUND.contains(&def.key.as_str()) || def.group == STORE_GROUP {
        return None;
    }
    if CUSTOM.contains(&def.key.as_str()) {
        return Some(Binding::Info);
    }
    match settings_scope(def)? {
        Scope::Host => Some(Binding::Host),
        _ => {
            let store = def.stores.iter().find(|s| s.scope == Scope::Device)?;
            let location = store.location.as_str();
            if let Some(field) =
                location.strip_prefix("mygs-desktop/desktop.json settings.receiver ")
            {
                return Some(match field {
                    "width, height" => Binding::Resolution,
                    "bitrateKbps / 1000" => Binding::Bitrate,
                    field => Binding::Receiver(field.to_owned()),
                });
            }
            if let Some(field) = location.strip_prefix("mygs-desktop/desktop.json settings ") {
                return Some(Binding::Desktop(field.to_owned()));
            }
            // Android's own values and anything else this desktop does not keep.
            location
                .starts_with("desktop autostart entry")
                .then_some(Binding::Autostart)
        }
    }
}

/// This device's own values by registry key (`deviceValues`), read through each binding.
pub fn device_values(desktop: &Value, autostart: Option<bool>) -> Map<String, Value> {
    let receiver = &desktop["receiver"];
    registry::definitions()
        .iter()
        .filter(|def| in_settings(def))
        .filter_map(|def| {
            let value = match binding(def)? {
                Binding::Desktop(field) => desktop[field.as_str()].clone(),
                Binding::Receiver(field) => receiver[field.as_str()].clone(),
                Binding::Resolution => {
                    match (receiver["width"].as_u64(), receiver["height"].as_u64()) {
                        (Some(w), Some(h)) => json!(format!("{w}x{h}")),
                        _ => json!("current"),
                    }
                }
                Binding::Bitrate => receiver["bitrateKbps"]
                    .as_i64()
                    .map_or(Value::Null, |kbps| json!(kbps / 1000)),
                Binding::Autostart => autostart.map_or(Value::Null, Value::Bool),
                Binding::Host | Binding::Info => return None,
            };
            (!value.is_null()).then(|| (def.key.clone(), value))
        })
        .collect()
}

/// Why a row takes no change here, worded by the view.
#[derive(Clone, Debug, PartialEq)]
pub enum Blocked {
    /// Locked for this viewer: "Do this on <host>".
    Locked(String),
    /// A kind this build does not draw: "Open on <host>".
    Unknown(String),
}

/// One Settings row: a served item, or one of the rows the app draws itself (the `peer:`
/// device stream rows, Automatic bitrate, the hosting status rows, the sound preview).
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub key: String,
    pub label: String,
    pub kind: Kind,
    /// A choice's value is its option's text, as the page offers it.
    pub value: Value,
    pub choices: Vec<(Value, String)>,
    pub unit: Option<String>,
    pub help: Option<String>,
    pub group: String,
    pub advanced: bool,
    /// Shown, never written here (read only on the page, a locked row, an unknown kind).
    pub read_only: bool,
    /// Its value is being saved elsewhere (a device stream row).
    pub disabled: bool,
    pub terms: String,
    pub default: Value,
    /// A slider's marked stops; `range` is its or a number's minimum, maximum and step.
    pub stops: Vec<i64>,
    pub range: Option<(i64, i64, i64)>,
    pub segmented: bool,
    pub restart: Option<Restart>,
    pub blocked: Option<Blocked>,
}

impl Row {
    /// A row the app draws itself.
    pub fn chrome(key: &str, label: &str, kind: Kind, value: Value, group: &str) -> Self {
        Self {
            key: key.into(),
            label: label.into(),
            kind,
            value,
            choices: vec![],
            unit: None,
            help: None,
            group: group.into(),
            advanced: false,
            read_only: false,
            disabled: false,
            terms: String::new(),
            default: Value::Null,
            stops: vec![],
            range: None,
            segmented: false,
            restart: None,
            blocked: None,
        }
    }

    /// The row of a served item in group `group`; `host` names the host that served it.
    fn served(item: &Item, group: &str, host: &str) -> Self {
        let mut row = Self::chrome(&item.id, &item.label, Kind::Text, item.value.clone(), group);
        row.help = item.help.clone();
        row.advanced = item.advanced;
        row.default = item.default.clone();
        row.restart = item.restart;
        row.read_only = inert(item);
        // shortcut: search words still come from the registry by key; upgrade when the page
        // vocabulary serves search terms.
        row.terms = registry::find(&item.id).map_or_else(String::new, |d| d.search.join(" "));
        match &item.kind {
            Served::Switch => row.kind = Kind::Switch,
            Served::Choice {
                options,
                presentation,
            } => {
                row.kind = Kind::Choice;
                row.choices = options
                    .iter()
                    .map(|o| (Value::String(o.value.clone()), o.label.clone()))
                    .collect();
                row.segmented = *presentation == Some(Presentation::Segmented);
                // A null the list does not name is unset.
                for value in [&mut row.value, &mut row.default] {
                    if *value == "null" && !options.iter().any(|o| o.value == "null") {
                        *value = Value::Null;
                    }
                }
            }
            Served::Slider {
                min,
                max,
                step,
                unit,
                stops,
            } => {
                row.kind = Kind::Stepper;
                row.unit = unit.clone();
                row.stops = stops.iter().map(|s| s.value).collect();
                row.range = Some((*min, *max, step.unwrap_or(1)));
            }
            Served::Number {
                min,
                max,
                step,
                unit,
                stops,
            } => {
                // A number with no step is typed only, as a port is.
                row.kind = if step.is_some() {
                    Kind::Number
                } else {
                    Kind::Port
                };
                row.unit = unit.clone();
                row.stops = stops.iter().map(|s| s.value).collect();
                row.range = min.zip(*max).map(|(lo, hi)| (lo, hi, step.unwrap_or(1)));
            }
            Served::Text { .. } => {}
            Served::Info { text, .. } => row.value = json!(text),
            _ => {
                row.blocked = Some(Blocked::Unknown(host.to_owned()));
                row.value = Value::Null;
            }
        }
        if let Some(on) = &item.locked {
            row.blocked = Some(Blocked::Locked(on.clone()));
            row.value = Value::Null;
            row.choices.clear();
        }
        row
    }

    /// The value as one line: a choice's label, a number with its unit, On or Off.
    pub fn display(&self) -> String {
        if let Some((_, label)) = self.choices.iter().find(|(v, _)| *v == self.value) {
            return label.clone();
        }
        match &self.value {
            Value::Bool(on) => if *on { tr("On") } else { tr("Off") }.to_owned(),
            Value::Null => String::new(),
            Value::String(text) => text.clone(),
            Value::Array(items) => items.len().to_string(),
            Value::Number(n) if self.key == "streaming.bitrate" && n.as_i64() == Some(0) => {
                tr("Automatic").into()
            }
            Value::Number(n) if self.unit.as_deref() == Some("%") => format!("{n}%"),
            Value::Number(n) => match &self.unit {
                Some(unit) => format!("{n} {unit}"),
                None => n.to_string(),
            },
            other => other.to_string(),
        }
    }

    /// A press or Left and Right change it here.
    pub fn editable(&self) -> bool {
        !self.read_only && !self.disabled
    }

    /// The value Left (`-1`) or Right (`1`) steps to, if it moves: the next offered choice, the
    /// next served stop, or the served step within the bounds. A switch and text have none.
    pub fn stepped(&self, delta: i64) -> Option<Value> {
        if !self.editable() {
            return None;
        }
        match self.kind {
            Kind::Choice => {
                let at = self.choices.iter().position(|(v, _)| *v == self.value)?;
                let next = at as i64 + delta;
                let next = usize::try_from(next).ok()?;
                self.choices.get(next).map(|(v, _)| v.clone())
            }
            Kind::Stepper | Kind::Number => {
                let now = self.value.as_i64()?;
                let next = if self.stops.is_empty() {
                    let (min, max, step) = self.range?;
                    (now + delta * step).clamp(min, max)
                } else if delta > 0 {
                    *self.stops.iter().find(|s| **s > now)?
                } else {
                    *self.stops.iter().rev().find(|s| **s < now)?
                };
                (next != now).then(|| json!(next))
            }
            _ => None,
        }
    }

    /// What A does: a switch flips, a choice moves to its next value and wraps around.
    pub fn pressed(&self) -> Option<Value> {
        if !self.editable() {
            return None;
        }
        match self.kind {
            Kind::Switch => Some(json!(!self.value.as_bool().unwrap_or(false))),
            Kind::Choice if self.choices.len() > 1 => {
                let at = self.choices.iter().position(|(v, _)| *v == self.value);
                let next = at.map_or(0, |at| (at + 1) % self.choices.len());
                Some(self.choices[next].0.clone())
            }
            _ => None,
        }
    }

    /// Typed text is entered here (a name, an address, a port).
    pub fn typed(&self) -> bool {
        self.editable() && matches!(self.kind, Kind::Text | Kind::Port)
    }

    /// Drawn as segments rather than one line with its value.
    pub fn segmented(&self) -> bool {
        self.segmented
    }
}

/// A category's group of rows (`Section`).
#[derive(Clone, Debug, PartialEq)]
pub struct Section {
    pub id: String,
    pub rows: Vec<Row>,
}

/// One search hit (`SettingSearchResult`): a category page, or a row on it.
#[derive(Clone, Debug, PartialEq)]
pub struct Hit {
    pub category: &'static str,
    pub group: String,
    pub key: String,
    pub label: String,
    pub advanced: bool,
}

/// What a reply belongs to.
#[derive(Clone, Debug, PartialEq)]
pub enum Then {
    Stream(u64, streams::Read),
    Changes,
    /// A served page (`settings.page.get`), and its write count when it was asked for.
    Served(&'static str, u64),
    /// One row's write to the host (`settings.page.set`).
    Set(&'static str, String),
    /// The autostart entry's state.
    Autostart,
    Hosting,
    Status,
    /// One row's device value kept here (`settings.save`, `app.autostart`).
    Saved(String),
    /// A page's own list or change (`settings_pages`).
    Page(super::settings_pages::Then),
}

/// One bridge call the page makes.
#[derive(Clone, Debug, PartialEq)]
pub struct Request {
    pub op: &'static str,
    pub payload: Value,
    pub then: Then,
}

/// Why a row could not change, as the row shows it (the cause goes to the log).
pub fn save_failed() -> &'static str {
    tr("Could not save")
}
/// Times one change is sent again because its page changed, as on Android.
const RESENDS: u8 = 3;
pub fn does_not_fit() -> &'static str {
    tr("Not a valid value")
}

mod changes;
mod drag;
mod extra;
mod saves;
mod streams;
pub use saves::{DELAY, Saves};
pub use streams::options as stream_options;

/// The Settings screen's state.
#[derive(Clone, Debug, Default)]
pub struct SettingsPage {
    pub drag: drag::Drag,
    pub pending_order: Vec<Request>,
    pub streams: streams::Streams,
    pub rail_scroll: f32,
    pub home_scroll: f32,
    pub pane_scroll: f32,
    pub versions_return: Option<f32>,
    /// The offset before the last focus move and the start of the glide.
    pub glide: Option<(std::time::Instant, f32, bool)>,
    pub hosting: Value,
    pub extension_error: Option<String>,
    pub connect_error: Option<String>,
    pub store_busy: bool,
    pub dialog_busy: bool,
    pub checking_host: bool,
    pub dialog_epoch: u64,
    pub dialog_error: Option<std::borrow::Cow<'static, str>>,
    /// The control the dialog, or its present step, opened on. The focus is there again when its
    /// action failed.
    pub dialog_first: String,
    pub confirm_extension_data: bool,
    pub allow_code: bool,
    pub channel: String,
    pub tag: Option<String>,
    pub release_list: Value,
    pub choose_channel: bool,
    pub inspected: Option<Value>,
    /// When Install came by itself (a version's answer, or the question about an update), or the
    /// answer that deletes an extension's data or accepts a source.
    pub offered: Option<std::time::Instant>,
    /// Since when the open extension's page has its Update row.
    pub update_since: Option<std::time::Instant>,
    /// The project's name and the request of the install that runs, to ask it again.
    pub installing: Option<(String, Value)>,
    /// A recomp's changes the open dialog asks about.
    pub recomp: Option<super::recomp_changes::Question>,
    pub hosting_status: Value,
    /// About keeps keyboard focus visible through pointer motion until a click.
    pub about_focus_visible: bool,
    pub expanded: Option<String>,
    /// A category waiting for its controls may transfer focus off the rail
    /// once, only while the owner has not navigated elsewhere.
    pub waiting_for_focus: Option<&'static str>,
    pub saves: Saves,
    pub delayed: saves::Delayed,
    pub changes: changes::Changes,
    /// The open category; `None` is the home list.
    pub category: Option<&'static str>,
    /// The group whose Advanced sub-page is open.
    pub subpage: Option<String>,
    pub query: String,
    /// The open category's page as the host last served it; `None` until it answers.
    pub described: Option<Described>,
    /// The last page served for each page id, for search and the palette, until
    /// `settings.changes` moves.
    pub served: BTreeMap<&'static str, Description>,
    /// Pages asked for and not answered yet.
    pub asked: BTreeSet<&'static str>,
    /// The name of the host that served the pages.
    pub host_name: String,
    /// Values on screen whose write is not answered yet, by key, each with the value the host
    /// had served when the row was changed.
    shown: BTreeMap<String, (Value, Value)>,
    /// The page write that is out.
    writing: Option<Request>,
    /// Times that write was sent again because its page had changed.
    resent: u8,
    /// Page writes that wait for it, oldest first.
    waiting: Vec<Request>,
    /// The page being read again after a write failed; writes wait for it.
    held: Option<&'static str>,
    /// Writes sent and answered per page: a read asked for before the last one is older than
    /// the page that write brought.
    writes: BTreeMap<&'static str, u64>,
    pub autostart: Option<bool>,
    /// A row's failure by key.
    pub errors: HashMap<String, String>,
    /// Text being typed into a row, by key; saved on Enter.
    pub drafts: HashMap<String, String>,
    pub host_error: bool,
    /// The lists of the pages the web app draws itself.
    pub pages: super::settings_pages::Pages,
}

/// The group id of a served section (`<page>-<group>`).
fn group_of<'a>(page: &str, section: &'a str) -> &'a str {
    section
        .strip_prefix(page)
        .and_then(|s| s.strip_prefix('-'))
        .unwrap_or(section)
}

/// A refusal's code as the row words it. `value-invalid` on a port names its bounds.
fn worded(code: &str, sent: &Value, row: Option<&Row>, host: &str) -> String {
    let port = row.filter(|r| r.kind == Kind::Port);
    match (code, port.and_then(|r| r.range)) {
        ("value-invalid", Some((min, max, _))) if sent.is_number() => {
            tr_with("Use {min} to {max}", &[("min", &min), ("max", &max)])
        }
        ("value-invalid", _) => does_not_fit().into(),
        ("owner-only", _) => tr_with("Do this on {host}", &[("host", &host)]),
        _ => save_failed().into(),
    }
}

impl SettingsPage {
    /// The page `category` draws: the open one, else the last one served.
    fn page_of(&self, category: &str) -> Option<(&'static str, &Description)> {
        let id = page_id(category)?;
        let open = self
            .described
            .as_ref()
            .filter(|_| self.category == Some(category));
        Some((id, open.map(|d| &d.page).or_else(|| self.served.get(id))?))
    }

    fn written(&self, page: &str) -> u64 {
        self.writes.get(page).copied().unwrap_or_default()
    }

    /// Reads one page from this device's host, with this device's own values.
    pub fn read(&mut self, page: &'static str, desktop: &Value) -> Request {
        self.asked.insert(page);
        Request {
            op: "settings.page.get",
            payload: json!({
                "hostId": "local",
                "page": page,
                "form": "desktop",
                "deviceValues": device_values(desktop, self.autostart),
            }),
            then: Then::Served(page, self.written(page)),
        }
    }

    /// Reads every page not served yet, for search and the palette.
    pub fn read_all(&mut self, desktop: &Value) -> Vec<Request> {
        PAGES
            .iter()
            .map(|(_, page)| *page)
            .filter(|page| !self.served.contains_key(page) && !self.asked.contains(page))
            .collect::<Vec<_>>()
            .into_iter()
            .map(|page| self.read(page, desktop))
            .collect()
    }

    fn serve(&mut self, page: &'static str, d: Description, host: Option<&str>) {
        if let Some(host) = host {
            self.host_name = host.to_owned();
        }
        self.served.insert(page, d.clone());
        if self.category.and_then(page_id) != Some(page) {
            return;
        }
        self.described = Some(Described::new(d));
        self.overlay();
    }

    /// A served page's rows, in served order, with `visible_if` applied.
    fn served_rows(&self, category: &str) -> Vec<Row> {
        let Some((page, d)) = self.page_of(category) else {
            return Vec::new();
        };
        d.sections
            .iter()
            .flat_map(|s| {
                let group = group_of(page, &s.id);
                s.items
                    .iter()
                    .filter(|i| visible_on(d, i))
                    .map(move |i| Row::served(i, group, &self.host_name))
            })
            .collect()
    }

    /// Every row of a category: its served page's, and the rows the app draws itself.
    pub fn rows(&self, category: &str, desktop: &Value) -> Vec<Row> {
        let mut rows = self.served_rows(category);
        self.insert_extra(category, &mut rows, desktop);
        rows
    }

    /// What search and the palette find on a category: its rows, and the settings the app
    /// draws as its own lines (`CUSTOM`).
    pub fn found(&self, category: &str, desktop: &Value) -> Vec<Row> {
        let own = CUSTOM.iter().filter_map(|key| {
            let def = registry::find(key)?;
            let page = match def.category.as_str() {
                "compatibility" => "Compatibility",
                _ => "Downloads",
            };
            let mut row = Row::chrome(key, &def.label, Kind::Text, Value::Null, &def.group);
            row.advanced = def.advanced;
            row.terms = def.search.join(" ");
            (page == category).then_some(row)
        });
        self.rows(category, desktop)
            .into_iter()
            .chain(own)
            .collect()
    }

    /// A category's groups in served order (`registrySections`).
    pub fn sections(&self, category: &str, desktop: &Value) -> Vec<Section> {
        let mut out: Vec<Section> = Vec::new();
        for row in self.rows(category, desktop) {
            match out.iter_mut().find(|s| s.id == row.group) {
                Some(section) => section.rows.push(row),
                None => out.push(Section {
                    id: row.group.clone(),
                    rows: vec![row],
                }),
            }
        }
        out
    }

    /// One row by key: the open page's, else any served page's.
    pub fn find(&self, key: &str, desktop: &Value) -> Option<Row> {
        if key.starts_with("peer:") {
            return self.streams.find(key);
        }
        if let Some(row) = self.extra(key, desktop) {
            return Some(row);
        }
        let open = self.category.into_iter();
        open.chain(PAGES.iter().map(|(c, _)| *c))
            .find_map(|category| {
                let (page, d) = self.page_of(category)?;
                let (section, item) = mygs_page::validate::find(d, key)?;
                Some(Row::served(
                    item,
                    group_of(page, &section.id),
                    &self.host_name,
                ))
            })
    }

    /// The page shows the Advanced entry of a group instead of its advanced rows, or only that
    /// group's advanced rows while its sub-page is open.
    pub fn shown(&self, category: &str, desktop: &Value) -> Vec<Section> {
        if category == "Compatibility" && self.subpage.is_none() {
            return Vec::new();
        }
        self.sections(category, desktop)
            .into_iter()
            .filter(|s| self.subpage.as_ref().is_none_or(|open| *open == s.id))
            .map(|mut s| {
                let open = self.subpage.as_deref() == Some(s.id.as_str());
                s.rows.retain(|r| r.advanced == open);
                s
            })
            .chain(if category == "Streaming" && self.subpage.is_none() {
                self.streams.sections()
            } else {
                vec![]
            })
            .collect()
    }

    /// Whether a group has an Advanced sub-page.
    pub fn has_advanced(&self, category: &str, group: &str, desktop: &Value) -> bool {
        self.sections(category, desktop)
            .iter()
            .any(|s| s.id == group && s.rows.iter().any(|r| r.advanced))
    }

    /// Opening a category: its page is read again, so another client's change shows
    /// (`chooseCategory`); the last one served draws until it answers.
    pub fn choose(&mut self, category: &'static str, desktop: &Value) -> Vec<Request> {
        if self.category.is_none() || self.pages.detail.is_some() {
            self.rail_scroll = 0.;
        }
        self.pane_scroll = 0.;
        self.versions_return = None;
        self.glide = None;
        self.drag = Default::default();
        self.pages.versions = None;
        self.pages.detail = None;
        self.pages.editor = None;
        self.pages.advanced_sources = false;
        self.pages.drop_source(false);
        self.category = Some(category);
        self.expanded = None;
        self.subpage = None;
        self.query.clear();
        self.errors.clear();
        self.drafts.clear();
        let page = page_id(category);
        self.described = page
            .and_then(|p| self.served.get(p))
            .map(|d| Described::new(d.clone()));
        self.overlay();
        let mut requests: Vec<Request> = page.map(|p| self.read(p, desktop)).into_iter().collect();
        if category == "Appearance" {
            requests.push(Request {
                op: "app.autostart",
                payload: json!({}),
                then: Then::Autostart,
            });
        }
        if category == "Hosting" {
            requests.push(Request {
                op: "hosting.get",
                payload: json!({}),
                then: Then::Hosting,
            });
            requests.push(Request {
                op: "control",
                payload: json!({"type":"status"}),
                then: Then::Status,
            });
        }
        if category == "Streaming" {
            requests.push(self.streams.start());
        }
        requests.extend(self.pages.load(category));
        requests
    }

    /// LT and RT: the previous or next shown category, wrapping (`handleAction`).
    pub fn cycle(&mut self, delta: isize, local_available: bool, desktop: &Value) -> Vec<Request> {
        let shown = shown_categories(local_available);
        let at = self
            .category
            .and_then(|c| shown.iter().position(|s| *s == c))
            .unwrap_or_default() as isize;
        let next = shown[(at + delta).rem_euclid(shown.len() as isize) as usize];
        self.choose(next, desktop)
    }

    /// Back inside Settings: the search, then the sub-page, then the category. `false` at the
    /// home list, where Back leaves Settings.
    pub fn back(&mut self) -> bool {
        if !self.query.is_empty() {
            self.query.clear();
        } else if self.subpage.is_some() {
            self.subpage = None;
        } else if self.category.is_some() {
            self.category = None;
        } else {
            return false;
        }
        true
    }

    /// A row's new value: shown at once and sent to the host, which checks it against the
    /// page it served. Chrome rows keep their own writes.
    pub fn change(&mut self, key: &str, value: Value, desktop: &Value) -> Option<Request> {
        if key.starts_with("peer:") {
            self.errors.remove(key);
            return self.streams.set(key, value);
        }
        // The switch is the bitrate's 0.
        if key == "auto-bitrate" {
            let rate = if value.as_bool()? { 0 } else { 20 };
            return self.change("streaming.bitrate", json!(rate), desktop);
        }
        let page = self.category.and_then(page_id)?;
        let d = self.described.as_ref()?;
        let (section, item) = d.item(key)?;
        if inert(item) {
            return None;
        }
        let payload = json!({
            "hostId": "local",
            "page": page,
            "form": "desktop",
            "section": section.id,
            "revision": section.revision,
            "id": key,
            "value": value,
            "deviceValues": device_values(desktop, self.autostart),
        });
        self.errors.remove(key);
        let before = match self.shown.remove(key) {
            Some((_, before)) => before,
            None => self.served_value(page, key).cloned().unwrap_or_default(),
        };
        self.shown.insert(key.to_owned(), (value, before));
        self.overlay();
        self.saves.begin();
        Some(Request {
            op: "settings.page.set",
            payload,
            then: Then::Set(page, key.to_owned()),
        })
    }

    /// The open page shows the values not answered yet; the host's replies replace them.
    fn overlay(&mut self) {
        for (key, (value, _)) in self.shown.clone() {
            self.show(&key, value);
        }
    }

    fn show(&mut self, key: &str, value: Value) {
        let items = self.described.iter_mut().flat_map(|d| &mut d.page.sections);
        if let Some(item) = items.flat_map(|s| &mut s.items).find(|i| i.id == key) {
            item.value = value;
        }
    }

    /// The value the host last served for a row, without the changes still on their way.
    fn served_value(&self, page: &str, key: &str) -> Option<&Value> {
        let (_, item) = mygs_page::validate::find(self.served.get(page)?, key)?;
        Some(&item.value)
    }

    /// The request to send now. Page writes go one at a time, each against the page the last
    /// reply left, so a quick second change is neither stale nor undone; a write that waits
    /// keeps only its row's newest value.
    pub fn send(&mut self, request: Request, desktop: &Value) -> Option<Request> {
        if !matches!(request.then, Then::Set(..)) {
            return Some(request);
        }
        let waiting = self.waiting.len();
        self.waiting.retain(|r| r.then != request.then);
        if self.waiting.len() < waiting {
            self.saves.superseded();
            self.resent = 0;
        }
        self.waiting.push(request);
        self.next_write(desktop)
    }

    fn next_write(&mut self, desktop: &Value) -> Option<Request> {
        while self.writing.is_none() && self.held.is_none() && !self.waiting.is_empty() {
            let mut request = self.waiting.remove(0);
            let Then::Set(page, key) = request.then.clone() else {
                continue;
            };
            let now = self.served_value(page, &key).cloned();
            let before = self.shown.get(&key).map(|(_, before)| before.clone());
            if now.is_some() && before.is_some() && now != before {
                // Changed elsewhere meanwhile: the owner sees that value, it is not overwritten.
                self.shown.remove(&key);
                self.saves.superseded();
                self.show(&key, now.unwrap_or_default());
                // An open field would keep, and later send, the text that lost.
                self.drafts.remove(&key);
                self.expanded = self.expanded.take().filter(|open| *open != key);
                self.resent = 0;
                continue;
            }
            *self.writes.entry(page).or_default() += 1;
            let cached = self.served.get(page);
            if let Some((section, _)) = cached.and_then(|d| mygs_page::validate::find(d, &key)) {
                request.payload["section"] = json!(section.id);
                request.payload["revision"] = json!(section.revision);
            }
            request.payload["deviceValues"] = json!(device_values(desktop, self.autostart));
            self.writing = Some(request.clone());
            return Some(request);
        }
        None
    }

    /// A slider stays open while its value is written.
    fn slides(&self, key: &str) -> bool {
        let item = self.described.as_ref().and_then(|d| d.item(key));
        item.is_some_and(|(_, i)| matches!(i.kind, Served::Slider { .. }))
    }

    /// A device value the host checked and handed back, kept where its binding says.
    fn keep(&mut self, key: &str, value: Value, desktop: &mut Value) -> Option<Request> {
        let binding = binding(registry::find(key)?)
            .filter(|b| !matches!(b, Binding::Host | Binding::Info))?;
        self.saves.begin();
        let then = Then::Saved(key.to_owned());
        let save = |settings: Value| Request {
            op: "settings.save",
            payload: json!({ "settings": settings }),
            then: then.clone(),
        };
        if !desktop.is_object() {
            *desktop = json!({});
        }
        if !desktop["receiver"].is_object()
            && matches!(
                binding,
                Binding::Receiver(_) | Binding::Resolution | Binding::Bitrate
            )
        {
            desktop["receiver"] = json!({});
        }
        Some(match binding {
            Binding::Desktop(field) => {
                desktop[field.as_str()] = value.clone();
                save(json!({ field: value }))
            }
            Binding::Receiver(field) => {
                desktop["receiver"][field.as_str()] = value;
                save(json!({"receiver": desktop["receiver"]}))
            }
            Binding::Resolution => {
                let size = value
                    .as_str()
                    .and_then(|s| s.split_once('x'))
                    .and_then(|(w, h)| Some((w.parse::<u64>().ok()?, h.parse::<u64>().ok()?)));
                let (w, h) = size.map_or((Value::Null, Value::Null), |(w, h)| (json!(w), json!(h)));
                desktop["receiver"]["width"] = w;
                desktop["receiver"]["height"] = h;
                save(json!({"receiver": desktop["receiver"]}))
            }
            Binding::Bitrate => {
                desktop["receiver"]["bitrateKbps"] = json!(value.as_i64().unwrap_or(0) * 1000);
                save(json!({"receiver": desktop["receiver"]}))
            }
            Binding::Autostart => {
                self.autostart = value.as_bool();
                Request {
                    op: "app.autostart",
                    payload: json!({"enabled": value}),
                    then,
                }
            }
            Binding::Host | Binding::Info => return None,
        })
    }

    /// Typed text sent on Enter: a port or number as a number when it reads as one, other
    /// text as typed. The host checks it.
    pub fn submit(&mut self, key: &str, desktop: &Value) -> Option<Request> {
        let text = self.drafts.get(key)?.clone();
        let row = self.find(key, desktop)?;
        let value = match row.kind {
            Kind::Port | Kind::Number => text
                .trim()
                .parse::<i64>()
                .map_or_else(|_| json!(text), |n| json!(n)),
            _ => json!(text),
        };
        // The draft and the open field stay until the host takes the value.
        self.change(key, value, desktop)
    }

    /// The replies that read or write a page, and the device values they hand back. Returns
    /// the cause of a failure for the log and what to send next; `desktop` changes when a
    /// device value is kept.
    pub fn answer(
        &mut self,
        then: Then,
        result: Result<Value, Value>,
        desktop: &mut Value,
    ) -> (Option<String>, Vec<Request>) {
        let cause = |error: &Value| {
            error["message"]
                .as_str()
                .or(error.as_str())
                .map_or_else(|| error.to_string(), str::to_owned)
        };
        match then {
            Then::Served(page, asked) => {
                self.asked.remove(page);
                if asked != self.written(page) && result.is_ok() {
                    return (None, self.next_write(desktop).into_iter().collect());
                }
                self.held = self.held.filter(|held| *held != page);
                let served = result.as_ref().ok().filter(|r| r["ok"] != false).map(|r| {
                    serde_json::from_value::<Description>(r["page"].clone())
                        .map(|d| (d, r["host"].as_str().map(str::to_owned)))
                });
                match served {
                    Some(Ok((d, host))) => {
                        self.host_error = false;
                        self.serve(page, d, host.as_deref());
                        (None, self.next_write(desktop).into_iter().collect())
                    }
                    failed => {
                        self.host_error = true;
                        self.served.remove(page);
                        if self.category.and_then(page_id) == Some(page) {
                            self.described = None;
                        }
                        let why = match (failed, &result) {
                            (Some(Err(e)), _) => e.to_string(),
                            (_, Ok(r)) => cause(&r["error"]),
                            (_, Err(e)) => cause(e),
                        };
                        (Some(why), self.next_write(desktop).into_iter().collect())
                    }
                }
            }
            Then::Set(page, key) => {
                *self.writes.entry(page).or_default() += 1;
                let write = self.writing.take();
                // Another row changed the page first. This write goes again once the page is
                // read, unless its own row changed too (`next_write`) or a newer value waits.
                if self.resent < RESENDS
                    && result
                        .as_ref()
                        .is_ok_and(|r| r["ok"] == false && r["error"] == "page-stale")
                    && let Some(write) = &write
                    && !self.waiting.iter().any(|r| r.then == write.then)
                {
                    self.resent += 1;
                    self.waiting.insert(0, write.clone());
                    self.held = Some(page);
                    return (Some("page-stale".into()), vec![self.read(page, desktop)]);
                }
                let gave_up = std::mem::take(&mut self.resent) == RESENDS;
                let sent = write
                    .map(|write| write.payload["value"].clone())
                    .or_else(|| self.shown.get(&key).map(|(value, _)| value.clone()))
                    .unwrap_or_default();
                // A newer value of the same row stays on screen until its own write is answered.
                if self
                    .shown
                    .get(&key)
                    .is_some_and(|(value, _)| *value == sent)
                {
                    self.shown.remove(&key);
                }
                match result {
                    Ok(reply) if reply["ok"] != false => {
                        if let Ok(d) = serde_json::from_value::<Description>(reply["page"].clone())
                        {
                            self.serve(page, d, reply["host"].as_str());
                        }
                        let now = self.served_value(page, &key).cloned();
                        if let (Some((_, before)), Some(now)) = (self.shown.get_mut(&key), now) {
                            *before = now;
                        }
                        self.errors.remove(&key);
                        self.drafts.remove(&key);
                        if self.expanded.as_deref() == Some(key.as_str()) && !self.slides(&key) {
                            self.expanded = None;
                        }
                        let kept = (reply["store"] == "device")
                            .then(|| self.keep(&key, reply["value"].clone(), desktop))
                            .flatten();
                        // After `keep`: exit waits while either write is out.
                        self.saves.finish(&key, &Ok(Value::Null));
                        let next = self.next_write(desktop);
                        (None, kept.into_iter().chain(next).collect())
                    }
                    Ok(reply) => {
                        self.held = Some(page);
                        let code = reply["error"].as_str().unwrap_or_default().to_owned();
                        // A good value the host could not store is unsaved; a refused one
                        // leaves nothing to save when the app exits.
                        let unsaved = code == "storage" || code == "page-stale" && gave_up;
                        self.saves.finish(&key, &Ok(json!({"ok": !unsaved})));
                        // A changed page is read again; the row keeps no half state.
                        if code == "page-stale" {
                            if gave_up {
                                self.errors.insert(key, save_failed().to_owned());
                            }
                        } else {
                            let row = self.find(&key, desktop);
                            let word = worded(&code, &sent, row.as_ref(), &self.host_name);
                            self.errors.insert(key.clone(), word);
                            // Refused text stays in its field to be corrected.
                            if row.is_some_and(|r| r.kind == Kind::Text)
                                && !self.shown.contains_key(&key)
                                && let Some(text) = sent.as_str()
                            {
                                self.drafts.insert(key, text.to_owned());
                            }
                        }
                        (Some(code), vec![self.read(page, desktop)])
                    }
                    Err(error) => {
                        let why = cause(&error);
                        self.held = Some(page);
                        self.saves.finish(&key, &Err(error));
                        self.errors.insert(key, save_failed().to_owned());
                        (Some(why), vec![self.read(page, desktop)])
                    }
                }
            }
            // The entry's state is this device's value of a served row: the page is read again.
            Then::Autostart => {
                let cause = self.reply(then, result);
                let again = (self.category == Some("Appearance") && cause.is_none())
                    .then(|| self.read("appearance", desktop));
                (cause, again.into_iter().collect())
            }
            Then::Changes => {
                // The host answers again after it was away: the empty page is read again.
                let back = self.host_error && result.is_ok();
                let (stale, more) = self.changes.receive(result);
                let mut next = vec![];
                if stale || back {
                    let open = self.category.and_then(page_id);
                    if back && open.is_none() {
                        self.host_error = false;
                    }
                    // Every page kept, for search too: it draws until its new copy answers.
                    let mut pages: BTreeSet<_> = self.served.keys().copied().collect();
                    pages.extend(open);
                    next.extend(pages.into_iter().map(|p| self.read(p, desktop)));
                    if back && !self.query.is_empty() {
                        next.extend(self.read_all(desktop));
                    }
                }
                if more {
                    next.push(Request {
                        op: "hosting.get",
                        payload: json!({}),
                        then: Then::Hosting,
                    });
                }
                (None, next)
            }
            then => (self.reply(then, result), vec![]),
        }
    }

    /// A reply. A failed write marks its row. The cause is returned for the log.
    pub fn reply(&mut self, then: Then, result: Result<Value, Value>) -> Option<String> {
        if let Then::Saved(key) = &then {
            self.saves.finish(key, &result);
        }
        let cause = |error: &Value| {
            error["message"]
                .as_str()
                .map_or_else(|| error.to_string(), str::to_owned)
        };
        match (then, result) {
            (Then::Hosting, Ok(reply)) => {
                self.hosting = reply;
                None
            }
            (Then::Status, Ok(reply)) => {
                self.hosting_status = reply;
                None
            }
            (Then::Hosting | Then::Status, Err(error)) => Some(cause(&error)),
            (Then::Autostart, Ok(reply)) => {
                self.autostart = reply["enabled"].as_bool();
                None
            }
            (Then::Autostart, Err(error)) => Some(cause(&error)),
            (Then::Saved(key), Ok(reply)) if reply["ok"] == false => {
                self.errors.insert(key, save_failed().to_owned());
                Some(cause(&reply["error"]))
            }
            (Then::Stream(..) | Then::Changes | Then::Served(..) | Then::Set(..), _) => None,
            (Then::Saved(key), Ok(_)) => {
                self.errors.remove(&key);
                None
            }
            (Then::Saved(key), Err(error)) => {
                self.errors.insert(key, save_failed().to_owned());
                Some(cause(&error))
            }
            // The view hands these to `pages.reply`, which also says what to read next.
            (Then::Page(then), result) => self.pages.reply(then, result).0,
        }
    }

    /// `settingSearchResults`: rows of the served pages whose category, group, label or
    /// search words hold the words, and the category pages named. A name is found in the window's
    /// language and in English.
    pub fn search(
        &self,
        query: &str,
        desktop: &Value,
        local_available: bool,
        group_label: impl Fn(&str) -> String,
    ) -> Vec<Hit> {
        let q = searched(query.trim());
        if q.is_empty() {
            return Vec::new();
        }
        let page = |category: &'static str| Hit {
            category,
            group: String::new(),
            key: String::new(),
            label: category.to_owned(),
            advanced: false,
        };
        let mut hits = Vec::new();
        let language = i18n::current();
        for (category, name) in CATEGORIES {
            if !category_shown(category, local_available) {
                continue;
            }
            let mut place = format!("{category} {}", i18n::t(language, name));
            if category == "Extensions" {
                // They have no category of their own.
                place.push_str(" sources ");
                place.push_str(&i18n::t(language, "category.sources"));
            }
            if ["Compatibility", "Downloads", "Extensions"].contains(&category)
                && searched(&place).contains(&q)
            {
                hits.push(page(category));
            }
            for row in self.found(category, desktop) {
                let group = group_label(&row.group);
                let shown = i18n::setting_text(language, &row.key, &row.label);
                let words = format!("{place} {group} {shown} {} {}", row.label, row.terms);
                if searched(&words).contains(&q) {
                    hits.push(Hit {
                        category,
                        group,
                        key: row.key,
                        label: row.label,
                        advanced: row.advanced,
                    });
                }
            }
        }
        // A word the category was known by finds it after the rows it names.
        if ["proton", "wine", "umu"].iter().any(|t| t.contains(&q))
            && !hits
                .iter()
                .any(|h| h.category == "Compatibility" && h.key.is_empty())
        {
            hits.push(page("Compatibility"));
        }
        hits
    }

    /// Opening a hit: its category, and the Advanced sub-page that holds its row.
    pub fn open_hit(&mut self, hit: &Hit, desktop: &Value) -> Vec<Request> {
        let group = self.find(&hit.key, desktop).map(|r| r.group);
        let requests = self.choose(hit.category, desktop);
        if hit.category == "Compatibility" && hit.advanced {
            self.pages.versions = Some("advanced".into());
            return requests
                .into_iter()
                .chain(super::settings_pages::compat::advanced())
                .collect();
        }
        if hit.advanced {
            self.subpage = group;
        }
        requests
    }
}

#[cfg(test)]
pub mod testing;

#[cfg(test)]
mod tests;
