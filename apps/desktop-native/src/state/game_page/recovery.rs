//! Structured launch refusals. Only the host's protocol markers and typed codes select actions.
use super::*;
use crate::i18n::{later, tr, tr_with};
use crate::state::launch::{ChoiceAction, LaunchChoice};

#[derive(Clone, Debug, Default)]
pub struct Recovery {
    pub job: Option<String>,
    pub job_message: Option<String>,
    pub downloaded: bool,
    pub checking: bool,
    pub details: bool,
    pub error: Option<String>,
    pub suggestion: Option<Value>,
    pub alternative: Option<String>,
    pub alternative_name: String,
    pub family: String,
    pub version: String,
    pub requirement: Option<&'static str>,
    pub plain_retry: bool,
    pub display: Option<Display>,
}

fn marked(message: &str, marker: &str) -> Option<Value> {
    let body = message.split_once(marker)?.1.lines().next()?.trim();
    if body.len() > 2048 {
        return None;
    }
    serde_json::from_str(body).ok()
}
fn action(id: &str, label: &str, primary: bool) -> ChoiceAction {
    ChoiceAction {
        id: id.into(),
        label: label.into(),
        primary,
    }
}
fn choice(kind: &str, title: &str, actions: Vec<ChoiceAction>) -> LaunchChoice {
    LaunchChoice {
        kind: kind.into(),
        title: title.into(),
        actions,
        detail: None,
        backup_failed: false,
        backed_up: false,
    }
}
fn version(v: &Value) -> Option<String> {
    let id = v["id"].as_str()?;
    if id.is_empty()
        || id.len() > 160
        || !id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_.-".contains(&c))
    {
        return None;
    }
    for field in ["name", "version", "family"] {
        let word = v[field].as_str()?;
        if word.is_empty()
            || word.encode_utf16().count() > 120
            || word.chars().any(|c| c.is_ascii_control())
        {
            return None;
        }
    }
    let name = v["name"].as_str()?;
    let number = v["version"].as_str()?;
    Some(if name.contains(number) {
        name.into()
    } else {
        format!("{name} {number}")
    })
}
fn runtime(v: &Value, game: &Game, r: &mut Recovery) -> Option<LaunchChoice> {
    if v["gameId"] != game.id
        || game.id.len() != 64
        || !game
            .id
            .bytes()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
    {
        return None;
    }
    let failed = &v["failed"];
    let label = version(failed)?;
    let reason = match v["observedFailure"].as_str()? {
        "process-start" => later("{tool} could not start the game."),
        "process-exit" => later("{tool} ended with an error."),
        _ => return None,
    };
    let mut actions = vec![];
    let alt = v.get("alternative")?;
    if !alt.is_null() {
        if failed["family"] != alt["family"] || failed["id"] == alt["id"] {
            return None;
        }
        r.alternative_name = version(alt)?;
        actions.push(action(
            "runtime-try",
            &tr_with("Try {version}", &[("version", &r.alternative_name)]),
            true,
        ));
        r.alternative = Some(alt["id"].as_str()?.into());
    }
    r.family = failed["family"].as_str()?.into();
    r.version = failed["version"].as_str()?.into();
    actions.extend([
        action("runtime-more", tr("Other versions"), false),
        action("back", tr("Cancel"), false),
    ]);
    Some(choice(
        "runtime",
        &tr_with(reason, &[("tool", &label)]),
        actions,
    ))
}

fn side(v: &Value, field: &str) -> String {
    let bytes = v["bytes"]
        .as_u64()
        .filter(|b| *b <= 9_007_199_254_740_991)
        .unwrap_or(0) as f64;
    let size = if bytes < 1048576. {
        format!("{:.1} KB", bytes / 1024.)
    } else {
        format!("{:.1} MB", bytes / 1048576.)
    };
    if let Some(t) = v[field].as_u64().filter(|t| *t <= 253_402_300_799) {
        format!(
            "{} · {size}",
            crate::state::game_panel::source::backup_date(&json!({"created":t}))
        )
    } else {
        size
    }
}

fn cloud(f: &Failure, facts: &Value, host: Option<&str>, r: &mut Recovery) -> Option<LaunchChoice> {
    let marked = marked(&f.message, "cloud-action-required:");
    let (v, state, code) = if let Some(v) = &marked {
        let code = v["code"].as_str()?;
        if code.is_empty()
            || code.len() > 80
            || !code.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
        {
            return None;
        }
        (v, v["state"].as_str()?, code)
    } else {
        host?;
        let state = match f.code.as_deref()? {
            "cloud-conflict" => "conflict",
            "cloud-unavailable" => "unavailable",
            _ => return None,
        };
        (facts, state, facts["reason"].as_str().unwrap_or(state))
    };
    if !matches!(
        state,
        "failed" | "unavailable" | "conflict" | "pending_upload" | "syncing"
    ) {
        return None;
    }
    let legacy = host.is_some() && marked.is_some();
    let sides = !legacy
        && state == "conflict"
        && if marked.is_some() {
            v["choice"] == "cloud_conflict"
        } else {
            v["local"].is_object() && v["remote"].is_object()
        };
    let here = host.unwrap_or(tr("this host"));
    let title = if sides {
        let account = v["account"]
            .as_str()
            .and_then(|s| s.strip_prefix("Steam account …"))
            .filter(|s| s.len() == 4 && s.bytes().all(|b| b.is_ascii_digit()));
        if let Some(n) = account {
            tr_with(
                "{host} has progress from Steam account …{n}.",
                &[("host", &host.unwrap_or(tr("This host"))), ("n", &n)],
            )
        } else {
            tr_with(
                "Cloud and {host} have different progress.",
                &[("host", &here)],
            )
        }
    } else {
        match code{
 "download_interrupted"|"transfer_direction_unknown"=>tr("The last Cloud download was interrupted. The saves here may be incomplete. Retry before playing, or use the saves here.").into(),
 "mygs_progress_unfinished"=>tr("MyGS has unfinished Cloud progress for this game.").into(),
 "mygs_progress_close_steam"=>tr("Close Steam to retry MyGS Cloud, or use Steam's saves.").into(),
 "download_interrupted_close_steam"=>tr("The last Cloud download was interrupted. Close Steam, then retry.").into(),
 "official_client_version_unsupported"=>tr_with("MyGS cannot check Cloud with this Steam version. Retry after an update, or play with the saves on {host}.", &[("host", &here)]),
 "conflict_changed"=>tr("Cloud changed. Retry to check it again.").into(),
 _=>match state{
 "pending_upload"=>tr("Progress is saved here. Its last Cloud upload is still pending.").into(),
 "conflict"=>tr("Local and Cloud progress differ.").into(),
 "unavailable"=>tr_with("Cloud is not available for this game. Playing uses the saves on {host} and may start with no progress.", &[("host", &here)]),
 _=>tr("Cloud sync did not finish. Retry, or play with the saves here.").into()
 }
 }
    };
    let allowed = v["actions"].as_array()?;
    let order: &[&str] = if legacy {
        &["cloud-retry"]
    } else if sides {
        &["cloud-use-remote", "cloud-use-local"]
    } else {
        &[
            "cloud-retry",
            "cloud-use-local",
            "cloud-use-remote",
            "cloud-local",
            "cloud-steam",
        ]
    };
    let mut actions = vec![];
    for &id in order {
        if !allowed.iter().any(|a| a == id) || (state != "conflict" && id.starts_with("cloud-use-"))
        {
            continue;
        }
        let label = match id {
            "cloud-retry" => tr("Retry").into(),
            "cloud-use-local" => tr_with("Use {host}", &[("host", &here)]),
            "cloud-use-remote" => tr("Use Cloud").into(),
            "cloud-local" => tr("Play without Cloud").into(),
            _ => tr("Use Steam's saves").into(),
        };
        actions.push(action(id, &label, actions.is_empty()));
    }
    if actions.is_empty() && !legacy {
        return None;
    }
    r.plain_retry = legacy;
    // Progress is never replaced by a hasty press: then the way out is filled and focused.
    let stay = actions.first().is_some_and(ChoiceAction::replaces_progress);
    if stay {
        actions[0].primary = false;
    }
    actions.push(action("back", tr("Cancel"), stay));
    // Said once for the whole question, so only when it holds for every side on offer.
    let kept = |a: &ChoiceAction| {
        let mut ids = v["backup"].as_array().into_iter().flatten();
        ids.any(|id| *id == a.id.as_str())
    };
    let mut sides_offered = actions
        .iter()
        .filter(|a| a.id.starts_with("cloud-use-"))
        .peekable();
    let backed_up = sides_offered.peek().is_some() && sides_offered.all(kept);
    let mut result = choice("cloud", &title, actions);
    result.backed_up = backed_up;
    // All three come before the transfer; a transfer that fails has codes of its own (`sync_*`).
    result.backup_failed = matches!(
        code,
        "conflict_preservation_failed"
            | "conflict_preservation_unavailable"
            | "conflict_preservation_timeout"
    );
    if sides {
        result.detail = Some(tr_with(
            "Cloud: {cloud} · {host}: {local}",
            &[
                ("cloud", &side(&v["remote"], "saved")),
                ("host", &host.unwrap_or(tr("This host"))),
                ("local", &side(&v["local"], "saved")),
            ],
        ))
    }
    Some(result)
}

fn epic_update_label(bytes: Option<u64>) -> String {
    bytes.filter(|&n| n > 0).map_or_else(
        || tr("Update and play").into(),
        |bytes| {
            tr_with(
                "Update and play (up to {size})",
                &[(
                    "size",
                    &crate::state::downloads::size_label(bytes as f64, false),
                )],
            )
        },
    )
}

fn epic_choice(game: &Game, failure: &Failure, facts: &Value) -> Option<launch::LaunchChoice> {
    let source: String = game
        .source
        .bytes()
        .filter(u8::is_ascii_alphanumeric)
        .map(|byte| char::from(byte.to_ascii_lowercase()))
        .collect();
    if game.host_id != "local"
        || !matches!(source.as_str(), "epic" | "epicgames" | "epicgamesstore")
    {
        return None;
    }
    match failure.code.as_deref() {
        Some("connection-required") if facts["choice"] == "epic_connection" => Some(choice(
            "epic_connection",
            tr("This game needs a connection"),
            vec![
                action("retry", tr("Retry"), true),
                action("back", tr("Cancel"), false),
            ],
        )),
        Some("update-required") => {
            let label = epic_update_label(game.raw["update_size"].as_u64());
            let mut actions = vec![action("epic-update-and-play", &label, true)];
            if facts["actions"]
                .as_array()
                .is_some_and(|actions| actions.iter().any(|id| id == "epic-play-offline"))
            {
                actions.push(action("epic-play-offline", tr("Play offline"), false));
            }
            actions.push(action("cancel", tr("Cancel"), false));
            Some(choice("epic_update", tr("Update available"), actions))
        }
        _ => None,
    }
}

impl GamePage {
    pub(super) fn epic_update_size(&self) -> Option<Request> {
        let launch = self.launch.as_ref()?;
        let last = self.last.as_ref()?;
        if launch.choice.as_ref()?.kind != "epic_update" || launch.game != last.game.key() {
            return None;
        }
        let store = self
            .store_of(&last.game)
            .and_then(|s| s["identity"]["id"].as_str())
            .or_else(|| last.game.text("store"))
            .unwrap_or("epic");
        Some(request(
            Then::EpicUpdateSize(launch.game.clone()),
            "store.library",
            json!({"store":store}),
        ))
    }

    pub(super) fn apply_epic_size(&mut self, key: &str, games: &Value) {
        let Some(id) = self
            .last
            .as_ref()
            .filter(|l| l.game.key() == key)
            .and_then(|l| store_game_id(&l.game))
        else {
            return;
        };
        let Some(size) = games
            .as_array()
            .into_iter()
            .flatten()
            .find(|g| g["id"] == id && g["install"] == "update_available")
            .and_then(|g| g["update_size"].as_u64())
            .filter(|&n| n > 0)
        else {
            return;
        };
        if let Some(choice) = self
            .launch
            .as_mut()
            .filter(|l| l.game == key)
            .and_then(|l| l.choice.as_mut())
            && choice.kind == "epic_update"
            && let Some(action) = choice
                .actions
                .iter_mut()
                .find(|a| a.id == "epic-update-and-play")
        {
            action.label = epic_update_label(Some(size));
        }
    }

    /// Holds a refusal back while its question is looked for (`refused_launch`).
    pub(super) fn may_be_asked(&mut self, failure: &Failure, facts: &Value) -> bool {
        if failure.code.as_deref() != Some("runtime-required") || self.last.is_none() {
            return false;
        }
        self.busy = true;
        self.held.get_or_insert_with(|| Held {
            failure: failure.clone(),
            facts: facts.clone(),
            sought: false,
        });
        true
    }

    /// The host and game of a refused launch whose question is to be looked for, once.
    pub fn refused_launch(&mut self) -> Option<(String, String)> {
        let refused = self.held.as_mut().filter(|r| !r.sought)?;
        refused.sought = true;
        let game = &self.last.as_ref()?.game;
        Some((game.host_id.clone(), game.id.clone()))
    }

    /// The question takes the refusal's place; without one the refusal shows.
    pub fn question_sought(&mut self, asked: bool) {
        let Some(refused) = self.held.take() else {
            return;
        };
        self.busy = false;
        if asked {
            self.launch = None;
        } else if !self.recover(&refused.failure, &refused.facts)
            && let Some(game) = self.last.as_ref().map(|l| l.game.clone())
        {
            self.launch_failed(refused.failure, &game.title, game.host_id == "local");
        }
    }

    pub(super) fn recover(&mut self, f: &Failure, facts: &Value) -> bool {
        let Some(last) = &self.last else { return false };
        let game = &last.game;
        let Some(strip) = self
            .launch
            .as_mut()
            .filter(|s| s.game == game.key() && s.choice.is_none())
        else {
            return false;
        };
        let mut r = Recovery::default();
        let host = (game.host_id != "local")
            .then_some(self.launch_host.as_deref().unwrap_or(tr("the host")));
        let offer = if let Some(v) = marked(&f.message, "runtime-attempt-failed:") {
            runtime(&v, game, &mut r)
        } else if let Some(c) = cloud(f, facts, host, &mut r) {
            Some(c)
        } else if let Some(c) = epic_choice(game, f, facts) {
            Some(c)
        } else if game.source.eq_ignore_ascii_case("steam") {
            match f.code.as_deref() {
                Some("standalone-failed") => {
                    let mut actions = vec![action("play-steam", tr("Play through Steam"), true)];
                    if host.is_none() {
                        actions.push(action(
                            "always-steam",
                            tr("Always use Steam for this game"),
                            false,
                        ))
                    }
                    actions.push(action("cancel", tr("Cancel"), false));
                    Some(choice(
                        "route_fallback",
                        tr("Didn't start with MyGS. Play through Steam?"),
                        actions,
                    ))
                }
                Some(code @ ("signin-required" | "environment-required" | "runtime-required")) => {
                    let (kind, title, label) = match code {
                        "signin-required" => (
                            "signin",
                            tr("Sign in to Steam to play."),
                            tr("Sign in to Steam"),
                        ),
                        "runtime-required" => (
                            "runtime",
                            tr("Steam support is not set up."),
                            tr("Download Steam support"),
                        ),
                        _ => (
                            "environment",
                            tr("This game needs its own Windows setup."),
                            tr("Open Maintenance"),
                        ),
                    };
                    r.requirement = Some(kind);
                    Some(choice(
                        "steam_requirement",
                        title,
                        vec![
                            action("resolve", label, true),
                            action("back", tr("Cancel"), false),
                        ],
                    ))
                }
                _ => None,
            }
        } else {
            None
        };
        if let Some(offer) = offer {
            strip.choice = Some(offer);
            self.recovery = r;
            true
        } else {
            false
        }
    }
    pub(super) fn relaunch(
        &mut self,
        display: Option<Display>,
        field: &str,
        value: &str,
    ) -> Vec<Request> {
        self.launch = None;
        let mut requests = self.again(None, display);
        if !field.is_empty()
            && let Some(start) = requests.first_mut()
        {
            start.payload[field] = json!(value)
        }
        requests
    }
    pub(super) fn choose_recovery(&mut self, id: &str, display: Option<Display>) -> Vec<Request> {
        let Some(strip) = self.launch.as_ref() else {
            return vec![];
        };
        let Some(offer) = strip.choice.as_ref() else {
            return vec![];
        };
        if self.busy || !offer.actions.iter().any(|a| a.id == id) {
            return vec![];
        }
        let Some(last) = &self.last else {
            return vec![];
        };
        let game = &last.game;
        match id {
            "back" | "cancel" => {
                self.launch = None;
                vec![]
            }
            "play-steam" => self.relaunch(display, "steamBackend", "hybrid"),
            "always-steam" => {
                let Some(app_id) = store_game_id(game) else {
                    return vec![];
                };
                self.busy = true;
                self.recovery.display = display;
                vec![request(
                    Then::Policy(game.key()),
                    "steam.game-policy.save",
                    json!({"appId":app_id,"backend":"hybrid"}),
                )]
            }
            "runtime-try" => {
                let Some(id) = self.recovery.alternative.clone() else {
                    return vec![];
                };
                self.trial = Some(Trial {
                    game: game.key(),
                    runner: id.clone(),
                    label: self.recovery.alternative_name.clone(),
                    launched: false,
                });
                self.relaunch(display, "runtimeRunnerId", &id)
            }
            "retry" => self.relaunch(display, "", ""),
            "epic-update-and-play" | "epic-play-offline" => {
                self.relaunch(display, "launchAction", id)
            }
            s if s.starts_with("cloud-") => self.relaunch(
                display,
                if self.recovery.plain_retry {
                    ""
                } else {
                    "launchAction"
                },
                s,
            ),
            _ => vec![],
        }
    }
}

impl GamePage {
    pub(super) fn recovered(&mut self, then: Then, result: Result<Value, Value>) -> Vec<Request> {
        self.busy = false;
        let key = match &then {
            Then::Policy(k) | Then::Suggestion(k) | Then::InstallTool(k) => k,
            _ => return vec![],
        };
        let Some(strip) = self.launch.as_mut().filter(|l| l.game == *key) else {
            return vec![];
        };
        let reply = match result {
            Ok(v) if v["ok"] != false => v,
            Ok(e) | Err(e) => {
                if matches!(then, Then::Suggestion(_) | Then::InstallTool(_)) {
                    self.recovery.error = Some(sentence(&e))
                } else {
                    strip.choice = Some(launch::failure_choice(&sentence(&e)))
                }
                return vec![];
            }
        };
        match then {
            Then::Policy(_) => {
                return self.relaunch(self.recovery.display, "steamBackend", "hybrid");
            }
            Then::Suggestion(_) => {
                let suggestion = &reply["alternative"];
                self.recovery.suggestion = (suggestion["kind"].is_string()
                    && suggestion["version"].is_string())
                .then(|| suggestion.clone());
                self.recovery.error = self
                    .recovery
                    .suggestion
                    .is_none()
                    .then(|| tr("No other release found").into());
            }
            Then::InstallTool(_) => {
                self.recovery.downloaded = false;
                self.recovery.job_message = reply["message"].as_str().map(str::to_owned);
                self.recovery.job = reply["id"].as_str().map(str::to_owned);
                self.recovery.error = self
                    .recovery
                    .job
                    .is_none()
                    .then(|| tr("Could not queue download").into());
                return self.poll_tool();
            }
            _ => {}
        }
        vec![]
    }
}

pub struct Trial {
    pub game: String,
    pub runner: String,
    pub label: String,
    pub launched: bool,
}
impl GamePage {
    pub fn poll_tool(&mut self) -> Vec<Request> {
        if self.recovery.checking {
            return vec![];
        }
        let (Some(id), Some(l)) = (&self.recovery.job, &self.launch) else {
            return vec![];
        };
        if !l.choice.as_ref().is_some_and(|c| c.kind == "runtime") {
            return vec![];
        }
        self.recovery.checking = true;
        vec![request(
            Then::ToolStatus(l.game.clone(), id.clone()),
            "compatibility.runtime-jobs",
            json!({}),
        )]
    }
    fn current_tool(&self, key: &str, id: &str) -> bool {
        self.recovery.job.as_deref() == Some(id)
            && self.launch.as_ref().is_some_and(|l| {
                l.game == key && l.choice.as_ref().is_some_and(|c| c.kind == "runtime")
            })
    }
    pub(super) fn tool_status(
        &mut self,
        key: String,
        id: String,
        reply: Result<Value, Value>,
    ) -> Vec<Request> {
        if !self.current_tool(&key, &id) {
            return vec![];
        }
        self.recovery.checking = false;
        let Ok(v) = reply else {
            self.recovery.error = Some(tr("Could not check download").into());
            return vec![];
        };
        if let Some(job) = v["jobs"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|j| j["id"] == id)
        {
            match job["state"].as_str() {
                Some("failed" | "cancelled") => {
                    self.recovery.job = None;
                    self.recovery.error = Some(tr("Download did not finish").into());
                    return vec![];
                }
                Some("completed") => {}
                _ => return vec![],
            }
        }
        self.recovery.checking = true;
        vec![request(
            Then::InstalledTools(key, id),
            "compatibility.runners",
            json!({}),
        )]
    }
    pub(super) fn installed_tools(&mut self, key: String, id: String, reply: Result<Value, Value>) {
        if !self.current_tool(&key, &id) {
            return;
        }
        self.recovery.checking = false;
        let (Some(suggestion), Ok(v)) = (&self.recovery.suggestion, reply) else {
            return;
        };
        let Some(runner) = v["runners"].as_array().into_iter().flatten().find(|r| {
            r["version"] == suggestion["version"]
                && (r["family"] == self.recovery.family || r["kind"] == suggestion["kind"])
                && version(r).is_some()
        }) else {
            return;
        };
        let Some(choice) = self.launch.as_mut().and_then(|l| l.choice.as_mut()) else {
            return;
        };
        self.recovery.job = None;
        self.recovery.downloaded = true;
        self.recovery.job_message = None;
        self.recovery.suggestion = None;
        self.recovery.error = None;
        self.recovery.alternative = runner["id"].as_str().map(str::to_owned);
        choice.actions.insert(
            0,
            action(
                "runtime-try",
                &tr_with(
                    "Try {version}",
                    &[("version", &version(runner).unwrap_or_default())],
                ),
                true,
            ),
        )
    }
    pub fn keep_runtime(&mut self, g: &Game) -> Vec<Request> {
        let Some(t) = self
            .trial
            .as_ref()
            .filter(|t| t.game == g.key() && t.launched && !self.busy && g.host_id == "local")
        else {
            return vec![];
        };
        self.busy = true;
        vec![request(
            Then::KeepRuntime(g.key(), t.runner.clone()),
            "compatibility.game.keep-runtime",
            json!({"gameId":g.id,"runnerId":t.runner}),
        )]
    }
}
