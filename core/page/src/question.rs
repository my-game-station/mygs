//! A question the host asks: a title, up to four value items and two to four choices.

use crate::i18n::{self, Locale};
use crate::validate::{
    PageKind, is_value, need, one_line, sanitize as sanitize_page, short_line, translations,
    unique, valid_id,
};
use crate::value::coerce;
use crate::{Description, Item, Kind, Reach, Scope, Section, Surface, Translation};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Question {
    pub id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    /// Value kinds only, without `path`, `secret` and `list`. They carry no scope: the
    /// answer goes to whoever asked.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub items: Vec<Item>,
    pub choices: Vec<AskChoice>,
    #[serde(default = "anywhere")]
    pub reach: Reach,
    /// A translation's `help` is the body.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub translations: BTreeMap<String, Translation>,
}

fn anywhere() -> Reach {
    Reach::Anywhere
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AskChoice {
    pub id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Role::is_normal")]
    pub role: Role,
    /// Focused first, and what an expired question means.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub default: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub starts_job: bool,
    /// The host switch that lets a paired device take this choice.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub switch: Option<RemoteSwitch>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reach: Option<Reach>,
    /// Served form only: this device may not take the choice.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub locked: bool,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub translations: BTreeMap<String, Translation>,
}

/// Any word this build does not know reads as `Danger`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Safe,
    Danger,
    #[default]
    Normal,
}

impl Role {
    fn is_normal(&self) -> bool {
        *self == Role::Normal
    }
}

impl<'de> Deserialize<'de> for Role {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(match String::deserialize(deserializer)?.as_str() {
            "safe" => Role::Safe,
            "normal" => Role::Normal,
            _ => Role::Danger,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemoteSwitch {
    Install,
    Uninstall,
    /// A switch this build does not know: no paired device may take the choice.
    #[serde(other)]
    Unknown,
}

/// Which remote switches are on for the viewing device.
#[derive(Debug, Clone, Copy)]
pub struct Switches {
    pub install: bool,
    pub uninstall: bool,
}

/// Why an answer is refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fault {
    ChoiceNotOffered,
    /// The item's id.
    ValueInvalid(String),
}

/// Checks a source question and settles its reaches. One bad part refuses the whole: a
/// question with a choice or an item missing is a different question.
pub fn sanitize(mut q: Question) -> anyhow::Result<Question> {
    settle(&mut q).map_err(anyhow::Error::msg)?;
    Ok(q)
}

impl Question {
    /// Every app shows the answers in this order.
    pub fn default_first(&mut self) {
        self.choices.sort_by_key(|c| !c.default);
    }

    /// Its first answer is its one default, and harmless. `sanitize` sees to it.
    pub fn safe_first(&self) -> bool {
        let first = self.choices.first();
        first.is_some_and(|c| c.default && c.role != Role::Danger)
            && self.choices.iter().filter(|c| c.default).count() == 1
    }
}

fn settle(q: &mut Question) -> Result<(), String> {
    need(valid_id(&q.id), "bad id")?;
    need(short_line(&q.title, 120), "bad title")?;
    need(
        q.body.as_deref().is_none_or(|b| one_line(b, 240)),
        "bad body",
    )?;
    translations(&q.translations, [120, 40, 240])?;
    need(q.items.len() <= 4, "more than 4 items")?;
    q.items = items(std::mem::take(&mut q.items))?;
    if q.items.iter().any(hosts_own) {
        q.reach = Reach::Host;
    }
    need(
        (2..=4).contains(&q.choices.len()) && unique(q.choices.iter().map(|c| &c.id)),
        "a question has 2 to 4 choices",
    )?;
    for c in &mut q.choices {
        need(valid_id(&c.id), "bad choice id")?;
        need(short_line(&c.label, 64), "bad choice label")?;
        translations(&c.translations, [40, 64, 200])?;
        if c.starts_job {
            need(
                matches!(c.switch, None | Some(RemoteSwitch::Install)),
                "a job starts behind the install switch only",
            )?;
            c.switch = Some(RemoteSwitch::Install);
        }
        let mut reach = c.reach.unwrap_or(q.reach).max(q.reach);
        if c.switch.is_some() {
            reach = reach.max(Reach::RemoteSwitch);
        }
        need(
            reach != Reach::RemoteSwitch || c.switch.is_some(),
            "a remote_switch choice without its switch",
        )?;
        c.reach = Some(reach);
        c.locked = false;
    }
    let mut defaults = q.choices.iter().filter(|c| c.default);
    need(
        defaults
            .next()
            .is_some_and(|c| c.role != Role::Danger && c.reach == Some(q.reach))
            && defaults.next().is_none(),
        "a question has one default, never dangerous or stricter than the question",
    )?;
    q.default_first();
    // The host stores questions: a source cannot fill its file.
    need(
        serde_json::to_vec(q).is_ok_and(|b| b.len() <= 64 * 1024),
        "a question over 64 KiB",
    )
}

/// The items, checked as a page's are.
fn items(mut items: Vec<Item>) -> Result<Vec<Item>, String> {
    if items.is_empty() {
        return Ok(items);
    }
    for i in &mut items {
        need(
            is_value(&i.kind)
                && !matches!(
                    i.kind,
                    Kind::Path { .. } | Kind::Secret { .. } | Kind::List { .. }
                ),
            "a kind not allowed in a question",
        )?;
        // A device's request may not name a client (`FeatureRequest::validate`), values too.
        need(
            !matches!(
                i.id.as_str(),
                "client" | "client_id" | "client_name" | "client_uuid"
            ),
            "reserved id",
        )?;
        // A page item needs a scope; a question's has none.
        i.scope = Some(Scope::Machine);
    }
    let section = Section {
        id: "question.items".into(),
        surface: Surface::Panel,
        tab: None,
        title: Some("Question".into()),
        icon: None,
        translations: BTreeMap::new(),
        items,
        revision: String::new(),
    };
    let page = Description {
        sections: vec![section],
        ..Description::default()
    };
    let (page, dropped) = sanitize_page(page, PageKind::Extension).map_err(|e| e.to_string())?;
    if let Some(why) = dropped.into_iter().next() {
        return Err(why);
    }
    let mut items: Vec<Item> = page.sections.into_iter().flat_map(|s| s.items).collect();
    items.iter_mut().for_each(|i| i.scope = None);
    Ok(items)
}

/// Whether part of a settled item is not for every device.
fn hosts_own(item: &Item) -> bool {
    let options = match &item.kind {
        Kind::Choice { options, .. } | Kind::Multi { options, .. } => options.as_slice(),
        _ => &[],
    };
    std::iter::once(item.reach)
        .chain(options.iter().map(|o| o.reach))
        .any(|r| r != Some(Reach::Anywhere))
}

/// Puts the question in the viewer's language. The translations it carries go: they are used.
pub fn localize(q: &mut Question, locale: Locale) {
    let take = |t: &mut BTreeMap<String, Translation>| {
        let mine = |tag: &String| locale != Locale::English && i18n::locale(Some(tag)) == locale;
        std::mem::take(t)
            .into_iter()
            .find(|(tag, _)| mine(tag))
            .map(|(_, t)| t)
            .unwrap_or_default()
    };
    let set = |shown: &mut String, local: Option<String>| {
        if let Some(local) = local {
            *shown = local;
        }
    };
    let own = take(&mut q.translations);
    set(&mut q.title, own.title);
    q.body = own.help.filter(|_| q.body.is_some()).or(q.body.take());
    for c in &mut q.choices {
        set(&mut c.label, take(&mut c.translations).label);
    }
    for i in &mut q.items {
        let own = take(&mut i.translations);
        set(&mut i.label, own.label);
        i.help = own.help.or(i.help.take());
    }
}

/// Locks the choices a paired device may not take, on a settled question.
pub fn for_remote(q: &mut Question, switches: Switches) {
    for c in &mut q.choices {
        c.locked = match (c.reach, c.switch) {
            (Some(Reach::Anywhere), _) => false,
            (Some(Reach::RemoteSwitch), Some(RemoteSwitch::Install)) => !switches.install,
            (Some(Reach::RemoteSwitch), Some(RemoteSwitch::Uninstall)) => !switches.uninstall,
            _ => true,
        };
    }
}

/// The answer's values, coerced and with defaults filled in. Pass the question as the
/// answering device was served it, so a locked choice is refused.
pub fn check(
    q: &Question,
    choice: &str,
    values: &BTreeMap<String, Value>,
) -> Result<BTreeMap<String, Value>, Fault> {
    if !q.choices.iter().any(|c| c.id == choice && !c.locked) {
        return Err(Fault::ChoiceNotOffered);
    }
    if let Some(id) = values
        .keys()
        .find(|id| q.items.iter().all(|i| i.id != **id))
    {
        return Err(Fault::ValueInvalid(id.clone()));
    }
    let mut answer = BTreeMap::new();
    for item in &q.items {
        let value = match values.get(&item.id) {
            Some(v) => coerce(item, v).ok_or_else(|| Fault::ValueInvalid(item.id.clone()))?,
            None if item.default.is_null() => continue,
            None => item.default.clone(),
        };
        answer.insert(item.id.clone(), value);
    }
    Ok(answer)
}
