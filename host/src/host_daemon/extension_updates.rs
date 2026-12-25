//! Emulator update checks, channels and update notifications.
//!
//! - `extensions.releases {id, refresh?}` -> the channels, the release list, the installed
//!   version and the offered update (from `.releases.json` unless `refresh`).
//! - `extensions.set_channel {id, channel}` saves `.channel`, checks, replies as `releases`.
//! - `extensions.skip_update {id, version}` stores the skipped version, replies as `releases`.
//!
//! The daily loop checks every installed emulator once a day while no game owns the host.
//! GitHub is read without a token: one release-list request per emulator per check; on HTTP
//! 403 or 429 no request is made until the time GitHub gave (default one hour).
use super::extensions::{InstallerConfig, fail, installed_id, text};
use super::notifications::{Action, Kind, Severity};
use super::{Shared, blocking};
use mygs_extension::channels::ChannelLookup;
use mygs_extension::install::{RateLimited, UpdateInfo, parse_utc};
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// When the daily loop checks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckTiming {
    /// After the host starts.
    pub first: Duration,
    /// After the stored last check.
    pub every: Duration,
    /// Wait while a game owns the host, and after a failed check.
    pub retry: Duration,
}

impl Default for CheckTiming {
    fn default() -> Self {
        Self {
            first: Duration::from_secs(5 * 60),
            every: Duration::from_secs(24 * 60 * 60),
            retry: Duration::from_secs(10 * 60),
        }
    }
}

/// Without a time from GitHub, a rate limit stops checks for an hour.
const BACKOFF_DEFAULT: u64 = 60 * 60;

/// `MYGS_EXTENSION_UPDATE_CHECKS=off` (or `0`) turns the daily loop off; manual checks still run.
pub fn loop_enabled() -> bool {
    !matches!(
        std::env::var("MYGS_EXTENSION_UPDATE_CHECKS").as_deref(),
        Ok("0" | "off" | "false")
    )
}

/// The rate-limit back-off shared by every check of one host (Unix seconds).
#[derive(Clone, Default)]
pub struct Backoff(Arc<Mutex<Option<u64>>>);

impl Backoff {
    fn active(&self, now: u64) -> Option<u64> {
        let until = *self.0.lock().unwrap_or_else(|e| e.into_inner());
        until.filter(|u| *u > now)
    }
    fn set(&self, until: u64) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = Some(until);
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// When an emulator is next due (Unix ms): 5 minutes after start, and never sooner than a day
/// after its last check, so a restart does not check again.
pub fn next_check(started_ms: u64, last_ms: Option<u64>, timing: &CheckTiming) -> u64 {
    let first = started_ms + timing.first.as_millis() as u64;
    match last_ms {
        Some(last) => first.max(last + timing.every.as_millis() as u64),
        None => first,
    }
}

/// Why a check gave no answer: `rate-limited`, `unreachable` or `not-github`.
pub(super) struct CheckFailed {
    pub code: &'static str,
    pub message: String,
}

fn update_key(id: &str) -> String {
    format!("extension-update:{id}")
}

/// Check one emulator now (the caller holds `install_lock`), update the library's copy and the
/// notification. `Ok(None)`: the install has no GitHub source to check.
pub(super) async fn check_one(
    shared: &Arc<Shared>,
    id: &str,
) -> Result<Option<UpdateInfo>, CheckFailed> {
    let config = shared.options.installer.clone();
    let now = now_ms() / 1000;
    if config.backoff.active(now).is_some() {
        return Err(CheckFailed {
            code: "rate-limited",
            message: RateLimited {
                until: None,
                github: false,
            }
            .to_string(),
        });
    }
    let root = shared.options.library.extensions.clone();
    let result = blocking({
        let (config, id) = (config.clone(), id.to_owned());
        move || {
            let installer = config.installer(&root);
            let old = installer.update_record(&id);
            let new = installer.check_offer(&id)?;
            let name = installer
                .current(&id)
                .ok()
                .flatten()
                .map(|(m, _)| m.name)
                .unwrap_or_else(|| id.clone());
            let body = notice_body(&installer, &id, new.as_ref());
            let prerelease = installer.prerelease(&id);
            Ok::<_, anyhow::Error>((old, new, (name, body), prerelease))
        }
    })
    .await;
    match result {
        Ok((old, Some(info), name, prerelease)) => {
            let mut library = shared.library.0.lock().await;
            library.set_update(id, Some(info.clone()));
            library.set_prerelease(id, prerelease);
            drop(library);
            notify(shared, id, &name, old.as_ref(), &info);
            Ok(Some(info))
        }
        Ok((_, None, ..)) => Ok(None),
        Err(e) => {
            if let Some(limited) = e.downcast_ref::<RateLimited>() {
                config
                    .backoff
                    .set(limited.until.unwrap_or(now + BACKOFF_DEFAULT));
                mygs_library::log::line(
                    "host",
                    &format!("myhost: update checks wait for GitHub's request limit ({id})"),
                );
                return Err(CheckFailed {
                    code: "rate-limited",
                    message: limited.to_string(),
                });
            }
            Err(CheckFailed {
                code: "unreachable",
                message: format!("{e:#}"),
            })
        }
    }
}

/// The offered release's channel, or that it is a test release when the followed channel is
/// another one.
fn notice_body<F: mygs_extension::install::Fetch>(
    installer: &mygs_extension::install::Installer<F>,
    id: &str,
    info: Option<&UpdateInfo>,
) -> String {
    let followed = installer.channel(id);
    let channel = info.and_then(|i| i.channel.clone());
    if info.is_some_and(|i| i.prerelease) && channel.as_ref() != Some(&followed) {
        return "Test release".into();
    }
    let channel = channel.unwrap_or(followed);
    format!("{} channel", installer.channel_name(id, &channel))
}

/// One notification per emulator and offered version: posted when a version is first offered,
/// resolved once nothing is offered. `name` is the emulator's display name
/// and the text below the title.
fn notify(
    shared: &Shared,
    id: &str,
    name: &(String, String),
    old: Option<&UpdateInfo>,
    new: &UpdateInfo,
) {
    let (name, body) = name;
    let key = update_key(id);
    let Some(version) = new.version.as_deref().filter(|_| new.available) else {
        shared.notifications.resolve_key(&key);
        return;
    };
    // Already offered by this host. A record without a tag was written by an older host,
    // which posted nothing: that offer is new.
    if old.is_some_and(|o| {
        o.available
            && o.version == new.version
            && o.tag.is_some()
            && o.tag == new.tag
            && o.prerelease == new.prerelease
            // Other files behind the same tag are another offer.
            && (new.agreed.is_none() || o.agreed == new.agreed)
    }) {
        return;
    }
    // A newer version is a new notification, not a repeat of the old one.
    shared.notifications.resolve_key(&key);
    shared.notifications.post(
        &key,
        Kind::Event,
        Severity::Info,
        &format!("{name} {version} is available"),
        body,
        Some(Action {
            kind: "extension_update".into(),
            target: json!({"id": id, "tag": new.tag, "version": version, "prerelease": new.prerelease, "agreed": new.agreed}),
        }),
    );
}

/// The offered release of `tag` was refused as changed: what was kept with the offer and its
/// notification is out of date, so the app reads the release again before the next try. The record has its own lock, so a
/// refusal does not wait for a running install.
pub(super) async fn forget_agreed(shared: &Arc<Shared>, id: &str, tag: &str) {
    shared.notifications.forget_agreed(&update_key(id), tag);
    let root = shared.options.library.extensions.clone();
    let config = shared.options.installer.clone();
    let info = {
        let (id, tag) = (id.to_owned(), tag.to_owned());
        blocking(move || config.installer(&root).set_agreed(&id, &tag, None)).await
    };
    match info {
        Ok(None) => {}
        Ok(info) => shared.library.0.lock().await.set_update(id, info),
        Err(e) => mygs_library::log::line("extension", &format!("{id}: update record: {e:#}")),
    }
}

/// The installed version changed (install, rollback): resolve the notification unless the
/// cached list still offers something newer, and refresh the library's copy.
pub(super) async fn after_change(shared: &Arc<Shared>, id: &str) {
    let root = shared.options.library.extensions.clone();
    let config = shared.options.installer.clone();
    let offered = blocking({
        let id = id.to_owned();
        move || {
            let installer = config.installer(&root);
            let old = installer.update_record(&id);
            let info = installer.offer_from_cache(&id).ok().flatten()?;
            let name = installer
                .current(&id)
                .ok()
                .flatten()
                .map_or_else(|| id.clone(), |(m, _)| m.name);
            let body = notice_body(&installer, &id, Some(&info));
            Some((old, info, (name, body)))
        }
    })
    .await;
    match offered {
        Some((old, info, name)) => {
            // An older version installed: the newer one is offered (and notified) again.
            notify(shared, id, &name, old.as_ref(), &info);
            shared.library.0.lock().await.set_update(id, Some(info));
        }
        None => {
            shared.notifications.resolve_key(&update_key(id));
        }
    }
}

/// The `releases` reply from what is stored.
fn releases_reply(
    config: &InstallerConfig,
    root: &std::path::Path,
    id: &str,
    error: Option<&str>,
) -> Value {
    let installer = config.installer(root);
    let cache = installer.cached_releases(id).unwrap_or_default();
    let source = installer.source(id);
    let version = installer.current(id).ok().flatten().map(|(m, _)| m.version);
    let record = installer.update_record(id).unwrap_or_default();
    let tag = source.as_ref().and_then(|s| s.tag.clone()).or_else(|| {
        cache
            .releases
            .iter()
            .find(|r| Some(&r.version) == version.as_ref())
            .map(|r| r.tag.clone())
    });
    let mut installed = json!({"version": version, "prerelease": installer.prerelease(id)});
    if let Some(tag) = tag {
        installed["tag"] = json!(tag);
    }
    if let Some(channel) = source.and_then(|s| s.channel) {
        installed["channel"] = json!(channel);
    }
    let channels = installer.channels(id);
    let mut reply = json!({
        "ok": true,
        "channel": channels.effective(installer.stored_channel(id).as_deref()),
        "channels": channels,
        "releases": cache.choices(record.tag.as_deref()),
        "installed": installed,
    });
    if record.available && record.version != version {
        reply["update"] = json!({"version": record.version, "tag": record.tag, "channel": record.channel, "prerelease": record.prerelease, "agreed": record.agreed});
    }
    if let Some(skipped) = record.skipped {
        reply["skipped"] = json!(skipped);
    }
    if let Some(checked_at) = record.checked_at {
        reply["checked_at"] = json!(checked_at);
    }
    if let Some(error) = error {
        reply["error"] = json!(error);
    }
    reply
}

/// The id of an installed emulator, or the reply refusing the request.
async fn known_id(shared: &Arc<Shared>, request: &Map<String, Value>) -> Result<String, Value> {
    let id = installed_id(request)?;
    shared.library.ensure_loaded().await;
    if !shared.library.0.lock().await.extension_ids().contains(&id) {
        return Err(fail("The emulator is not installed."));
    }
    Ok(id)
}

/// Check now and reply as `releases`; a failed check keeps the stored answer and names why.
async fn refresh_and_reply(shared: &Arc<Shared>, id: &str) -> Value {
    let error = {
        let _checking = shared.install_lock.lock().await;
        match check_one(shared, id).await {
            Ok(Some(_)) => None,
            Ok(None) => Some("not-github"),
            Err(e) => Some(e.code),
        }
    };
    stored_reply(shared, id, error).await
}

async fn stored_reply(shared: &Arc<Shared>, id: &str, error: Option<&'static str>) -> Value {
    let root = shared.options.library.extensions.clone();
    let config = shared.options.installer.clone();
    let id = id.to_owned();
    blocking(move || releases_reply(&config, &root, &id, error)).await
}

pub(super) async fn releases(shared: &Arc<Shared>, request: &Map<String, Value>) -> Value {
    let id = match known_id(shared, request).await {
        Ok(id) => id,
        Err(e) => return e,
    };
    match request.get("refresh") {
        None | Some(Value::Null) | Some(Value::Bool(false)) => {
            stored_reply(shared, &id, None).await
        }
        Some(Value::Bool(true)) if playing(shared).await => fail(PLAYING),
        Some(Value::Bool(true)) => refresh_and_reply(shared, &id).await,
        Some(_) => fail("Invalid request."),
    }
}

/// The refusal of a check while a game owns the host.
pub(super) const PLAYING: &str = "Updates are not checked while a game is running.";

/// A game owns the host (or the host is stopping): no request to GitHub is made.
pub(super) async fn playing(shared: &Arc<Shared>) -> bool {
    let shared = shared.clone();
    blocking(move || super::control::host_busy_without_change(&shared)).await
}

/// How long the loop waits after `failures` failed checks in a row: 10 minutes, 30 minutes,
/// 2 hours, then the daily slot.
pub fn failure_wait(failures: u32, timing: &CheckTiming) -> Duration {
    let wait = match failures {
        0 | 1 => timing.retry,
        2 => timing.retry * 3,
        3 => timing.retry * 12,
        _ => timing.every,
    };
    wait.min(timing.every)
}

pub(super) async fn set_channel(shared: &Arc<Shared>, request: &Map<String, Value>) -> Value {
    let id = match known_id(shared, request).await {
        Ok(id) => id,
        Err(e) => return e,
    };
    let Some(channel) = text(request, "channel").map(str::to_owned) else {
        return fail("Unknown channel.");
    };
    let root = shared.options.library.extensions.clone();
    let config = shared.options.installer.clone();
    let saved = {
        let id = id.clone();
        blocking(move || {
            let installer = config.installer(&root);
            // Only a channel the emulator declares.
            anyhow::ensure!(
                installer.channels(&id).channel(&channel).is_some(),
                "Unknown channel."
            );
            installer.set_channel(&id, &channel)
        })
        .await
    };
    if let Err(e) = saved {
        return fail(e);
    }
    if playing(shared).await {
        // No request during a game: the offer is worked out from the stored list.
        after_change(shared, &id).await;
        return stored_reply(shared, &id, None).await;
    }
    refresh_and_reply(shared, &id).await
}

pub(super) async fn skip_update(shared: &Arc<Shared>, request: &Map<String, Value>) -> Value {
    let id = match known_id(shared, request).await {
        Ok(id) => id,
        Err(e) => return e,
    };
    let Some(version) = text(request, "version")
        .filter(|v| v.len() <= 64)
        .map(str::to_owned)
    else {
        return fail("Invalid request.");
    };
    let root = shared.options.library.extensions.clone();
    let config = shared.options.installer.clone();
    let skipped = {
        let _changing = shared.install_lock.lock().await;
        let id = id.clone();
        blocking(move || config.installer(&root).skip_update(&id, &version)).await
    };
    match skipped {
        Ok(info) => {
            if !info.available {
                shared.notifications.resolve_key(&update_key(&id));
            }
            shared.library.0.lock().await.set_update(&id, Some(info));
            stored_reply(shared, &id, None).await
        }
        Err(e) => fail(e),
    }
}

/// Check every installed emulator once a day (5 minutes after start, then 24 hours after its
/// last check), one at a time, only while no game owns the host.
pub(super) async fn update_loop(shared: Arc<Shared>) {
    if !loop_enabled() {
        return;
    }
    shared.library.ensure_loaded().await;
    let timing = shared.options.installer.checks.clone();
    let started = now_ms();
    // In-memory: emulators whose check failed or that have no GitHub source wait before the
    // next try (failures: `retry`; no source: `every`).
    let mut tried: HashMap<String, u64> = HashMap::new();
    let mut failures: HashMap<String, u32> = HashMap::new();
    loop {
        let ids = shared.library.0.lock().await.extension_ids();
        let root = shared.options.library.extensions.clone();
        let config = shared.options.installer.clone();
        let last: Vec<(String, Option<u64>)> = blocking({
            let ids = ids.clone();
            move || {
                let installer = config.installer(&root);
                ids.into_iter()
                    .map(|id| {
                        let last = installer
                            .update_record(&id)
                            .and_then(|r| r.checked_at)
                            .and_then(|t| parse_utc(&t))
                            .map(|s| s * 1000);
                        (id, last)
                    })
                    .collect()
            }
        })
        .await;
        let now = now_ms();
        let due_at = |id: &str, last: Option<u64>| {
            let stored = next_check(started, last, &timing);
            stored.max(tried.get(id).copied().unwrap_or(0))
        };
        let due: Vec<String> = last
            .iter()
            .filter(|(id, l)| due_at(id, *l) <= now)
            .map(|(id, _)| id.clone())
            .collect();
        if due.is_empty() {
            let next = last.iter().map(|(id, l)| due_at(id, *l)).min();
            let wait = next.map_or(timing.retry, |n| {
                Duration::from_millis(n.saturating_sub(now)).min(timing.retry)
            });
            tokio::time::sleep(wait.max(Duration::from_millis(10))).await;
            continue;
        }
        if let Some(until) = shared.options.installer.backoff.active(now / 1000) {
            let wait = Duration::from_secs(until - now / 1000).min(timing.retry);
            tokio::time::sleep(wait.max(Duration::from_millis(10))).await;
            continue;
        }
        shared.hosting.quiet.wait().await;
        if super::extensions::busy(&shared).await {
            tokio::time::sleep(timing.retry).await;
            continue;
        }
        for id in due {
            shared.hosting.quiet.wait().await;
            if super::extensions::busy(&shared).await {
                break;
            }
            let result = {
                let _checking = shared.install_lock.lock().await;
                check_one(&shared, &id).await
            };
            let now = now_ms();
            match result {
                Ok(Some(_)) => {
                    tried.remove(&id);
                    failures.remove(&id);
                }
                Ok(None) => {
                    tried.insert(id, now + timing.every.as_millis() as u64);
                }
                Err(e) => {
                    mygs_library::log::line(
                        "host",
                        &format!("myhost: update check of {id}: {}", e.message),
                    );
                    let count = failures.entry(id.clone()).or_default();
                    *count += 1;
                    let wait = failure_wait(*count, &timing);
                    tried.insert(id, now + wait.as_millis() as u64);
                    if e.code == "rate-limited" {
                        break;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_check_waits_for_start_and_a_restart_keeps_the_day() {
        let t = CheckTiming::default();
        let start = 1_000_000_000;
        // Never checked: 5 minutes after start.
        assert_eq!(next_check(start, None, &t), start + 300_000);
        // Checked an hour before a restart: 23 hours after the restart.
        let last = start - 3_600_000;
        assert_eq!(next_check(start, Some(last), &t), last + 86_400_000);
        // Checked two days ago: 5 minutes after start, not at once.
        assert_eq!(
            next_check(start, Some(start - 2 * 86_400_000), &t),
            start + 300_000
        );
    }

    #[test]
    fn failed_checks_wait_longer_each_time() {
        let t = CheckTiming::default();
        let minutes = |n: u32| failure_wait(n, &t).as_secs() / 60;
        assert_eq!(
            (1..=5).map(minutes).collect::<Vec<_>>(),
            vec![10, 30, 120, 1440, 1440]
        );
    }

    #[test]
    fn the_backoff_holds_until_its_time() {
        let b = Backoff::default();
        assert_eq!(b.active(100), None);
        b.set(200);
        assert_eq!(b.active(100), Some(200));
        assert_eq!(b.active(200), None);
    }
}
