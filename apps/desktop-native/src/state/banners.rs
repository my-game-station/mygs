//! The notifications and their banners: the list and the banner queue of
//! `lib/notifications.ts`. Newest on top, at most three banners, the rest
//! wait; events leave after 6 s and needs-you after 10 s; nothing banners while a game is
//! played; banners never take focus. Host notifications are read by `state/notices.rs`.
use crate::state::app_update::AppUpdateRef;
use crate::state::notices;
use serde_json::Value;
use std::collections::HashMap;
use std::time::Duration;

pub const MAX_BANNERS: usize = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Event,
    NeedsOwner,
}

impl Kind {
    pub fn timeout(self) -> Duration {
        match self {
            Kind::Event => Duration::from_millis(6000),
            Kind::NeedsOwner => Duration::from_millis(10000),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Severity {
    Info,
    Warning,
    Error,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    /// A host's question.
    Ask(crate::state::asks::Card),
    AppUpdate(AppUpdateRef),
    OpenGame(String),
    OpenJob(String),
    /// A device asks to join (or an invite arrived): its request id.
    GroupJoin(String),
    ExtensionUpdate {
        id: String,
        tag: String,
        version: String,
        /// The host's word for exactly this release; without it the extension's page opens.
        agreed: Option<serde_json::Value>,
    },
    JoinControllers {
        host_id: String,
        instance: String,
    },
    TryController {
        game: String,
        kind: String,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Toast {
    pub id: String,
    pub message: String,
    pub kind: Kind,
    pub severity: Severity,
    /// Repeats merged into this entry.
    pub count: u32,
    pub action: Option<Action>,
    /// When it happened, in ms since the epoch (the list's day sections).
    pub time: f64,
    /// The host notification this entry shows; local events have none.
    pub host_id: Option<String>,
    /// What it is about where its action does not say it: its picture.
    pub about: Option<About>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum About {
    /// A library game by its id, or its store's (`steam:620`).
    Game(String),
    Extension(String),
    Device,
}

impl Toast {
    /// It follows its question (`sync_asks`), not the host's notification.
    pub fn is_ask(&self) -> bool {
        matches!(self.action, Some(Action::Ask(_)))
    }
}

/// Now, in ms since the epoch.
pub fn wall_ms() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64() * 1000.0)
}

#[derive(Debug, Default)]
pub struct Banners {
    /// Every entry, newest first, bounded.
    pub items: Vec<Toast>,
    /// Shown banners, newest first, each with the time it leaves.
    shown: Vec<(String, Duration)>,
    /// Waiting for a free place, oldest first.
    waiting: Vec<String>,
    sequence: u64,
}

impl Banners {
    pub(super) fn restore(&mut self, items: Vec<Toast>) {
        self.sequence = items
            .iter()
            .filter_map(|t| t.id.strip_prefix("local-")?.parse::<u64>().ok())
            .max()
            .unwrap_or(0);
        self.items = items;
    }
    /// The shown banners, newest first.
    pub fn visible(&self) -> Vec<&Toast> {
        self.shown
            .iter()
            .filter_map(|(id, _)| self.items.iter().find(|t| &t.id == id))
            .collect()
    }

    pub fn ids(&self) -> (Vec<&str>, Vec<&str>) {
        (
            self.shown.iter().map(|(id, _)| id.as_str()).collect(),
            self.waiting.iter().map(String::as_str).collect(),
        )
    }

    /// A local event. A repeat merges into its entry and does not banner again.
    pub fn add(
        &mut self,
        message: &str,
        severity: Severity,
        action: Option<Action>,
        now: Duration,
        playing: bool,
    ) -> Option<String> {
        let message = message.trim();
        if message.is_empty() {
            return None;
        }
        if let Some(at) = self
            .items
            .iter()
            .position(|t| t.host_id.is_none() && t.message == message && t.severity == severity)
        {
            let mut known = self.items.remove(at);
            known.count = known.count.saturating_add(1);
            known.time = wall_ms();
            if action.is_some() {
                known.action = action;
            }
            let id = known.id.clone();
            self.items.insert(0, known);
            return Some(id);
        }
        self.sequence = self.sequence.wrapping_add(1);
        let id = format!("local-{}", self.sequence);
        self.insert(
            Toast {
                id: id.clone(),
                message: message.to_owned(),
                kind: Kind::Event,
                severity,
                count: 1,
                action,
                time: wall_ms(),
                host_id: None,
                about: None,
            },
            now,
            playing,
        );
        self.present(&id, now, playing);
        Some(id)
    }

    /// Says what the entry `id` is about.
    pub fn about(&mut self, id: &str, about: About) {
        if let Some(item) = self.items.iter_mut().find(|t| t.id == id) {
            item.about = Some(about);
        }
    }

    /// Newest first, a hundred at most.
    fn insert(&mut self, toast: Toast, now: Duration, playing: bool) {
        self.items.insert(0, toast);
        for old in self.items.split_off(self.items.len().min(100)) {
            self.hide(&old.id, now, playing);
        }
    }

    /// A host notification (`addHost`). A repeat merges on the host, so only its text, count
    /// and look change here. Returns the entry's id when it is new.
    pub fn add_host(
        &mut self,
        n: &Value,
        banner: bool,
        wall: f64,
        now: Duration,
        playing: bool,
    ) -> Option<String> {
        let row = notices::from_host(n)?;
        if let Some(known) = self
            .items
            .iter_mut()
            .find(|t| t.host_id.as_deref() == Some(row.host_id.as_str()))
        {
            known.message = row.message;
            known.kind = row.kind;
            known.severity = row.severity;
            known.count = row.count;
            known.action = row.action;
            known.about = row.about;
            return None;
        }
        let id = format!("host-{}", row.host_id);
        self.insert(
            Toast {
                id: id.clone(),
                message: row.message,
                kind: row.kind,
                severity: row.severity,
                count: row.count,
                action: row.action,
                time: wall,
                host_id: Some(row.host_id),
                about: row.about,
            },
            now,
            playing,
        );
        if banner {
            self.present(&id, now, playing);
        }
        Some(id)
    }

    /// Reconciles with the host's list (`syncHost`): what the host resolved leaves; a
    /// needs-you entry, an emulator update or an invitation also leaves once
    /// the host no longer lists it; an event the host forgot stays as history. A needs-you
    /// notification the desktop already showed joins the list without a banner.
    pub fn sync_host(&mut self, list: &[Value], wall: f64, now: Duration, playing: bool) {
        let by_id: HashMap<&str, &Value> = list
            .iter()
            .filter_map(|n| Some((n["id"].as_str()?, n)))
            .collect();
        let resolved = |n: &Value| n["resolved"].as_bool() == Some(true);
        let gone: Vec<String> = self
            .items
            .iter()
            .filter(|t| {
                let Some(host_id) = t.host_id.as_ref().filter(|_| !t.is_ask()) else {
                    return false;
                };
                match by_id.get(host_id.as_str()) {
                    Some(n) => resolved(n),
                    None => {
                        t.kind == Kind::NeedsOwner
                            || matches!(
                                t.action,
                                Some(
                                    Action::ExtensionUpdate { .. } | Action::JoinControllers { .. }
                                )
                            )
                    }
                }
            })
            .map(|t| t.id.clone())
            .collect();
        for id in gone {
            self.items.retain(|t| t.id != id);
            self.hide(&id, now, playing);
        }
        for n in list {
            let known = self
                .items
                .iter()
                .any(|t| t.host_id.as_deref() == n["id"].as_str());
            let shown = n["kind"] == "needs_owner" && n["presented"].as_bool() == Some(true);
            if !resolved(n) && (known || shown) {
                self.add_host(n, false, wall, now, playing);
            }
        }
    }

    /// The questions' entries: each follows its question, and one that is over leaves.
    pub fn sync_asks(&mut self, asks: Vec<Toast>, now: Duration, playing: bool) {
        let over: Vec<String> = self
            .items
            .iter()
            .filter(|t| t.is_ask() && asks.iter().all(|a| a.id != t.id))
            .map(|t| t.id.clone())
            .collect();
        self.items.retain(|t| !over.contains(&t.id));
        for id in over {
            self.hide(&id, now, playing);
        }
        // Newest first, as they come: the oldest goes in first.
        for ask in asks.into_iter().rev() {
            match self.items.iter_mut().find(|t| t.id == ask.id) {
                Some(known) => *known = ask,
                None => self.insert(ask, now, playing),
            }
        }
    }

    /// Clear all: every entry but the needs-you ones.
    pub fn clear(&mut self, now: Duration, playing: bool) {
        let events: Vec<String> = self
            .items
            .iter()
            .filter(|t| t.kind != Kind::NeedsOwner)
            .map(|t| t.id.clone())
            .collect();
        self.items.retain(|t| t.kind == Kind::NeedsOwner);
        for id in events {
            self.hide(&id, now, playing);
        }
    }

    /// The entries that wait for the owner (the bell's count).
    pub fn needs_you(&self) -> usize {
        self.items
            .iter()
            .filter(|t| t.kind == Kind::NeedsOwner)
            .count()
    }

    pub fn present(&mut self, id: &str, now: Duration, playing: bool) {
        let known = |list: &[String]| list.iter().any(|w| w == id);
        if playing || self.shown.iter().any(|(s, _)| s == id) || known(&self.waiting) {
            return;
        }
        if self.shown.len() < MAX_BANNERS {
            self.show(id, now);
        } else {
            self.waiting.push(id.to_owned());
        }
    }

    fn show(&mut self, id: &str, now: Duration) {
        if let Some(item) = self.items.iter().find(|t| t.id == id) {
            self.shown
                .insert(0, (id.to_owned(), now + item.kind.timeout()));
        }
    }

    fn fill(&mut self, now: Duration, playing: bool) {
        while self.shown.len() < MAX_BANNERS && !self.waiting.is_empty() && !playing {
            let next = self.waiting.remove(0);
            self.show(&next, now);
        }
    }

    pub fn hide(&mut self, id: &str, now: Duration, playing: bool) {
        self.shown.retain(|(s, _)| s != id);
        self.waiting.retain(|w| w != id);
        self.fill(now, playing);
    }

    /// Dismiss: the entry and its banner go. A needs-you entry stays until it is resolved.
    pub fn dismiss(&mut self, id: &str, now: Duration, playing: bool) {
        if self
            .items
            .iter()
            .any(|t| t.id == id && t.kind == Kind::NeedsOwner)
        {
            return;
        }
        self.items.retain(|t| t.id != id);
        self.hide(id, now, playing);
    }

    /// A game started: banners leave and nothing waits for them.
    pub fn hide_all(&mut self) {
        self.shown.clear();
        self.waiting.clear();
    }

    /// Banners whose time ran out leave; waiting ones take their place.
    pub fn tick(&mut self, now: Duration, playing: bool) {
        let before = self.shown.len();
        self.shown.retain(|(_, until)| *until > now);
        if self.shown.len() != before {
            self.fill(now, playing);
        }
    }

    /// True while a banner is up or waiting, so the app runs its timer only then.
    pub fn active(&self) -> bool {
        !self.shown.is_empty() || !self.waiting.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const T0: Duration = Duration::ZERO;

    fn add(banners: &mut Banners, message: &str, now: Duration) -> String {
        banners
            .add(message, Severity::Info, None, now, false)
            .unwrap()
    }

    #[test]
    fn banners_queue_newest_on_top_at_most_three_and_the_rest_wait() {
        let mut banners = Banners::default();
        let ids: Vec<String> = ["A", "B", "C", "D", "E"]
            .iter()
            .map(|m| add(&mut banners, m, T0))
            .collect();
        let (shown, waiting) = banners.ids();
        assert_eq!(shown, [&ids[2], &ids[1], &ids[0]]);
        assert_eq!(waiting, [&ids[3], &ids[4]]);
        assert_eq!(banners.visible()[0].message, "C");
    }

    #[test]
    fn events_time_out_after_six_seconds_then_waiting_ones_enter() {
        let mut banners = Banners::default();
        let ids: Vec<String> = ["A", "B", "C", "D"]
            .iter()
            .map(|m| add(&mut banners, m, T0))
            .collect();
        banners.tick(Duration::from_millis(5999), false);
        assert_eq!(banners.ids().0.len(), 3);
        banners.tick(Duration::from_millis(6000), false);
        assert_eq!(banners.ids().0, [&ids[3]]);
        banners.tick(Duration::from_millis(12000), false);
        assert!(!banners.active());
        assert_eq!(banners.items.len(), 4, "the list keeps every entry");
        assert_eq!(Kind::NeedsOwner.timeout(), Duration::from_millis(10000));
    }

    #[test]
    fn nothing_banners_while_a_game_is_played() {
        let mut banners = Banners::default();
        add(&mut banners, "Before", T0);
        banners.hide_all();
        banners.add("During", Severity::Info, None, T0, true);
        assert!(!banners.active());
        assert_eq!(banners.items.len(), 2);
    }

    #[test]
    fn repeats_merge_with_a_count_and_raise_no_second_banner() {
        let mut banners = Banners::default();
        let a = add(&mut banners, "Same", T0);
        banners.hide(&a, T0, false);
        assert_eq!(add(&mut banners, "Same", T0), a);
        assert_eq!(banners.items[0].count, 2);
        assert!(!banners.active());
        assert_eq!(banners.add("  ", Severity::Info, None, T0, false), None);
    }

    #[test]
    fn dismiss_removes_the_entry_and_lets_a_waiting_one_in() {
        let mut banners = Banners::default();
        let ids: Vec<String> = ["A", "B", "C", "D"]
            .iter()
            .map(|m| add(&mut banners, m, T0))
            .collect();
        banners.dismiss(&ids[2], T0, false);
        assert_eq!(banners.ids().0, [&ids[3], &ids[1], &ids[0]]);
        assert!(banners.items.iter().all(|t| t.id != ids[2]));
    }

    #[test]
    fn history_is_bounded_to_a_hundred() {
        let mut banners = Banners::default();
        for n in 0..105 {
            add(&mut banners, &format!("n{n}"), T0);
        }
        assert_eq!(banners.items.len(), 100);
        assert_eq!(banners.ids().0.len(), 3);
    }
}
