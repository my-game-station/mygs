// SPDX-License-Identifier: MIT

use crate::host_library::cover_source::encode;
use crate::host_library::files::{Fetched, Request, fetch};
use crate::operations::jobs;
use anyhow::{Context, Result, bail, ensure};
use mygs_library::LibraryGame;
use mygs_library::controllers::{Controllers, Device, SupportLevel};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const HOST: &str = "www.pcgamingwiki.com";
const AGENT: &str = concat!(
    "MyGS-game-launcher/",
    env!("CARGO_PKG_VERSION"),
    " (https://github.com/my-game-station/mygs; controller metadata)"
);
const VERSION: u32 = 2;
const CACHE_DIR: &str = "pcgamingwiki";
const REFRESH: u64 = 30 * 24 * 60 * 60;
const RETRY: u64 = 60 * 60;
/// A full look at every game and cache entry at least this often: nothing announces a removed
/// cache file or a game taken out of the learned file.
const RESCAN: u64 = 60 * 60;
const FIELDS: &str = "Input._pageName=Page,Controller_support,Full_controller_support,\
    XInput_controller_support,DirectInput_controller_support,Playstation_controller_support,\
    PlayStation_controller_models,Playstation_prompts,Nintendo_controllers,Nintendo_controller_models,\
    DualSense_adaptive_trigger_support,DualSense_haptic_feedback_support,+    Controller_haptic_feedback_hd,Controller_haptic_feedback_hd_models";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Lookup {
    Steam(u32),
    Title(String),
}

impl Lookup {
    pub(crate) fn for_game(game: &LibraryGame) -> Option<Self> {
        game.ids
            .iter()
            .chain(game.identity.iter())
            .filter(|id| id.scheme == "steam-app")
            .find_map(|id| id.value.parse::<u32>().ok().filter(|id| *id != 0))
            .map(Self::Steam)
            .or_else(|| {
                let title = game.name.trim();
                (!title.is_empty() && title.len() <= 250 && !title.chars().any(char::is_control))
                    .then(|| Self::Title(title.to_owned()))
            })
    }

    pub(crate) fn path(&self, data: &Path) -> PathBuf {
        let id = match self {
            Self::Steam(app) => format!("steam-{app}"),
            Self::Title(title) => mygs_library::sha256_hex(&format!("title:{title}")),
        };
        data.join(CACHE_DIR).join(format!("{id}.json"))
    }

    fn cargo_query(&self) -> Option<String> {
        let (tables, extra) = match self {
            Self::Steam(app) => (
                "Input,Game",
                format!(
                    "&join_on=Input._pageID%3DGame._pageID&where={}",
                    encode(&format!(r#"Game.Steam_AppID HOLDS "{app}""#))
                ),
            ),
            // Titles with SQL quoting characters are handled by MediaWiki's page parameter.
            Self::Title(title) if !title.contains(['\'', '"', '\\']) => (
                "Input",
                format!("&where={}", encode(&format!("Input._pageName = '{title}'"))),
            ),
            Self::Title(_) => return None,
        };
        Some(format!(
            "action=cargoquery&tables={tables}&fields={FIELDS}{extra}&limit=2"
        ))
    }
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Article {
    page: String,
    controllers: Controllers,
    playstation_prompts: bool,
    dualsense_adaptive_triggers: bool,
    dualsense_haptics: bool,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Cache {
    version: u32,
    checked_at: u64,
    retry: bool,
    article: Option<Article>,
}

impl Cache {
    pub(crate) fn read(path: &Path) -> Option<Self> {
        let parsed = jobs::read_bounded(path, 16 * 1024).and_then(|value| {
            value
                .map(serde_json::from_value::<Self>)
                .transpose()
                .map_err(Into::into)
        });
        match parsed {
            Ok(None) => None,
            Ok(Some(cache)) if cache.version == VERSION => Some(cache),
            Ok(Some(_)) => {
                log("controller cache version ignored");
                None
            }
            Err(_) => {
                log("unreadable controller cache ignored");
                None
            }
        }
    }

    pub(crate) fn controllers(&self) -> Option<&Controllers> {
        self.article.as_ref().map(|entry| &entry.controllers)
    }

    /// When the entry is looked up again.
    fn due(&self) -> u64 {
        let ttl = if self.retry { RETRY } else { REFRESH };
        self.checked_at.saturating_add(ttl)
    }

    pub(crate) fn fresh(&self, now: u64) -> bool {
        (self.checked_at..self.due()).contains(&now)
    }

    fn write(&self, path: &Path) -> Result<()> {
        ensure!(
            !std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink()),
            "controller cache is a link"
        );
        jobs::persist(path, self)
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn log(message: &str) {
    mygs_library::log::line("pcgamingwiki", message);
}

fn request(params: &str) -> Result<Value> {
    let url = format!("https://{HOST}/w/api.php?format=json&formatversion=2&{params}");
    match fetch(&Request {
        method: "GET",
        url: &url,
        allowed: &[HOST],
        headers: &[("User-Agent", AGENT)],
        body: None,
        limit: 512 * 1024,
    }) {
        Fetched::Body(bytes) => serde_json::from_slice(&bytes).context("invalid API response"),
        Fetched::Status(status) => bail!("HTTP {status}"),
        _ => bail!("API request failed"),
    }
}

/// One logical lookup per cache entry. Cargo can answer in a single request when the wiki
/// allows it. The current public API requires an account for Cargo, so use the documented
/// ID lookup and public Input template for the rest of this host run.
fn refresh(
    path: &Path,
    target: &Lookup,
    checked_at: u64,
    cargo_denied: &mut bool,
    get: impl Fn(&str) -> Result<Value>,
) {
    let old = Cache::read(path);
    if old.as_ref().is_some_and(|entry| entry.fresh(checked_at)) {
        return;
    }
    let result = lookup(target, cargo_denied, get);
    let retry = result.is_err();
    let article = match result {
        Ok(article) => article,
        Err(error) => {
            log(&format!("controller lookup ignored: {error}"));
            old.and_then(|entry| entry.article)
        }
    };
    if (Cache {
        version: VERSION,
        checked_at,
        retry,
        article,
    })
    .write(path)
    .is_err()
    {
        log("controller cache write failed");
    }
}

fn lookup(
    target: &Lookup,
    cargo_denied: &mut bool,
    get: impl Fn(&str) -> Result<Value>,
) -> Result<Option<Article>> {
    if !*cargo_denied && let Some(query) = target.cargo_query() {
        let result = get(&query)?;
        if result["error"]["code"] == "permissiondenied" {
            log("public Cargo queries require authentication, using the public article API");
            *cargo_denied = true;
        } else {
            return cargo_article(&result);
        }
    }
    let page = match target {
        Lookup::Steam(app) => {
            let result = get(&format!("action=idlookup&field=steamappid&value={app}"))?;
            let rows = result["idlookup"]
                .as_array()
                .context("invalid ID lookup response")?;
            let [row] = rows.as_slice() else {
                return Ok(None);
            };
            row["title"]["Page"]
                .as_str()
                .context("missing article title")?
                .to_owned()
        }
        Lookup::Title(title) => title.clone(),
    };
    let result = get(&format!(
        "action=parse&redirects=1&prop=wikitext&page={}",
        encode(&page)
    ))?;
    parse_article(&result)
}

fn cargo_article(reply: &Value) -> Result<Option<Article>> {
    let rows = reply["cargoquery"]
        .as_array()
        .context("invalid Cargo response")?;
    let [row] = rows.as_slice() else {
        return Ok(None);
    };
    let fields = row["title"].as_object().context("invalid Cargo row")?;
    let page = fields
        .get("Page")
        .and_then(Value::as_str)
        .context("missing article title")?;
    Ok(Some(article(page, |name, _| {
        fields
            .get(name)
            .or_else(|| fields.get(&name.replace('_', " ")))
            .and_then(Value::as_str)
            .unwrap_or_default()
    })))
}

fn parse_article(reply: &Value) -> Result<Option<Article>> {
    if reply["error"]["code"] == "missingtitle" {
        return Ok(None);
    }
    let page = reply["parse"]["title"]
        .as_str()
        .context("missing article title")?;
    let text = reply["parse"]["wikitext"]
        .as_str()
        .context("missing article text")?;
    let fields = input_fields(text);
    if fields.is_empty() {
        return Ok(None);
    }
    Ok(Some(article(page, |_, name| {
        fields.get(name).map(String::as_str).unwrap_or_default()
    })))
}

fn has_model(models: &str, names: &[&str]) -> bool {
    models
        .split(',')
        .map(str::trim)
        .any(|model| names.iter().any(|name| model.eq_ignore_ascii_case(name)))
}

/// Read only top-level parameters of the Input template. Notes may contain nested templates,
/// links, comments and pipes. They are skipped by the field mapping.
fn input_fields(mut text: &str) -> BTreeMap<String, String> {
    let mut without_comments = String::new();
    while let Some((before, tail)) = text.split_once("<!--") {
        without_comments.push_str(before);
        text = tail.split_once("-->").map_or("", |(_, rest)| rest);
    }
    without_comments.push_str(text);
    let mut fields = BTreeMap::new();
    let Some(input) = without_comments
        .match_indices("{{")
        .find_map(|(offset, _)| {
            let after = &without_comments[offset + 2..];
            after
                .split(['|', '}', '{'])
                .next()
                .filter(|name| name.trim().eq_ignore_ascii_case("Input"))
                .map(|_| after)
        })
    else {
        return fields;
    };
    let bytes = input.as_bytes();
    let (mut braces, mut links, mut offset, mut start) = (1u32, 0u32, 0, 0);
    while offset < bytes.len() {
        match &bytes[offset..] {
            [b'{', b'{', ..] => {
                braces += 1;
                offset += 2;
            }
            [b'}', b'}', ..] if braces > 1 => {
                braces -= 1;
                offset += 2;
            }
            [b'[', b'[', ..] => {
                links += 1;
                offset += 2;
            }
            [b']', b']', ..] if links > 0 => {
                links -= 1;
                offset += 2;
            }
            [b'|', ..] | [b'}', b'}', ..] if braces == 1 && links == 0 => {
                if let Some((key, value)) = input[start..offset].split_once('=') {
                    fields.insert(key.trim().to_ascii_lowercase(), value.trim().to_owned());
                }
                if bytes[offset] == b'}' {
                    return fields;
                }
                offset += 1;
                start = offset;
            }
            _ => offset += 1,
        }
    }
    BTreeMap::new()
}

fn article<'a>(page: &str, field: impl Fn(&str, &str) -> &'a str) -> Article {
    const DUALSENSE: &[&str] = &["dualsense", "ps5", "ds5", "playstation 5"];
    const EDGE: &[&str] = &["dualsense edge", "dse"];
    let support = field("Controller_support", "controller support");
    let full = field("Full_controller_support", "full controller");
    let enabled = |value: &str| {
        matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "true" | "yes" | "always on"
        )
    };
    let features = |value: &str| enabled(value) || value.eq_ignore_ascii_case("limited");
    fn legacy<'a>(current: &'a str, previous: &'a str) -> &'a str {
        if current.is_empty() {
            previous
        } else {
            current
        }
    }
    let playstation = field("Playstation_controller_support", "playstation controllers");
    let legacy_dualshock4 = playstation.is_empty() && enabled(field("", "dualshock 4"));
    let playstation_prompts = features(legacy(
        field("Playstation_prompts", "playstation prompts"),
        field("", "dualshock prompts"),
    ));
    let dualsense_adaptive_triggers = features(field(
        "DualSense_adaptive_trigger_support",
        "dualsense adaptive trigger support",
    ));
    let legacy_haptics = features(field(
        "DualSense_haptic_feedback_support",
        "dualsense haptics support",
    ));
    let hd = features(field("Controller_haptic_feedback_hd", "haptic feedback hd"));
    let hd_models = field(
        "Controller_haptic_feedback_hd_models",
        "haptic feedback hd controller models",
    );
    let sense_haptics = legacy_haptics || (hd && has_model(hd_models, DUALSENSE));
    let edge_haptics = hd && has_model(hd_models, EDGE);

    let level = match support.trim().to_ascii_lowercase().as_str() {
        "false" | "no" => Some(SupportLevel::None),
        _ if enabled(support) && enabled(full) => Some(SupportLevel::Full),
        "true" | "yes" | "always on" | "limited" => Some(SupportLevel::Partial),
        _ => None,
    };
    let mut devices = Vec::new();
    if level != Some(SupportLevel::None) {
        let models = field(
            "PlayStation_controller_models",
            "playstation controller models",
        );
        let unnamed_playstation = enabled(playstation) && models.trim().is_empty();
        let named_playstation = |names| features(playstation) && has_model(models, names);
        if unnamed_playstation
            || named_playstation(DUALSENSE)
            || dualsense_adaptive_triggers
            || sense_haptics
        {
            devices.push(Device::Dualsense);
        }
        if named_playstation(EDGE) || edge_haptics {
            devices.push(Device::DualsenseEdge);
        }
        if legacy_dualshock4
            || unnamed_playstation
            || named_playstation(&[
                "dualshock 4",
                "dualshock4",
                "ps4",
                "ds4",
                "playstation 4",
                "dualshock 4 (v2 model only)",
                "dualshock 4 (launch model only)",
            ])
        {
            devices.push(Device::Dualshock4);
        }
        if enabled(field("XInput_controller_support", "xinput controllers")) {
            devices.extend([Device::Xbox, Device::Xbox360]);
        }
        if enabled(field(
            "DirectInput_controller_support",
            "directinput controllers",
        )) {
            devices.push(Device::Generic);
        }
        let nintendo =
            field("Nintendo_controller_models", "nintendo controller models").to_ascii_lowercase();
        if enabled(field("Nintendo_controllers", "nintendo controllers"))
            && nintendo.split(',').map(str::trim).any(|model| {
                matches!(
                    model,
                    "switch pro"
                        | "nintendo switch pro"
                        | "switch pro controller"
                        | "nintendo switch pro controller"
                        | "nsp"
                )
            })
        {
            devices.push(Device::SwitchPro);
        }
    }
    Article {
        page: page.into(),
        controllers: Controllers {
            level,
            devices,
            configured_devices: vec![],
            ..Default::default()
        },
        playstation_prompts,
        dualsense_adaptive_triggers,
        dualsense_haptics: sense_haptics || edge_haptics,
    }
}

fn prune(data: &Path, live: &BTreeSet<PathBuf>) -> Result<()> {
    let root = data.join(CACHE_DIR);
    if fs::symlink_metadata(&root).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) {
        return Ok(());
    }
    let dir = mygs_runners::open_directory_no_symlinks(&root)?;
    // Keep deletion anchored to the opened private directory even if its path moves.
    let anchored = PathBuf::from(format!("/proc/self/fd/{}", dir.as_raw_fd()));
    for entry in fs::read_dir(anchored)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(key) = name.to_str().and_then(|name| name.strip_suffix(".json")) else {
            continue;
        };
        let generated = key.strip_prefix("steam-").is_some_and(|id| {
            id.parse::<u32>()
                .is_ok_and(|app| app != 0 && id == app.to_string())
        }) || (key.len() == 64
            && key.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));
        if generated && !live.contains(&root.join(name)) && entry.file_type()?.is_file() {
            fs::remove_file(entry.path())?;
        }
    }
    Ok(())
}

/// What the last full look found: nothing is due from `since` until `next` while the library
/// is still the one of reload `loads`.
struct Rest {
    loads: u64,
    since: u64,
    next: u64,
}

/// One turn of the worker; false while the library is not loaded yet.
async fn round(
    library: &crate::host_library::InProcessLibrary,
    data: &Path,
    rest: &mut Option<Rest>,
    cargo_denied: &mut bool,
    clock: fn() -> u64,
    get: fn(&str) -> Result<Value>,
) -> bool {
    use crate::controller_support;
    use crate::host_daemon::blocking;
    let (loads, mut games) = {
        let library = library.0.lock().await;
        if !library.loaded() {
            return false;
        }
        let loads = library.loads();
        // A clock set back before `since` is a reason to look as well.
        if rest
            .as_ref()
            .is_some_and(|rest| rest.loads == loads && (rest.since..rest.next).contains(&clock()))
        {
            return true;
        }
        (loads, library.games())
    };
    games.sort_by_key(|game| !game.installed);
    let (due, since, mut next) = blocking({
        let data = data.to_owned();
        move || {
            let learned = controller_support::read(&controller_support::path(&data));
            let mut live = BTreeSet::new();
            let mut seen = BTreeSet::new();
            let now = clock();
            let mut next = now.saturating_add(RESCAN);
            let due = games
                .into_iter()
                .filter_map(|game| {
                    let target = Lookup::for_game(&game)?;
                    let path = target.path(&data);
                    live.insert(path.clone());
                    if !controller_support::supported(
                        &learned,
                        &game.id,
                        &game.source,
                        &game.source_id,
                        game.controllers.as_ref(),
                        Vec::new,
                    )
                    .is_empty()
                        || !seen.insert(path.clone())
                    {
                        return None;
                    }
                    if let Some(cache) = Cache::read(&path).filter(|cache| cache.fresh(now)) {
                        next = next.min(cache.due());
                        return None;
                    }
                    Some((path, target))
                })
                .collect::<Vec<_>>();
            if prune(&data, &live).is_err() {
                log("controller cache cleanup failed");
            }
            (due, now, next)
        }
    })
    .await;
    for (path, target) in due {
        let mut denied = *cargo_denied;
        let (denied, due) = blocking(move || {
            refresh(&path, &target, clock(), &mut denied, get);
            // An entry that could not be written is due again at once.
            (denied, Cache::read(&path).map_or(0, |cache| cache.due()))
        })
        .await;
        *cargo_denied = denied;
        next = next.min(due);
        // A lookup can take up to three requests. Leave room under the wiki's 60/min limit.
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
    *rest = Some(Rest {
        loads,
        // Not the time after the lookups: a clock set back meanwhile must lead to a look.
        since,
        next,
    });
    true
}

/// One host-owned worker, with cache I/O and HTTPS on the blocking pool.
pub(crate) async fn run(library: crate::host_library::InProcessLibrary, data: PathBuf) {
    let (mut rest, mut cargo_denied) = (None, false);
    loop {
        let loaded = round(&library, &data, &mut rest, &mut cargo_denied, now, request).await;
        tokio::time::sleep(Duration::from_secs(if loaded { 60 } else { 1 })).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::os::unix::fs::{PermissionsExt, symlink};

    #[test]
    fn parses_saved_cargo_input_fields() {
        let value: Value =
            serde_json::from_str(include_str!("fixtures/pcgamingwiki-input-cargo.json")).unwrap();
        let entry = cargo_article(&value).unwrap().unwrap();
        assert_eq!(entry.page, "Controller fixture");
        assert_eq!(entry.controllers.level, Some(SupportLevel::Full));
        assert_eq!(
            entry.controllers.devices,
            [
                Device::Dualsense,
                Device::Dualshock4,
                Device::Xbox,
                Device::Xbox360,
                Device::SwitchPro
            ]
        );
        assert!(
            entry.playstation_prompts
                && entry.dualsense_adaptive_triggers
                && entry.dualsense_haptics
        );
        assert!(cargo_article(&json!({"cargoquery": []})).unwrap().is_none());
        assert!(cargo_article(&json!({"error": {"code": "invalidquery"}})).is_err());
        assert!(
            cargo_article(&json!({"cargoquery": [{}, {}]}))
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn cargo_permission_error_falls_back_to_public_id_then_article() {
        let steps = std::cell::RefCell::new(Vec::new());
        let mut denied = false;
        let get = |query: &str| {
            steps.borrow_mut().push(query.to_owned());
            Ok(if query.starts_with("action=cargoquery") {
                assert!(query.contains("tables=Input,Game"));
                assert!(query.contains("Steam_AppID%20HOLDS%20%22620%22"));
                json!({"error": {"code": "permissiondenied"}})
            } else if query == "action=idlookup&field=steamappid&value=620" {
                json!({"idlookup": [{"title": {"Page": "Fixture & Two"}}]})
            } else {
                assert_eq!(
                    query,
                    "action=parse&redirects=1&prop=wikitext&page=Fixture%20%26%20Two"
                );
                serde_json::from_str(include_str!("fixtures/pcgamingwiki-input-article.json"))
                    .unwrap()
            })
        };
        let entry = lookup(&Lookup::Steam(620), &mut denied, get)
            .unwrap()
            .unwrap();
        assert_eq!(
            entry.controllers.devices,
            [
                Device::Dualsense,
                Device::DualsenseEdge,
                Device::Dualshock4,
                Device::Xbox,
                Device::Xbox360
            ]
        );
        assert_eq!(entry.page, "Example Game");
        assert_eq!(entry.controllers.level, Some(SupportLevel::Full));
        assert!(entry.playstation_prompts);
        assert!(!entry.dualsense_adaptive_triggers && !entry.dualsense_haptics);
        assert!(denied);
        assert_eq!(steps.borrow().len(), 3);
        lookup(&Lookup::Title("Fixture & Two".into()), &mut denied, get).unwrap();
        assert_eq!(steps.borrow().len(), 4);
    }

    #[test]
    fn article_requires_models_for_limited_playstation_and_qualifies_hd_haptics() {
        let parsed = |input: &str| {
            parse_article(&json!({"parse": {"title": "Fixture", "wikitext": input}}))
                .unwrap()
                .unwrap()
        };
        let entry = parsed(concat!(
            "<!-- {{Input|playstation controllers=true}} -->",
            "{{Input|playstation controllers=limited",
            "|controller support notes={{Note|playstation controllers=true}} [[One|Two]]",
            "|haptic feedback hd=true|haptic feedback hd controller models=Switch Pro}}"
        ));
        assert!(entry.controllers.devices.is_empty());
        assert!(!entry.dualsense_haptics);
        let edge = parsed(concat!(
            "{{Input|haptic feedback hd=limited",
            "|haptic feedback hd controller models=DualSense Edge}}"
        ));
        assert_eq!(edge.controllers.devices, [Device::DualsenseEdge]);
        assert!(edge.dualsense_haptics);
    }

    #[test]
    fn cache_refresh_feeds_resolution_and_keeps_the_last_success_on_failure() {
        use myinput::arrival::EmulatorKind as E;
        let data = tempfile::tempdir().unwrap();
        let game = LibraryGame {
            id: "fixture".into(),
            source: "local".into(),
            source_id: "fixture".into(),
            name: "Fixture & Two".into(),
            identity: None,
            ids: vec![],
            installed: true,
            controllers: None,
            launch_ready: true,
            readiness_reason: String::new(),
        };
        let target = Lookup::for_game(&game).unwrap();
        let file = target.path(data.path());
        let mut denied = true;
        let calls = std::cell::Cell::new(0);
        let get = |_: &str| {
            calls.set(calls.get() + 1);
            if calls.get() == 1 {
                Ok(
                    serde_json::from_str(include_str!("fixtures/pcgamingwiki-input-article.json"))
                        .unwrap(),
                )
            } else {
                bail!("fixture failure")
            }
        };
        let kinds = || crate::controller_support::for_game(data.path(), &game.id, &game);
        assert!(kinds().is_empty());
        refresh(&file, &target, 100, &mut denied, get);
        assert_eq!(
            kinds(),
            [
                E::Xbox,
                E::Xbox360,
                E::Dualsense,
                E::DualsenseEdge,
                E::Dualshock4
            ]
        );
        refresh(&file, &target, 100 + REFRESH - 1, &mut denied, get);
        assert_eq!(calls.get(), 1);
        refresh(&file, &target, 100 + REFRESH, &mut denied, get);
        assert_eq!(calls.get(), 2);
        assert_eq!(
            kinds(),
            [
                E::Xbox,
                E::Xbox360,
                E::Dualsense,
                E::DualsenseEdge,
                E::Dualshock4
            ]
        );
        refresh(&file, &target, 100 + REFRESH + RETRY - 1, &mut denied, get);
        assert_eq!(calls.get(), 2);
    }

    #[test]
    fn cache_is_versioned_private_refreshes_and_refuses_corruption_and_links() {
        let dir = tempfile::tempdir().unwrap();
        let file = Lookup::Steam(620).path(dir.path());
        assert!(Cache::read(&file).is_none());
        let mut cache = Cache {
            version: VERSION,
            checked_at: 123,
            retry: false,
            article: None,
        };
        cache.write(&file).unwrap();
        let stored = Cache::read(&file).unwrap();
        assert_eq!(stored, cache);
        assert!(stored.fresh(123 + REFRESH - 1));
        assert!(!stored.fresh(123 + REFRESH));
        assert!(!stored.fresh(122));
        assert_eq!(
            std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            std::fs::metadata(file.parent().unwrap())
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
        cache.retry = true;
        assert!(cache.fresh(123 + RETRY - 1));
        assert!(!cache.fresh(123 + RETRY));
        cache.version = VERSION - 1;
        cache.write(&file).unwrap();
        assert!(Cache::read(&file).is_none());
        std::fs::write(&file, b"broken").unwrap();
        assert!(Cache::read(&file).is_none());
        cache.version = VERSION;
        cache.write(&file).unwrap();
        assert_eq!(Cache::read(&file).unwrap(), cache);
        let link = file.with_extension("link");
        symlink(&file, &link).unwrap();
        assert!(Cache::read(&link).is_none());
        assert!(cache.write(&link).is_err());
        assert!(link.is_symlink());
    }

    #[tokio::test(start_paused = true)]
    async fn a_round_reads_the_cache_only_when_something_can_be_due() {
        use crate::host_library::{HostLibrary, InProcessLibrary, LibraryInputs};
        use std::sync::atomic::{AtomicU64, Ordering::SeqCst};
        const START: u64 = 100 * REFRESH;
        static NOW: AtomicU64 = AtomicU64::new(START);
        let clock: fn() -> u64 = || NOW.load(SeqCst);
        let offline: fn(&str) -> Result<Value> = |_| bail!("fixture failure");
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        // An empty Steam root keeps the scan off this machine's real Steam libraries.
        let inputs = LibraryInputs {
            launcher_ini: root.join("kyty.ini"),
            local_games: root.join("config/local-games.json"),
            extensions: root.join("extensions"),
            data_home: root.join("data"),
        };
        let ini = format!("[Launcher]\nsteam_roots={}\n", root.join("none").display());
        fs::write(&inputs.launcher_ini, ini).unwrap();
        fs::create_dir_all(root.join("config")).unwrap();
        let games = json!({"games": [{"key": "one", "name": "Fixture game",
            "executable": root.join("game"), "cwd": root}]});
        fs::write(&inputs.local_games, games.to_string()).unwrap();
        let library = InProcessLibrary::new(HostLibrary::new(inputs, Default::default()));

        let data = root.join("cache");
        let entry = |checked_at| Cache {
            version: VERSION,
            checked_at,
            retry: false,
            article: None,
        };
        let game = Lookup::Title("Fixture game".into()).path(&data);
        entry(START).write(&game).unwrap();
        let orphan = Lookup::Steam(1).path(&data);
        let (mut rest, mut denied) = (None, false);
        assert!(!round(&library, &data, &mut rest, &mut denied, clock, offline).await);
        library.reload().await;
        // Only a full look removes the entry of a game that is gone.
        let mut looks = async || {
            entry(START).write(&orphan).unwrap();
            assert!(round(&library, &data, &mut rest, &mut denied, clock, offline).await);
            !orphan.exists()
        };
        assert!(looks().await, "the first round");
        NOW.store(START + 60, SeqCst);
        assert!(!looks().await, "nothing changed");
        library.reload().await;
        assert!(looks().await, "the library was read again");
        assert!(!looks().await);
        NOW.store(START + 59, SeqCst);
        assert!(looks().await, "the clock was set back");
        NOW.store(START + 59 + RESCAN - 1, SeqCst);
        assert!(!looks().await);
        NOW.store(START + 59 + RESCAN, SeqCst);
        assert!(looks().await, "an hour passed");

        // The entry expires in 100 seconds; its lookup fails and is due again in an hour.
        let now = START + 59 + RESCAN;
        entry(now + 100 - REFRESH).write(&game).unwrap();
        library.reload().await;
        assert!(looks().await);
        NOW.store(now + 99, SeqCst);
        assert!(!looks().await);
        NOW.store(now + 100, SeqCst);
        assert!(looks().await, "the entry expired");
        let failed = Cache::read(&game).unwrap();
        assert!(failed.retry && failed.checked_at == now + 100);
        NOW.store(now + 160, SeqCst);
        assert!(!looks().await, "a failed lookup waits for its retry");
        NOW.store(now + 100 + RETRY, SeqCst);
        assert!(looks().await);

        // The network corrects a clock that ran ahead while a lookup runs.
        let corrected: fn(&str) -> Result<Value> = |_| {
            NOW.store(START, SeqCst);
            bail!("fixture failure")
        };
        entry(0).write(&game).unwrap();
        library.reload().await;
        assert!(round(&library, &data, &mut rest, &mut denied, clock, corrected).await);
        NOW.store(START + 60, SeqCst);
        entry(START).write(&orphan).unwrap();
        assert!(round(&library, &data, &mut rest, &mut denied, clock, offline).await);
        assert!(!orphan.exists(), "the corrected clock leads to a look");
        let retried = Cache::read(&game).unwrap();
        assert_eq!(
            retried.checked_at,
            START + 60,
            "an entry from the future is stale"
        );
    }

    #[test]
    fn cache_prunes_removed_games_and_leaves_unrelated_entries() {
        let data = tempfile::tempdir().unwrap();
        let root = data.path();
        prune(root, &BTreeSet::new()).unwrap();
        let keep = Lookup::Steam(620).path(root);
        let removed_steam = Lookup::Steam(1).path(root);
        let removed_title = Lookup::Title("A former title".into()).path(root);
        let unrelated = root.join(CACHE_DIR).join("notes.json");
        let link = Lookup::Steam(2).path(root);
        let cache = Cache {
            version: VERSION,
            checked_at: 100,
            retry: false,
            article: None,
        };
        for path in [&keep, &removed_steam, &removed_title] {
            cache.write(path).unwrap();
        }
        fs::write(&unrelated, b"notes").unwrap();
        symlink(&keep, &link).unwrap();
        prune(root, &BTreeSet::from([keep.clone()])).unwrap();
        assert!(Cache::read(&keep).is_some());
        assert!(!removed_steam.exists() && !removed_title.exists());
        assert!(unrelated.is_file() && link.is_symlink());

        let other = tempfile::tempdir().unwrap();
        symlink(root.join(CACHE_DIR), other.path().join(CACHE_DIR)).unwrap();
        assert!(prune(other.path(), &BTreeSet::new()).is_err());
        assert!(Cache::read(&keep).is_some());
    }
}
