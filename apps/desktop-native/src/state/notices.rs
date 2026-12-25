//! Host notifications and the rules of the Notifications list: port of `lib/notifications.ts`
//! (`fromHost`, `actionLabel`, `listOrder`), `ui/notificationPanel.ts` (sections, stacks,
//! categories, `panelMove`) and the notification half of `lib/state/notices.ts` (the poll,
//! Dismiss and each action). The entries themselves live in `state/banners.rs`.

mod history;
use crate::focus::Direction;
use crate::i18n::{Language, t, t_with};
use crate::state::app_update::AppUpdateRef;
use crate::state::banners::{About, Action, Banners, Kind, Severity, Toast};
use crate::state::play_record;
use serde_json::{Value, json};
use std::time::Duration;

/// A host notification as the list keeps it (`fromHost`).
#[derive(Clone, Debug, PartialEq)]
pub struct HostRow {
    pub host_id: String,
    pub message: String,
    pub kind: Kind,
    pub severity: Severity,
    pub count: u32,
    pub action: Option<Action>,
    pub about: Option<About>,
}

/// A short printable word (`word`).
fn word(value: &Value, max: usize) -> Option<String> {
    let text = value.as_str()?;
    shaped(text, max, |b| (0x21..=0x7e).contains(&b)).then(|| text.to_owned())
}

fn shaped(text: &str, max: usize, ok: impl Fn(u8) -> bool) -> bool {
    !text.is_empty() && text.len() <= max && text.bytes().all(ok)
}

fn lower_hex(b: u8) -> bool {
    b.is_ascii_digit() || (b'a'..=b'f').contains(&b)
}

/// What a host notification opens, checked before it is kept (`hostAction`).
pub fn host_action(value: &Value) -> Option<Action> {
    let kind = value["kind"].as_str()?;
    let target = &value["target"];
    let text = target.as_str();
    match kind {
        "try_controller" => {
            let game = target["game"]
                .as_str()
                .filter(|v| shaped(v, 128, |b| b.is_ascii_alphanumeric() || b":_-".contains(&b)))?;
            let kind = target["kind"]
                .as_str()
                .filter(|k| matches!(*k, "xbox" | "xbox_360" | "dualsense"))?;
            Some(Action::TryController {
                game: game.into(),
                kind: kind.into(),
            })
        }
        "join_controllers" => {
            let instance = target["instance"]
                .as_str()
                .filter(|s| shaped(s, 128, |b| b.is_ascii_alphanumeric() || b == b'-'))?;
            Some(Action::JoinControllers {
                host_id: word(&target["hostId"], 128)?,
                instance: instance.to_owned(),
            })
        }
        "extension_update" => {
            let id = target["id"].as_str().filter(|s| {
                shaped(s, 32, |b| {
                    b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'
                })
            })?;
            Some(Action::ExtensionUpdate {
                id: id.to_owned(),
                tag: word(&target["tag"], 128)?,
                version: word(&target["version"], 128)?,
                agreed: Some(target["agreed"].clone()).filter(|a| !a.is_null()),
            })
        }
        "group_join" => {
            let id = text.filter(|s| s.len() == 32 && s.bytes().all(lower_hex))?;
            Some(Action::GroupJoin(id.to_owned()))
        }
        "open_game" | "open_job" => {
            let id = text
                .filter(|s| !s.is_empty() && s.len() <= 1024)?
                .to_owned();
            Some(if kind == "open_game" {
                Action::OpenGame(id)
            } else {
                Action::OpenJob(id)
            })
        }
        _ => None,
    }
}

/// `withoutPaths`: a text naming a host path is not shown at all.
pub fn without_paths(text: &str) -> &str {
    if text.to_ascii_lowercase().contains("file://") {
        return "";
    }
    let chars: Vec<char> = text.chars().collect();
    let lead = |at: usize| {
        at == 0
            || chars[at - 1].is_whitespace()
            || matches!(
                chars[at - 1],
                '"' | '\'' | '`' | '(' | '[' | '<' | ',' | ':' | '='
            )
    };
    for (at, c) in chars.iter().enumerate() {
        let next = chars.get(at + 1).copied();
        // A drive, such as `Z:\`.
        if c.is_ascii_alphabetic()
            && next == Some(':')
            && matches!(chars.get(at + 2), Some('\\' | '/'))
            && lead(at)
        {
            return "";
        }
        if *c != '/'
            || !next.is_some_and(|n| n.is_ascii_alphanumeric() || matches!(n, '_' | '.' | '-'))
        {
            continue;
        }
        let start = if at > 0 && chars[at - 1] == '~' {
            at - 1
        } else {
            at
        };
        if lead(start) {
            return "";
        }
    }
    text
}

/// Replaces each `marker` and the word after it.
fn replace_word(text: &str, marker: &str, keep_marker: bool, with: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.to_ascii_lowercase().find(marker) {
        out.push_str(&rest[..at]);
        if keep_marker {
            out.push_str(&rest[at..at + marker.len()]);
        }
        out.push_str(with);
        let word = &rest[at + marker.len()..];
        rest = &word[word.find(char::is_whitespace).unwrap_or(word.len())..];
    }
    out.push_str(rest);
    out
}

/// Bounded display text without links, bearer tokens or control characters (`safeMessage`).
pub fn safe_message(message: &str) -> String {
    if message.contains("PRIVATE KEY-----") {
        return "[private key redacted]".into();
    }
    let text = history::redact_fields(message);
    let text = replace_word(&text, "https://", false, "[link]");
    let text = replace_word(&text, "http://", false, "[link]");
    let text = replace_word(&text, "bearer ", true, "[redacted]");
    let text: String = text
        .chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t' | '\r'))
        .take(1000)
        .collect();
    text.trim().to_owned()
}

/// The entry for a host notification; none without an id or a message, and none for a
/// question, whose entry comes from the question itself (`asks`).
pub fn from_host(n: &Value) -> Option<HostRow> {
    if n["key"].as_str().is_some_and(|key| key.starts_with("ask:")) {
        return None;
    }
    let host_id = n["id"]
        .as_str()
        .filter(|s| !s.is_empty() && s.len() <= 128)?
        .to_owned();
    let title = n["title"].as_str().unwrap_or_default();
    let body = without_paths(n["body"].as_str().unwrap_or_default());
    let action = host_action(&n["action"]);
    let message = if body.is_empty() {
        title.to_owned()
    } else if matches!(action, Some(Action::GroupJoin(_))) {
        body.to_owned()
    } else {
        format!("{title}: {body}")
    };
    let message = safe_message(&message);
    if message.is_empty() {
        return None;
    }
    let severity = match n["severity"].as_str() {
        Some("warning") => Severity::Warning,
        Some("error") => Severity::Error,
        _ => Severity::Info,
    };
    let count = n["count"]
        .as_u64()
        .filter(|c| *c > 0)
        .map_or(1, |c| c.min(u64::from(u32::MAX)) as u32);
    Some(HostRow {
        host_id,
        message,
        kind: if n["kind"] == "needs_owner" {
            Kind::NeedsOwner
        } else {
            Kind::Event
        },
        severity,
        count,
        action,
        about: n["key"].as_str().and_then(about),
    })
}

/// What the host's key says a notification is about.
fn about(key: &str) -> Option<About> {
    if key.starts_with("stream.") {
        return Some(About::Device);
    }
    let id = key.strip_prefix("extension-update:")?;
    Some(About::Extension(id.to_owned()))
}

/// The action's button text (`actionLabel`). A question has its answers instead
/// (`asks::buttons`).
pub fn action_label(language: Language, action: &Action) -> String {
    let key = match action {
        Action::Ask(_) | Action::GroupJoin(_) => "ask.open",
        Action::AppUpdate(update) if update.in_place => "notif.update",
        Action::ExtensionUpdate { agreed: None, .. } => "ask.open",
        Action::ExtensionUpdate { .. } | Action::AppUpdate(_) => "common.download",
        Action::JoinControllers { .. } => "notif.joinController",
        Action::TryController { kind, .. } => {
            let name = match kind.as_str() {
                "xbox_360" => "Xbox 360",
                "dualsense" => "DualSense",
                _ => "Xbox",
            };
            return t_with(language, "notif.tryController", &[("name", name)]);
        }
        Action::OpenGame(_) => "notif.openGame",
        Action::OpenJob(_) => "notif.viewDownloads",
    };
    t(language, key)
}

/// A question or a request to join: its toast and card have the answers.
pub fn is_question(item: &Toast) -> bool {
    matches!(item.action, Some(Action::Ask(_) | Action::GroupJoin(_)))
}

/// The list: questions, the other needs-you entries, then events, each newest first
/// (`listOrder`).
pub fn list_order(items: &[Toast]) -> Vec<&Toast> {
    let mut order: Vec<&Toast> = items.iter().collect();
    let rank = |t: &Toast| (t.kind == Kind::NeedsOwner, is_question(t));
    order.sort_by(|a, b| rank(b).cmp(&rank(a)).then(b.time.total_cmp(&a.time)));
    order
}

/// One part of the list: Needs you, Today, Yesterday or a date.
#[derive(Debug)]
pub struct Section<'a> {
    pub label: String,
    pub items: Vec<&'a Toast>,
}

/// Days are counted as `play_record::ago` counts them.
fn day_label(language: Language, time: f64, now: f64) -> String {
    let today = (now / 86_400_000.0).floor();
    let day = (time / 86_400_000.0).floor();
    if day >= today {
        t(language, "time.today")
    } else if day >= today - 1.0 {
        t(language, "time.yesterday")
    } else {
        play_record::short_date(language, time / 1000.0, now / 1000.0)
    }
}

/// "Needs you" first, then one section per day, newest first (`groupNotifications`).
pub fn sections(items: &[Toast], now: f64, language: Language) -> Vec<Section<'_>> {
    let mut out: Vec<Section<'_>> = Vec::new();
    for item in list_order(items) {
        let label = if item.kind == Kind::NeedsOwner {
            t(language, "notif.needsYou")
        } else {
            day_label(language, item.time, now)
        };
        match out.last_mut() {
            Some(last) if last.label == label => last.items.push(item),
            _ => out.push(Section {
                label,
                items: vec![item],
            }),
        }
    }
    out
}

/// "title: body" as the title and one detail line (`splitMessage`).
pub fn split_message(message: &str) -> (&str, &str) {
    match message.find(": ") {
        Some(at) if at > 0 => (&message[..at], message[at + 2..].trim()),
        _ => (message, ""),
    }
}

/// What a notification is about, from what it opens (`notificationCategory`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Category {
    Game,
    Download,
    Device,
    Emulator,
    Alert,
    Info,
}

pub fn category(item: &Toast) -> Category {
    match &item.action {
        Some(Action::Ask(card)) if card.game.is_some() => Category::Game,
        Some(Action::Ask(_) | Action::GroupJoin(_) | Action::JoinControllers { .. }) => {
            Category::Device
        }
        Some(Action::OpenJob(_)) => Category::Download,
        Some(Action::ExtensionUpdate { .. }) => Category::Emulator,
        Some(Action::OpenGame(_)) => Category::Game,
        _ if item.about.is_some() => match item.about {
            Some(About::Device) => Category::Device,
            Some(About::Extension(_)) => Category::Emulator,
            _ => Category::Game,
        },
        _ if item.severity == Severity::Info => Category::Info,
        _ => Category::Alert,
    }
}

pub fn category_label(language: Language, category: Category) -> String {
    match category {
        Category::Game => t(language, "notif.game"),
        Category::Download => t(language, "nav.downloads"),
        Category::Device => t(language, "nav.devices"),
        Category::Emulator => t(language, "category.extensions"),
        Category::Alert | Category::Info => "MyGS".into(),
    }
}

/// The card's picture without a cover (`NotificationIcon`): a warning or an error keeps
/// its own sign, else what it is about.
pub fn icon_name(item: &Toast) -> &'static str {
    match item.severity {
        Severity::Error => "alert-circle",
        Severity::Warning => "alert-triangle",
        Severity::Info => match category(item) {
            Category::Info if item.kind == Kind::NeedsOwner => "bell-ring",
            Category::Info => "info",
            Category::Game => "gamepad-2",
            Category::Download => "download",
            Category::Device => "monitor-smartphone",
            Category::Emulator => "package",
            Category::Alert => "alert-triangle",
        },
    }
}

/// Neighbours with the same non-empty key become one stack; the order never changes.
pub fn bundle<T>(items: Vec<T>, key_of: impl Fn(&T) -> String) -> Vec<Vec<T>> {
    let mut out: Vec<(String, Vec<T>)> = Vec::new();
    for item in items {
        let key = key_of(&item);
        match out.last_mut() {
            Some((last, list)) if !key.is_empty() && *last == key => list.push(item),
            _ => out.push((key, vec![item])),
        }
    }
    out.into_iter().map(|(_, list)| list).collect()
}

/// Where focus is in the panel: row -1 is Clear all; columns are the item (0), its action
/// (1) and Dismiss (2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pos {
    pub row: i32,
    pub col: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RowShape {
    pub action: bool,
    pub dismiss: bool,
}

fn columns(row: RowShape) -> Vec<u8> {
    let mut cols = vec![0];
    if row.action {
        cols.push(1);
    }
    if row.dismiss {
        cols.push(2);
    }
    cols
}

/// `panelMove`: Up and Down change item and keep the column where the next item has it;
/// Left and Right step through the item's own controls. None means stay.
pub fn panel_move(
    direction: Direction,
    pos: Pos,
    rows: &[RowShape],
    has_clear: bool,
) -> Option<Pos> {
    if pos.row < 0 {
        return (direction == Direction::Down && !rows.is_empty())
            .then_some(Pos { row: 0, col: 0 });
    }
    let own = columns(*rows.get(pos.row as usize)?);
    match direction {
        Direction::Right => own
            .into_iter()
            .find(|c| *c > pos.col)
            .map(|col| Pos { row: pos.row, col }),
        Direction::Left => own
            .into_iter()
            .rev()
            .find(|c| *c < pos.col)
            .map(|col| Pos { row: pos.row, col }),
        Direction::Up | Direction::Down => {
            let row = pos.row + if direction == Direction::Up { -1 } else { 1 };
            if row < 0 {
                return has_clear.then_some(Pos { row: -1, col: 0 });
            }
            let next = *rows.get(row as usize)?;
            let col = columns(next)
                .into_iter()
                .rev()
                .find(|c| *c <= pos.col)
                .unwrap_or(0);
            Some(Pos { row, col })
        }
    }
}

/// What a reply is for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Then {
    Listed,
    Requested(u64),
    Pending,
    /// Presented, Dismiss: nothing waits on the answer.
    Done,
    /// An action's call: a failure is said in a banner.
    Acted,
    Tried(String),
    /// `controllers.join`: a refusal is said in a banner.
    Joined,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Request {
    pub op: &'static str,
    pub payload: Value,
    pub then: Then,
}

fn request(op: &'static str, payload: Value, then: Then) -> Request {
    Request { op, payload, then }
}

/// `notifications.list`: what the host resolved leaves the list.
pub fn list() -> Request {
    request("notifications.list", json!({}), Then::Listed)
}

/// The host-notification poll (`pollHostNotifications`): one at a time.
#[derive(Debug, Default)]
pub struct Notices {
    polling: bool,
    pub local_running: bool,
    pub receiver_running: bool,
    pub monitor: Option<u64>,
    pub activity_revision: u64,
    pub leaving: bool,
    pub outside_pressed: bool,
    pub panel_generation: u64,
    pub history: Option<history::History>,
    pub request_generation: u64,
    pub requested_list: Option<u64>,
    /// Away from the window and not playing (the Tauri app's `desktopNotices`): pending
    /// notifications go to the desktop too. The app sets it before each reply.
    pub desktop: bool,
}

impl Notices {
    pub fn restore(&mut self, banners: &mut Banners) {
        use mygs_library::{home, layout};
        if let Ok(config) = home::get().config() {
            let root = config.join(layout::DESKTOP_CONFIG);
            match history::History::open(&root, banners) {
                Ok(h) => self.history = Some(h),
                Err(e) => mygs_library::log::line(
                    "native",
                    &format!("notification history unavailable: {}", e.kind()),
                ),
            }
        }
    }
    /// Every poll reads the list and the notifications the host held back.
    pub fn poll(&mut self) -> Vec<Request> {
        if self.polling {
            return Vec::new();
        }
        self.polling = true;
        vec![
            list(),
            request("notifications.pending", json!({}), Then::Pending),
        ]
    }

    /// A reply; returns the calls it leads to (`notifications.presented`).
    pub fn reply(
        &mut self,
        then: Then,
        result: Result<Value, Value>,
        banners: &mut Banners,
        wall: f64,
        now: Duration,
        playing: bool,
    ) -> Vec<Request> {
        let list = |reply: &Value| {
            reply["notifications"]
                .as_array()
                .cloned()
                .unwrap_or_default()
        };
        match (then, result) {
            (Then::Listed, Ok(reply)) => banners.sync_host(&list(&reply), wall, now, playing),
            (Then::Pending, result) => {
                self.polling = false;
                let pending = result.map(|r| list(&r)).unwrap_or_default();
                if pending.is_empty() {
                    return Vec::new();
                }
                for n in &pending {
                    banners.add_host(n, true, wall, now, playing);
                }
                let ids: Vec<Value> = pending.iter().map(|n| n["id"].clone()).collect();
                let presented = request("notifications.presented", json!({"ids": ids}), Then::Done);
                // Away from the window the desktop shows them too; a failure there loses
                // nothing, they are on the bell (as the Tauri app does).
                if self.desktop {
                    let shown = json!({"notifications": pending});
                    return vec![
                        request("notifications.desktop", shown, Then::Done),
                        presented,
                    ];
                }
                return vec![presented];
            }
            _ => {}
        }
        Vec::new()
    }
}

/// Dismiss (`dismissNotification`): a needs-you entry's toast goes and the entry stays; a
/// host's entry tells the host.
pub fn dismiss(banners: &mut Banners, id: &str, now: Duration, playing: bool) -> Option<Request> {
    let item = banners.items.iter().find(|t| t.id == id)?;
    if item.kind == Kind::NeedsOwner {
        banners.hide(id, now, playing);
        return None;
    }
    let host_id = item.host_id.clone();
    banners.dismiss(id, now, playing);
    host_id.map(|h| request("notifications.dismiss", json!({"id": h}), Then::Done))
}

/// Where an action takes the app.
#[derive(Clone, Debug, PartialEq)]
pub enum Open {
    Nothing,
    Game(String),
    Job(String),
    Devices,
    Downloads,
    AppUpdate(AppUpdateRef),
    /// An installed extension's page, checked again.
    Extension(String),
    /// A question's window.
    Ask(crate::state::asks::Id),
    /// The numbers of this request to join.
    Join(String),
}

/// What taking an action does: where to go, the calls, and whether the panel closes first.
#[derive(Debug, PartialEq)]
pub struct Taken {
    pub open: Open,
    pub requests: Vec<Request>,
    pub closes: bool,
}

/// An entry's action (`openNotificationAction`), or `action` in its place. Taking an
/// event's action dismisses it; needs-you entries and emulator updates leave when the host
/// resolves them.
pub fn take_action(
    banners: &mut Banners,
    id: &str,
    action: Option<Action>,
    now: Duration,
    playing: bool,
) -> Taken {
    let Some(item) = banners.items.iter().find(|t| t.id == id).cloned() else {
        return Taken {
            open: Open::Nothing,
            requests: Vec::new(),
            closes: false,
        };
    };
    let Some(action) = action.or(item.action.clone()) else {
        return Taken {
            open: Open::Nothing,
            requests: Vec::new(),
            closes: false,
        };
    };
    if let Action::TryController { game, kind } = &action {
        return Taken {
            open: Open::Nothing,
            closes: false,
            requests: vec![request(
                "controllers.try",
                json!({"game":game,"kind":kind}),
                Then::Tried(id.into()),
            )],
        };
    }
    banners.hide(id, now, playing);
    let mut requests = Vec::new();
    if item.kind == Kind::Event && !matches!(action, Action::ExtensionUpdate { .. }) {
        requests.extend(dismiss(banners, id, now, playing));
    }
    let open = match action {
        Action::OpenGame(target) => Open::Game(target),
        Action::OpenJob(target) => Open::Job(target),
        Action::AppUpdate(target) => Open::AppUpdate(target),
        Action::ExtensionUpdate {
            id, agreed: None, ..
        } => Open::Extension(id),
        Action::ExtensionUpdate {
            id,
            tag,
            agreed: Some(agreed),
            ..
        } => {
            requests.push(request(
                "extensions.install_release",
                json!({"hostId": "local", "id": id, "tag": tag, "agreed": agreed,
                    "confirmRunsAsUser": true}),
                Then::Acted,
            ));
            Open::Downloads
        }
        Action::JoinControllers { host_id, instance } => {
            requests.push(request(
                "controllers.join",
                json!({"hostId": host_id, "instance": instance}),
                Then::Joined,
            ));
            Open::Devices
        }
        Action::Ask(card) => Open::Ask(card.id),
        Action::GroupJoin(request) => Open::Join(request),
        Action::TryController { .. } => Open::Nothing,
    };
    Taken {
        open,
        requests,
        closes: true,
    }
}

#[cfg(test)]
mod tests;
