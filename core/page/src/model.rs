use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::PathBuf;

/// One page: a game's (`game` set) or an extension's own settings page (no `game`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Description {
    /// Served form only: `stamp` of the page. Empty in source form.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub revision: String,
    /// Served form only: who described it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<SourceRef>,
    /// Served form only: the `/mygs/v1` game id. Absent for an extension page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub game: Option<String>,
    /// Served form only: on an extension page with a launch button, the game id that opens
    /// the extension's launcher as a session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launcher_game: Option<String>,
    #[serde(default)]
    pub sections: Vec<Section>,
    /// Standard settings support. Source form: what the source declares. Served form: the
    /// merged, evaluated map for the viewer (milestone 4). Empty is not serialised.
    #[serde(
        default,
        deserialize_with = "deserialize_standard",
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    pub standard: BTreeMap<String, crate::standard::Support>,
}

fn deserialize_standard<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<BTreeMap<String, crate::standard::Support>, D::Error> {
    // Malformed entries, or a map that is not an object, must not prevent the other
    // declarations or sections from decoding.
    let Value::Object(entries) = Value::deserialize(deserializer)? else {
        return Ok(BTreeMap::new());
    };
    Ok(entries
        .into_iter()
        .filter_map(|(key, value)| {
            serde_json::from_value(value)
                .ok()
                .map(|support| (key, support))
        })
        .collect())
}

/// Served form only. `roles` are the manifest roles; `name` titles the `source` tab.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SourceRef {
    pub kind: SourceKind,
    /// The extension, store or local source id the host already uses.
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub roles: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceKind {
    Extension,
    Store,
    Local,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Section {
    pub id: String,
    pub surface: Surface,
    /// `panel` only, and required there (game pages). Absent on every other surface.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab: Option<Tab>,
    /// Required on `panel`, `banner` and `overlay`; ignored on `hero` and `menu`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Source form: install-relative PNG or SVG. Served form: icon key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub translations: BTreeMap<String, Translation>,
    #[serde(default)]
    pub items: Vec<Item>,
    /// Served form only: `section_revision` of this section.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub revision: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Surface {
    Hero,
    Panel,
    Menu,
    Banner,
    Overlay,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tab {
    Display,
    Maintenance,
    Advanced,
    About,
    Source,
    /// Mods and profiles of a game (extension types).
    Mods,
}

/// Per language tag: the texts that replace the defaults. Carried, not applied, in milestone 1.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Translation {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub help: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Item {
    pub id: String,
    pub label: String,
    /// One line of help (protocol 1's `hint`), shown in the hint footer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub help: Option<String>,
    /// `button` only. Source form: install-relative PNG or SVG. Served form: icon key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visible_if: Option<VisibleIf>,
    /// The item is shown but cannot be used; this is why (hint footer).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disabled_reason: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub translations: BTreeMap<String, Translation>,
    /// Value kinds only (1.2.1): where this row writes. Required for them.
    #[serde(
        default,
        deserialize_with = "known",
        skip_serializing_if = "Option::is_none"
    )]
    pub scope: Option<Scope>,
    /// Value kinds only. Absent means `next_launch`.
    #[serde(
        default,
        deserialize_with = "known",
        skip_serializing_if = "Option::is_none"
    )]
    pub restart: Option<Restart>,
    /// Value kinds only. Null means no default.
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub default: Value,
    /// Served form only, value kinds: the resolved value (section 3.4). Null when none.
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub value: Value,
    /// Served form only, value kinds: where `value` came from.
    #[serde(
        default,
        deserialize_with = "known",
        skip_serializing_if = "Option::is_none"
    )]
    pub from: Option<ValueFrom>,
    /// `button` only: a paired device may press it. Default false [design]. Carried in
    /// milestone 1; no paired route presses buttons until milestone 2.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub remote: bool,
    /// Served form only, `button` with `job: true` and `progress` items: the host job id this
    /// item shows (milestone 3). `sanitize` clears it in source form.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job_id: Option<String>,
    /// Where the item may be used (`reach::settle` sets it on every served item). Absent in
    /// source form means the ceiling; a malformed value is dropped to it.
    #[serde(
        default,
        deserialize_with = "known",
        skip_serializing_if = "Option::is_none"
    )]
    pub reach: Option<Reach>,
    /// Served form only: set for a remote viewer the reach does not allow. The host's name,
    /// for "Do this on <host>"; the item then carries no value, default, help or folder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locked: Option<String>,
    /// Served form only, value kinds: this device may not reset the row, since that could land
    /// on an option only the host's owner may take.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub no_reset: bool,
    /// The row belongs on its group's Advanced page.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub advanced: bool,
    /// Served form only: read-only label and value lines shown with the row.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub facts: Vec<Fact>,
    #[serde(flatten)]
    pub kind: Kind,
}

/// One served fact line of an item.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Fact {
    pub label: String,
    pub value: String,
}

/// Where a thing may be done, loosest first (design 2). Any word this build does not know
/// reads as `Host`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Reach {
    Anywhere,
    RemoteSwitch,
    Host,
}

impl<'de> Deserialize<'de> for Reach {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(match String::deserialize(deserializer)?.as_str() {
            "anywhere" => Reach::Anywhere,
            "remote_switch" => Reach::RemoteSwitch,
            _ => Reach::Host,
        })
    }
}

/// A word this build does not know, or a malformed one, reads as absent: one new word from a
/// newer host or extension never fails the whole page. Not for a word that grants access.
fn known<'de, D: Deserializer<'de>, T: DeserializeOwned>(
    deserializer: D,
) -> Result<Option<T>, D::Error> {
    Ok(serde_json::from_value(Value::deserialize(deserializer)?).ok())
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VisibleIf {
    /// The id of another value item in the same description.
    pub key: String,
    pub equals: Value,
    /// Visible while the key does not equal `equals`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub not: bool,
}

/// Where a value is stored (design 5.3). The first two are stored by the host per playing
/// device; the last two by the adapter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    GameOnDevice,
    Device,
    Game,
    Machine,
}

/// The read order of a value, narrowest first (section 3.4).
pub const ORDER: [Scope; 4] = [
    Scope::GameOnDevice,
    Scope::Device,
    Scope::Game,
    Scope::Machine,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ValueFrom {
    GameOnDevice,
    Device,
    Game,
    Machine,
    Default,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Restart {
    Live,
    Reconnect,
    Restart,
    NextLaunch,
}

/// The kind and its own keys, flattened into the item (`"kind": "<name>"`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Kind {
    Switch,
    Choice {
        options: Vec<Choice>,
        #[serde(
            default,
            deserialize_with = "known",
            skip_serializing_if = "Option::is_none"
        )]
        presentation: Option<Presentation>,
    },
    Multi {
        options: Vec<Choice>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        min_items: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_items: Option<u32>,
    },
    Slider {
        min: i64,
        max: i64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        step: Option<i64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        unit: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        stops: Vec<Stop>,
    },
    Number {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        min: Option<i64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max: Option<i64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        step: Option<i64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        unit: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        stops: Vec<Stop>,
    },
    Text {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_len: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        format: Option<TextFormat>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        nullable: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        null_label: Option<String>,
    },
    /// Masked text. Stored and sent like `text`: not for credentials (as protocol 1's `secret`).
    Secret {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_len: Option<u32>,
    },
    Path {
        #[serde(default)]
        pick: Pick,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        nullable: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        null_label: Option<String>,
    },
    List {
        #[serde(default)]
        entry: Entry,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_items: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_len: Option<u32>,
        /// `entry: path` only.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pick: Option<Pick>,
    },
    Colour {
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        nullable: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        null_label: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        palette: Vec<Choice>,
    },
    Range {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        min: Option<i64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max: Option<i64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        unit: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        stops: Vec<Stop>,
    },
    /// A read-only label and value row.
    Info {
        text: String,
        /// A copies the text.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        copy: bool,
    },
    Button {
        /// The question asked before it runs; absent runs at once.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        confirm: Option<String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        danger: bool,
        /// Pressing it starts a job (milestone 3). Milestone 1 hosts drop such buttons (4.1).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        job: bool,
        /// A launch variant: pressing it launches the game with `variant` = this item's id.
        /// `menu` surface, or one per extension page on a panel (the extension's launcher).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        launch: bool,
    },
    /// Items with stable ids and on/off (cheats, patches). Its value is the array of the
    /// entry ids that are on.
    ToggleList {
        entries: Vec<Toggle>,
        /// The entries' order means something (a mod load order): a client may move them.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        orderable: bool,
    },
    /// Read-only label and value rows (content, facts).
    Rows {
        rows: Vec<Row>,
        /// Absolute folder the rows live in. Served to the local owner only, never to a
        /// paired device (section 3.6).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        folder: Option<PathBuf>,
    },
    /// Progress items (trophies, achievements).
    Cards {
        cards: Vec<Card>,
    },
    /// Bound to a job id; reads the job record (milestone 3). Dropped by milestone 1 hosts.
    Progress {
        job: String,
    },
    /// A kind this build does not know. `sanitize` drops the item (logged once).
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Choice {
    pub value: String,
    pub label: String,
    /// Never looser than its item's after `reach::settle`.
    #[serde(
        default,
        deserialize_with = "known",
        skip_serializing_if = "Option::is_none"
    )]
    pub reach: Option<Reach>,
    /// Served form only: a remote viewer may not take this choice ("On <host>").
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub locked: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Stop {
    pub value: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Presentation {
    List,
    Stepper,
    Segmented,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextFormat {
    Binding,
    /// Launch arguments, environment variables and the like: always `host` reach.
    Command,
    /// A format this build does not know. It may be a command, so its reach is `host` too.
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Pick {
    #[default]
    Folder,
    File,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Entry {
    #[default]
    Text,
    Path,
    Binding,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Toggle {
    pub id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Row {
    /// Optional stable id (content ids). Unique within the item when given.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub label: String,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Card {
    pub id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Source form: absolute PNG or WebP path inside the extension's roots. Served form: icon key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
    #[serde(default)]
    pub unlocked: bool,
    /// 0 to 100.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub percent: Option<f64>,
    /// A lower-case grade word, for example `platinum`, `gold`, `silver`, `bronze`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tier: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hidden: bool,
    /// UTC, `YYYY-MM-DDTHH:MM:SSZ`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unlocked_at: Option<String>,
}
