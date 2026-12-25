//! Host notification store. One JSON file; repeats of an
//! unresolved key merge into one entry with a count; nothing is presented while a game is
//! played. Title and body are redacted before they are stored.
use crate::operations::jobs;
use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
    sync::Mutex,
    time::{SystemTime, UNIX_EPOCH},
};

const RESOLVED_CAP: usize = 100;
// Saves keep the file within 64 KiB by dropping the oldest resolved items, then the oldest
// events. Reads accept more, so a file written before that bound still opens.
const FILE_MAX: usize = 64 * 1024;
const READ_MAX: u64 = 1024 * 1024;
const TITLE_MAX: usize = 80;
const BODY_MAX: usize = 240;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Event,
    NeedsOwner,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Info,
    Warning,
    Error,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Action {
    pub kind: String,
    /// What the action opens: an id, or an object (`extension_update`: `{id, tag, version}`).
    pub target: serde_json::Value,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Notification {
    pub id: String,
    pub key: String,
    pub kind: Kind,
    pub severity: Severity,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    pub title: String,
    pub body: String,
    pub action: Option<Action>,
    /// Unix milliseconds.
    pub created: u64,
    pub updated: u64,
    pub count: u32,
    pub resolved: bool,
    pub presented: bool,
    /// Dismissed by the owner, not resolved by what it was about: a producer that reposts
    /// while its condition lasts (a controller invitation) checks this, not `is_open`.
    #[serde(default)]
    pub dismissed: bool,
}

#[derive(Serialize, Deserialize)]
struct File {
    version: u32,
    /// Creation order, oldest first.
    items: Vec<Notification>,
}

pub struct Notifications {
    path: PathBuf,
    items: Mutex<Vec<Notification>>,
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

fn clean(text: &str, max: usize) -> String {
    mygs_library::log::redact(text).chars().take(max).collect()
}

impl Notifications {
    pub fn open(path: &Path) -> Result<Self> {
        let items = match jobs::read_bounded(path, READ_MAX)? {
            Some(value) => serde_json::from_value::<File>(value)?.items,
            None => vec![],
        };
        Ok(Self {
            path: path.to_path_buf(),
            items: Mutex::new(items),
        })
    }

    fn save(&self, items: &mut Vec<Notification>) {
        // A failed write keeps the in-memory state; the next change retries it.
        let _ = self.try_save(items);
    }

    fn try_save(&self, items: &mut Vec<Notification>) -> Result<()> {
        let mut resolved = items.iter().filter(|n| n.resolved).count();
        items.retain(|n| {
            if n.resolved && resolved > RESOLVED_CAP {
                resolved -= 1;
                return false;
            }
            true
        });
        loop {
            let bytes = serde_json::to_vec(&File {
                version: 1,
                items: items.clone(),
            })?;
            // Items needing the owner are never dropped.
            let oldest = items
                .iter()
                .position(|n| n.resolved)
                .or_else(|| items.iter().position(|n| n.kind == Kind::Event));
            match oldest {
                Some(index) if bytes.len() > FILE_MAX => {
                    items.remove(index);
                }
                _ => return jobs::persist_bytes(&self.path, &bytes),
            }
        }
    }

    /// Adds a notification, or merges into the unresolved one with the same key (count + 1, newer
    /// time and text). A merge keeps `presented`, so a repeating failure does not banner again.
    pub fn post(
        &self,
        key: &str,
        kind: Kind,
        severity: Severity,
        title: &str,
        body: &str,
        action: Option<Action>,
    ) -> Notification {
        self.post_categorized(key, None, (kind, severity), title, body, action)
    }

    pub(super) fn post_categorized(
        &self,
        key: &str,
        category: Option<&str>,
        (kind, severity): (Kind, Severity),
        title: &str,
        body: &str,
        action: Option<Action>,
    ) -> Notification {
        // Extension labels can be as long as a legacy title before the outcome is appended.
        let title_max = TITLE_MAX + category.map_or(0, |_| " finished".len());
        let (title, body) = (clean(title, title_max), clean(body, BODY_MAX));
        let category = category.map(str::to_owned);
        let mut items = jobs::lock(&self.items);
        let time = now();
        let result = if let Some(n) = items.iter_mut().find(|n| !n.resolved && n.key == key) {
            n.count = n.count.saturating_add(1);
            n.updated = time.max(n.updated);
            (n.kind, n.severity, n.title, n.body, n.action) = (kind, severity, title, body, action);
            n.category = category;
            n.clone()
        } else {
            let n = Notification {
                id: uuid::Uuid::new_v4().to_string(),
                key: key.to_string(),
                kind,
                severity,
                category,
                title,
                body,
                action,
                created: time,
                updated: time,
                count: 1,
                resolved: false,
                presented: false,
                dismissed: false,
            };
            items.push(n.clone());
            n
        };
        self.save(&mut items);
        result
    }

    /// Inserts once per key, ever: a repeat, a dismissed event or a replay after a crash adds
    /// nothing. Returns whether this call inserted it, or the persist error (nothing is kept
    /// in memory then, so a retry inserts it). A key older than the resolved cap
    /// is forgotten with its entry.
    pub fn post_once(
        &self,
        key: &str,
        kind: Kind,
        severity: Severity,
        title: &str,
        body: &str,
    ) -> Result<bool> {
        let mut items = jobs::lock(&self.items);
        if items.iter().any(|n| n.key == key) {
            return Ok(false);
        }
        let time = now();
        let id = uuid::Uuid::new_v4().to_string();
        items.push(Notification {
            id: id.clone(),
            key: key.to_string(),
            kind,
            severity,
            category: None,
            title: clean(title, TITLE_MAX),
            body: clean(body, BODY_MAX),
            action: None,
            created: time,
            updated: time,
            count: 1,
            resolved: false,
            presented: false,
            dismissed: false,
        });
        if let Err(error) = self.try_save(&mut items) {
            items.retain(|n| n.id != id);
            return Err(error);
        }
        Ok(true)
    }

    /// Resolves the unresolved notification with this key, if any.
    pub fn resolve_key(&self, key: &str) -> bool {
        self.finish(|n| n.key == key)
    }

    /// Resolves the unresolved notification with this key, replacing its body first (the
    /// outcome, for example "Approved on Pixel 8").
    pub fn resolve_key_with_body(&self, key: &str, body: &str) -> bool {
        let body = clean(body, BODY_MAX);
        let mut items = jobs::lock(&self.items);
        let mut changed = false;
        for n in items.iter_mut().filter(|n| !n.resolved && n.key == key) {
            n.body = body.clone();
            n.resolved = true;
            n.updated = now().max(n.updated);
            changed = true;
        }
        if changed {
            self.save(&mut items);
        }
        changed
    }

    /// Takes `agreed` out of the unresolved update notification for `tag`. It stays as posted
    /// otherwise: no new time, count or banner.
    pub fn forget_agreed(&self, key: &str, tag: &str) {
        let mut items = jobs::lock(&self.items);
        let found = items.iter_mut().find(|n| !n.resolved && n.key == key);
        let target = found.and_then(|n| n.action.as_mut()).map(|a| &mut a.target);
        if let Some(target) = target.filter(|t| t["tag"] == tag) {
            target["agreed"] = serde_json::Value::Null;
            self.save(&mut items);
        }
    }

    /// Whether an unresolved notification with this key exists.
    pub fn is_open(&self, key: &str) -> bool {
        jobs::lock(&self.items)
            .iter()
            .any(|n| !n.resolved && n.key == key)
    }

    /// Whether the owner dismissed a notification with this key.
    pub fn dismissed(&self, key: &str) -> bool {
        jobs::lock(&self.items)
            .iter()
            .any(|n| n.dismissed && n.key == key)
    }

    /// Resolves every unresolved notification whose key starts with `prefix` and is not in
    /// `keep`. Returns how many were resolved.
    pub fn resolve_stale(&self, prefix: &str, keep: &[String]) -> usize {
        let mut items = jobs::lock(&self.items);
        let mut resolved = 0;
        for n in items
            .iter_mut()
            .filter(|n| !n.resolved && n.key.starts_with(prefix) && !keep.contains(&n.key))
        {
            n.resolved = true;
            resolved += 1;
        }
        if resolved > 0 {
            self.save(&mut items);
        }
        resolved
    }

    /// Resolves by id. Unknown or already resolved ids return false.
    pub fn resolve(&self, id: &str) -> bool {
        self.finish(|n| n.id == id)
    }

    /// Dismisses an event. Needs-owner items can only be resolved.
    pub fn dismiss(&self, id: &str) -> Result<()> {
        let mut items = jobs::lock(&self.items);
        match items.iter_mut().find(|n| n.id == id) {
            None => bail!("Unknown notification"),
            Some(n) if n.kind == Kind::NeedsOwner => {
                bail!("Needs-owner notifications cannot be dismissed")
            }
            Some(n) => (n.resolved, n.dismissed) = (true, true),
        }
        self.save(&mut items);
        Ok(())
    }

    fn finish(&self, matches: impl Fn(&Notification) -> bool) -> bool {
        let mut items = jobs::lock(&self.items);
        let mut changed = false;
        for n in items.iter_mut().filter(|n| !n.resolved && matches(n)) {
            n.resolved = true;
            changed = true;
        }
        if changed {
            self.save(&mut items);
        }
        changed
    }

    /// Unresolved, unpresented notifications in creation order; none while a game is played.
    /// Stream notices are the exception: they tell whoever sits at the host about a stream.
    pub fn pending_presentation(&self, gaming: bool) -> Vec<Notification> {
        let items = jobs::lock(&self.items);
        items
            .iter()
            .filter(|n| !n.resolved && !n.presented)
            .filter(|n| !gaming || n.key.starts_with(super::stream_hooks::NOTICE_PREFIX))
            .cloned()
            .collect()
    }

    pub fn mark_presented(&self, ids: &[String]) {
        let mut items = jobs::lock(&self.items);
        let mut changed = false;
        for n in items
            .iter_mut()
            .filter(|n| !n.presented && ids.contains(&n.id))
        {
            n.presented = true;
            changed = true;
        }
        if changed {
            self.save(&mut items);
        }
    }

    /// Newest first (by last update; ties keep the later-created first).
    pub fn list(&self) -> Vec<Notification> {
        let mut all: Vec<_> = jobs::lock(&self.items).iter().rev().cloned().collect();
        all.sort_by_key(|n| std::cmp::Reverse(n.updated));
        all
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> (tempfile::TempDir, Notifications) {
        let dir = tempfile::tempdir().unwrap();
        let store = Notifications::open(&dir.path().join("mygs/notifications.json")).unwrap();
        (dir, store)
    }

    fn post(s: &Notifications, key: &str, kind: Kind, body: &str) -> Notification {
        s.post(key, kind, Severity::Error, "Title", body, None)
    }

    #[test]
    fn the_file_stays_within_its_bound_and_keeps_items_needing_the_owner() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mygs/notifications.json");
        let s = Notifications::open(&path).unwrap();
        let (title, body) = ("\u{e9}".repeat(TITLE_MAX), "\u{4e2d}".repeat(BODY_MAX));
        for n in 0..3 {
            s.post(
                &format!("owner:{n}"),
                Kind::NeedsOwner,
                Severity::Error,
                &title,
                &body,
                None,
            );
        }
        for n in 0..RESOLVED_CAP {
            s.post(
                &format!("done:{n}"),
                Kind::Event,
                Severity::Info,
                &title,
                &body,
                None,
            );
            assert!(s.resolve_key(&format!("done:{n}")));
        }
        for n in 0..150 {
            s.post(
                &format!("open:{n}"),
                Kind::Event,
                Severity::Info,
                &title,
                &body,
                None,
            );
        }
        assert!(std::fs::metadata(&path).unwrap().len() <= FILE_MAX as u64);
        let reopened = Notifications::open(&path).unwrap().list();
        assert_eq!(
            reopened
                .iter()
                .filter(|n| n.kind == Kind::NeedsOwner)
                .count(),
            3
        );
        assert!(reopened.iter().any(|n| n.key == "open:149"));
    }

    #[test]
    fn post_once_reports_a_failed_write_and_retries() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mygs/notifications.json");
        let s = Notifications::open(&path).unwrap();
        std::fs::write(dir.path().join("mygs"), b"").unwrap();
        let once = || s.post_once("k", Kind::Event, Severity::Info, "T", "");
        assert!(once().is_err());
        assert!(s.list().is_empty());
        std::fs::remove_file(dir.path().join("mygs")).unwrap();
        assert!(once().unwrap());
        assert!(!once().unwrap());
        assert_eq!(s.list().len(), 1);
    }

    #[test]
    fn repeats_of_a_key_merge_with_a_count() {
        let (_d, s) = store();
        let first = post(&s, "job:1", Kind::Event, "first");
        let second = post(&s, "job:1", Kind::Event, "second");
        assert_eq!(first.id, second.id);
        assert_eq!((second.count, second.body.as_str()), (2, "second"));
        assert!(second.updated >= first.created);
        assert_eq!(s.list().len(), 1);
        post(&s, "job:2", Kind::Event, "other");
        assert_eq!(s.list().len(), 2);
        // Once resolved, the same key starts a new entry.
        assert!(s.resolve_key("job:1"));
        let again = post(&s, "job:1", Kind::Event, "third");
        assert_ne!(again.id, first.id);
        assert_eq!(again.count, 1);
    }

    #[test]
    fn nothing_is_presented_while_gaming_and_all_wait_until_it_ends() {
        let (_d, s) = store();
        let a = post(&s, "a", Kind::Event, "a");
        let b = post(&s, "b", Kind::NeedsOwner, "b");
        assert!(s.pending_presentation(true).is_empty());
        let pending = s.pending_presentation(false);
        assert_eq!(
            pending.iter().map(|n| n.id.as_str()).collect::<Vec<_>>(),
            [a.id.as_str(), b.id.as_str()]
        );
        s.mark_presented(std::slice::from_ref(&a.id));
        assert_eq!(s.pending_presentation(false).len(), 1);
        s.mark_presented(std::slice::from_ref(&b.id));
        assert!(s.pending_presentation(false).is_empty());
        // Presented items stay in the list.
        assert_eq!(s.list().len(), 2);
    }

    #[test]
    fn a_stream_notice_is_presented_while_the_streamed_game_runs() {
        let (_d, s) = store();
        post(&s, "job:1", Kind::Event, "a");
        let notice = post(
            &s,
            "stream.started",
            Kind::Event,
            "Stream started on Pixel 8",
        );
        let pending = s.pending_presentation(true);
        assert_eq!(
            pending.iter().map(|n| n.id.as_str()).collect::<Vec<_>>(),
            [notice.id.as_str()]
        );
    }

    #[test]
    fn needs_owner_stays_until_resolved_and_cannot_be_dismissed() {
        let (_d, s) = store();
        let n = post(&s, "signin", Kind::NeedsOwner, "Sign in");
        assert!(s.dismiss(&n.id).is_err());
        assert!(!s.list()[0].resolved);
        assert!(s.resolve_key("signin"));
        assert!(s.list()[0].resolved);
        assert!(!s.resolve_key("signin"));
        assert!(s.pending_presentation(false).is_empty());
    }

    #[test]
    fn dismiss_resolves_events_only_and_rejects_unknown_ids() {
        let (_d, s) = store();
        let n = post(&s, "done", Kind::Event, "Finished");
        assert!(s.dismiss("missing").is_err());
        s.dismiss(&n.id).unwrap();
        assert!(s.list()[0].resolved);
        assert!(!s.resolve(&n.id));
        assert!(s.dismissed("done"));
        // Resolving is not dismissing.
        post(&s, "other", Kind::Event, "x");
        s.resolve_key("other");
        assert!(!s.dismissed("other"));
    }

    #[test]
    fn state_persists_across_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mygs/notifications.json");
        let s = Notifications::open(&path).unwrap();
        let n = s.post(
            "k",
            Kind::NeedsOwner,
            Severity::Warning,
            "Title",
            "Body",
            Some(Action {
                kind: "open_job".into(),
                target: "job-1".into(),
            }),
        );
        s.mark_presented(std::slice::from_ref(&n.id));
        s.post(
            "k",
            Kind::NeedsOwner,
            Severity::Warning,
            "Title",
            "Body",
            n.action.clone(),
        );
        drop(s);
        let reopened = Notifications::open(&path).unwrap();
        let listed = reopened.list();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, n.id);
        assert_eq!(listed[0].count, 2);
        assert!(listed[0].presented);
        assert_eq!(listed[0].action, n.action);
        assert_eq!(listed[0].action.as_ref().unwrap().target, "job-1");
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn resolved_are_capped_at_100_and_unresolved_are_all_kept() {
        let (_d, s) = store();
        let open = post(&s, "open", Kind::NeedsOwner, "stays");
        for i in 0..130 {
            let n = post(&s, &format!("k{i}"), Kind::Event, "x");
            s.resolve(&n.id);
        }
        let all = s.list();
        assert_eq!(all.iter().filter(|n| n.resolved).count(), 100);
        assert_eq!(all.iter().filter(|n| !n.resolved).count(), 1);
        assert!(all.iter().any(|n| n.id == open.id));
        // The oldest resolved entries were dropped.
        assert!(!all.iter().any(|n| n.key == "k0"));
        assert!(all.iter().any(|n| n.key == "k129"));
    }

    #[test]
    fn secret_shaped_text_is_redacted_before_storage() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mygs/notifications.json");
        let s = Notifications::open(&path).unwrap();
        let n = s.post(
            "k",
            Kind::Event,
            Severity::Error,
            "refresh_token=canary-secret-123",
            "failed: password=canary-secret-123 Authorization: Bearer canary-secret-123",
            None,
        );
        assert!(!n.title.contains("canary-secret-123"));
        assert!(!n.body.contains("canary-secret-123"));
        assert!(
            !std::fs::read_to_string(&path)
                .unwrap()
                .contains("canary-secret-123")
        );
    }

    #[test]
    fn symlinked_directory_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real");
        std::fs::create_dir(&real).unwrap();
        std::os::unix::fs::symlink(&real, dir.path().join("link")).unwrap();
        assert!(Notifications::open(&dir.path().join("link/notifications.json")).is_err());
    }
}
