//! Local, allowlisted diagnostics. Never collect payloads, error messages or logs.
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, VecDeque},
    io::Write,
    os::unix::fs::PermissionsExt,
    path::Path,
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

const MAX_EVENTS: usize = 64;
const PREVIEW_LIFETIME: Duration = Duration::from_secs(5 * 60);
static RECORDER: OnceLock<Mutex<Recorder>> = OnceLock::new();

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Preview {
    pub preview_id: String,
    pub json: String,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
enum Category {
    Desktop,
    Steam,
    Epic,
    Runtime,
    Host,
    Other,
}

impl Category {
    fn for_operation(operation: &str) -> Self {
        match operation.split('.').next().unwrap_or("") {
            "app" | "window" => Self::Desktop,
            "steam" => Self::Steam,
            "epic" => Self::Epic,
            "compatibility" | "extensions" => Self::Runtime,
            "backend" | "receiver" | "hosting" | "pairing" | "session" => Self::Host,
            _ => Self::Other,
        }
    }
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
enum ExecutionBackend {
    Hybrid,
    Standalone,
}
#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
enum ErrorCode {
    RuntimeProcessStart,
    RuntimeProcessExit,
    CloudSyncFailed,
    CloudUnavailable,
    CloudConflict,
    CloudTimeout,
    CloudInterrupted,
    PendingUpload,
    SigninUnavailable,
    SigninRateLimited,
    SigninRejected,
    CredentialStoreUnavailable,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SessionFacts {
    game_id: String,
    backend: ExecutionBackend,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct FailureFacts {
    code: ErrorCode,
    game_id: Option<String>,
    /// A Proton family id (families.toml), `proton`, `wine`, `wine-ge` or `other`.
    runner_family: Option<String>,
    runner_version: Option<String>,
}
/// Only these derived fields survive the request boundary. The payload is never retained.
pub struct RequestFacts {
    game_id: Option<String>,
    poll: bool,
}
impl RequestFacts {
    pub fn from_request(operation: &str, payload: Option<&Value>) -> Self {
        let game_id = (operation == "receiver.start")
            .then(|| {
                payload
                    .and_then(|p| p["gameId"].as_str())
                    .and_then(safe_game_id)
            })
            .flatten();
        let poll = matches!(
            operation,
            "status"
                | "library"
                | "metrics"
                | "profiles.list"
                | "compatibility.config.get"
                | "compatibility.game.get"
                | "compatibility.runners"
                | "compatibility.runtime-releases"
                | "receiver.status"
                | "steam.status"
                | "downloads.activity"
                | "steam.cloud.pending"
                | "steam.runtime.status"
                | "app.update-status"
                | "compatibility.runtime-jobs"
                | "steam.native-saves.status"
                | "local.installer.status"
                | "jobs.list"
                | "store.list"
                | "store.account"
                | "store.library"
                | "page.get"
                | "store.web-sign-in.status"
        ) || (operation == "store.sign-in"
            && payload.is_some_and(|p| p["input"]["input"] == "continue"))
            || (operation == "feature"
                && payload
                    .and_then(|p| p["method"].as_str())
                    .is_none_or(|method| matches!(method, "GET" | "HEAD")))
            || (operation == "control" && payload.is_some_and(|p| p["type"] == "status"));
        Self { game_id, poll }
    }
}
fn safe_game_id(value: &str) -> Option<String> {
    (value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()))
    .then(|| value.into())
}
fn safe_runner_version(value: &str) -> Option<String> {
    if value.len() > 64 {
        return None;
    }
    let value = value.trim();
    if value.eq_ignore_ascii_case("experimental") {
        return Some("experimental".into());
    }
    if value.eq_ignore_ascii_case("hotfix") {
        return Some("hotfix".into());
    }
    // A Wine build's name, then a Proton family's tag prefix (families.toml) or a plain one.
    let rest = ["Wine-", "wine-lutris-"]
        .iter()
        .find_map(|prefix| value.strip_prefix(prefix))
        .unwrap_or(value);
    let body = mygs_runners::families()
        .iter()
        .map(|family| family.tag_prefix.as_str())
        .chain(["GE-", "Proton-", "wine-", "Wine-", "v"])
        .find_map(|prefix| rest.strip_prefix(prefix))
        .unwrap_or(rest);
    let mut count = 0;
    for component in body.split(['.', '-', '_']) {
        count += 1;
        let number = component
            .strip_prefix("rc")
            .or_else(|| component.strip_prefix('r'))
            .unwrap_or(component);
        if number.is_empty() || number.len() > 8 || !number.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
    }
    (count <= 6 && !body.is_empty()).then(|| value.into())
}
fn structured(message: &str, marker: &str) -> Option<Value> {
    let start = message.find(marker)? + marker.len();
    let body = message[start..].lines().next()?.trim();
    (body.len() <= 4096)
        .then(|| serde_json::from_str(body).ok())
        .flatten()
}
fn failure_facts(message: &str, request: &RequestFacts) -> Option<FailureFacts> {
    let empty = |code| FailureFacts {
        code,
        game_id: request.game_id.clone(),
        runner_family: None,
        runner_version: None,
    };
    if let Some(value) = structured(message, "runtime-attempt-failed:") {
        let game_id = value["gameId"].as_str().and_then(safe_game_id)?;
        if request
            .game_id
            .as_ref()
            .is_some_and(|expected| expected != &game_id)
        {
            return None;
        }
        let code = match value["observedFailure"].as_str()? {
            "process-start" => ErrorCode::RuntimeProcessStart,
            "process-exit" => ErrorCode::RuntimeProcessExit,
            _ => return None,
        };
        let family = value["failed"]["family"].as_str()?;
        let family = if mygs_runners::family_by_id(family).is_some()
            || mygs_runners::OTHER_FAMILIES.contains(&family)
        {
            family.to_owned()
        } else {
            "other".to_owned()
        };
        return Some(FailureFacts {
            code,
            game_id: Some(game_id),
            runner_family: Some(family),
            runner_version: value["failed"]["version"]
                .as_str()
                .and_then(safe_runner_version),
        });
    }
    if let Some(value) = structured(message, "cloud-action-required:") {
        let code = match value["state"].as_str()? {
            "conflict" => ErrorCode::CloudConflict,
            "pending_upload" => ErrorCode::PendingUpload,
            "unavailable" => ErrorCode::CloudUnavailable,
            "failed" | "syncing" => match value["code"].as_str() {
                Some("sync_timeout") => ErrorCode::CloudTimeout,
                Some("sync_interrupted" | "sync_cancelled") => ErrorCode::CloudInterrupted,
                _ => ErrorCode::CloudSyncFailed,
            },
            _ => return None,
        };
        return Some(empty(code));
    }
    for (text, code) in [
        ("signin_rate_limited", ErrorCode::SigninRateLimited),
        (
            "Steam is limiting sign-ins. Wait and retry",
            ErrorCode::SigninRateLimited,
        ),
        ("signin_timeout", ErrorCode::SigninUnavailable),
        ("signin_unavailable", ErrorCode::SigninUnavailable),
        (
            "Steam sign-in is temporarily unavailable. Check the connection and retry",
            ErrorCode::SigninUnavailable,
        ),
        ("signin_credentials_rejected", ErrorCode::SigninRejected),
        (
            "credential_store_unavailable",
            ErrorCode::CredentialStoreUnavailable,
        ),
        (
            "Unlock the desktop keyring, then retry Steam",
            ErrorCode::CredentialStoreUnavailable,
        ),
    ] {
        if message.contains(text) {
            return Some(empty(code));
        }
    }
    None
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
enum EventCode {
    OperationSucceeded,
    OperationFailed,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Event {
    category: Category,
    code: EventCode,
    #[serde(skip_serializing_if = "Option::is_none")]
    error_code: Option<ErrorCode>,
}

#[derive(Default, Serialize)]
struct Count {
    succeeded: u32,
    failed: u32,
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct RuntimeAvailability {
    steam_helper: bool,
    epic_helper: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Report<'a> {
    schema_version: u8,
    app_version: &'static str,
    platform: &'static str,
    architecture: &'static str,
    backend: &'static str,
    // Presence is observed at startup. Backend/helper versions are not inferred
    // from arbitrary output/configuration. Validated launch-failure schemas can
    // separately report the version used by that failed attempt.
    backend_version: Option<&'static str>,
    steam_helper_version: Option<&'static str>,
    epic_helper_version: Option<&'static str>,
    frontend_ready: bool,
    tray_available: bool,
    runtime_available_at_startup: &'a RuntimeAvailability,
    counts: &'a BTreeMap<Category, Count>,
    events: &'a VecDeque<Event>,
    observed_session: &'a Option<SessionFacts>,
    last_failure: &'a Option<FailureFacts>,
}

struct CachedPreview {
    value: Preview,
    created: Instant,
}

#[derive(Default)]
struct Recorder {
    runtime: RuntimeAvailability,
    counts: BTreeMap<Category, Count>,
    events: VecDeque<Event>,
    preview: Option<CachedPreview>,
    observed_session: Option<SessionFacts>,
    last_failure: Option<FailureFacts>,
}

impl Recorder {
    fn record_event(
        &mut self,
        operation: &str,
        succeeded: bool,
        poll: bool,
        error_code: Option<ErrorCode>,
    ) {
        let category = Category::for_operation(operation);
        let count = self.counts.entry(category).or_default();
        let (total, code) = if succeeded {
            (&mut count.succeeded, EventCode::OperationSucceeded)
        } else {
            (&mut count.failed, EventCode::OperationFailed)
        };
        *total = total.saturating_add(1);
        if succeeded && poll {
            return;
        }
        if self.events.len() == MAX_EVENTS {
            self.events.pop_front();
        }
        self.events.push_back(Event {
            category,
            code,
            error_code,
        });
    }
    #[cfg(test)]
    fn record(&mut self, operation: &str, succeeded: bool) {
        self.record_event(
            operation,
            succeeded,
            RequestFacts::from_request(operation, None).poll,
            None,
        );
    }
    fn record_result(
        &mut self,
        operation: &str,
        request: &RequestFacts,
        result: &Result<Value, String>,
    ) {
        let mut failure = None;
        let mut embedded_error = false;
        match result {
            Err(error) => failure = failure_facts(error, request),
            Ok(value) => {
                if operation == "steam.status" {
                    let active = &value["active_session"];
                    let app = active["app_id"].as_str().and_then(|id| {
                        id.parse::<u32>()
                            .ok()
                            .filter(|n| *n > 0 && n.to_string() == id)
                    });
                    let backend = match active["backend"].as_str() {
                        Some("hybrid") => Some(ExecutionBackend::Hybrid),
                        Some("standalone") => Some(ExecutionBackend::Standalone),
                        _ => None,
                    };
                    self.observed_session = app.zip(backend).map(|(app, backend)| SessionFacts {
                        game_id: format!("{:x}", Sha256::digest(format!("steam:{app}"))),
                        backend,
                    });
                }
                if matches!(operation, "receiver.status" | "control" | "status") {
                    let error = value["error"]
                        .as_str()
                        .filter(|error| !error.is_empty())
                        .or_else(|| {
                            value["local_game_error"]
                                .as_str()
                                .filter(|error| !error.is_empty())
                        });
                    embedded_error = error.is_some();
                    failure = error.and_then(|error| failure_facts(error, request));
                }
            }
        }
        let code = failure.as_ref().map(|failure| failure.code);
        let succeeded = result.is_ok() && failure.is_none() && !embedded_error;
        if let Some(failure) = failure {
            self.last_failure = Some(failure);
        }
        self.record_event(operation, succeeded, request.poll, code);
    }
    fn preview(&mut self, ready: bool, tray: bool) -> Result<Preview, &'static str> {
        let report = Report {
            schema_version: 1,
            app_version: crate::app_version().unwrap_or("unknown"),
            platform: std::env::consts::OS,
            architecture: std::env::consts::ARCH,
            backend: "mygs_host",
            backend_version: None,
            steam_helper_version: None,
            epic_helper_version: None,
            frontend_ready: ready,
            tray_available: tray,
            runtime_available_at_startup: &self.runtime,
            counts: &self.counts,
            events: &self.events,
            observed_session: &self.observed_session,
            last_failure: &self.last_failure,
        };
        let value = Preview {
            preview_id: uuid::Uuid::new_v4().to_string(),
            json: serde_json::to_string_pretty(&report)
                .map_err(|_| "diagnostics_preview_failed")?,
        };
        self.preview = Some(CachedPreview {
            value: value.clone(),
            created: Instant::now(),
        });
        Ok(value)
    }
    fn export_json(&self, payload: &Value) -> Result<String, &'static str> {
        let preview = self.preview.as_ref().ok_or("diagnostics_preview_expired")?;
        if payload["previewId"].as_str() != Some(preview.value.preview_id.as_str())
            || preview.created.elapsed() > PREVIEW_LIFETIME
        {
            return Err("diagnostics_preview_expired");
        }
        Ok(preview.value.json.clone())
    }
}

fn recorder() -> &'static Mutex<Recorder> {
    RECORDER.get_or_init(|| Mutex::new(Recorder::default()))
}

pub fn configure_runtime(steam_helper: &Path, epic_helper: &Path) {
    let executable = |path: &Path| {
        path.metadata()
            .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    };
    if let Ok(mut recorder) = recorder().lock() {
        recorder.runtime = RuntimeAvailability {
            steam_helper: executable(steam_helper),
            epic_helper: executable(epic_helper),
        };
    }
}

/// Extract only explicit safe facts from known schemas; raw request/error/response data is discarded.
pub fn record_result(operation: &str, request: &RequestFacts, result: &Result<Value, String>) {
    if let Ok(mut recorder) = recorder().lock() {
        recorder.record_result(operation, request, result);
    }
}

pub fn preview(ready: bool, tray: bool) -> Result<Preview, &'static str> {
    recorder()
        .lock()
        .map_err(|_| "diagnostics_unavailable")?
        .preview(ready, tray)
}

pub fn export_json(payload: &Value) -> Result<String, &'static str> {
    recorder()
        .lock()
        .map_err(|_| "diagnostics_unavailable")?
        .export_json(payload)
}

pub fn write_export(path: &Path, json: &str) -> Result<(), &'static str> {
    let write = || -> std::io::Result<()> {
        let parent = path
            .parent()
            .ok_or_else(|| std::io::Error::other("missing parent"))?;
        let mut file = tempfile::NamedTempFile::new_in(parent)?;
        file.as_file()
            .set_permissions(std::fs::Permissions::from_mode(0o600))?;
        file.write_all(json.as_bytes())?;
        file.as_file().sync_all()?;
        // Atomic replacement replaces a selected symlink itself, never its target.
        file.persist(path).map_err(|e| e.error)?;
        Ok(())
    };
    write().map_err(|_| "diagnostics_write_failed")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::os::unix::fs::{PermissionsExt, symlink};

    #[test]
    fn only_typed_bounded_events_and_safe_error_codes_are_exported() {
        let mut recorder = Recorder::default();
        let secret = "CANARY_diagnostics_password_cookie_refresh_token";
        recorder.record(secret, false);
        for _ in 0..100 {
            recorder.record("steam.game-policy.save", false);
        }
        let preview = recorder.preview(true, false).unwrap();
        let report: Value = serde_json::from_str(&preview.json).unwrap();
        assert_eq!(report["schemaVersion"], 1);
        assert_eq!(report["events"].as_array().unwrap().len(), 64);
        assert_eq!(report["counts"]["steam"]["failed"], 100);
        assert_eq!(report["counts"]["other"]["failed"], 1);
        assert_eq!(report["events"][0]["code"], "operation_failed");
        assert!(!preview.json.contains(secret));
        assert!(preview.json.len() < 32 * 1024);
    }

    #[test]
    fn export_uses_reviewed_snapshot_and_ignores_all_user_data() {
        let mut recorder = Recorder::default();
        let preview = recorder.preview(true, false).unwrap();
        recorder.record("steam.game-policy.save", false);
        let secret = "CANARY_export_body_authorization_account";
        let payload = json!({"previewId":preview.preview_id, "token":secret,
            "body":secret, "account_name":secret, "url":format!("https://example.test/?token={secret}"),
            "json":secret, "path":secret, "environment":{"PASSWORD":secret}});
        let exported = recorder.export_json(&payload).unwrap();
        assert_eq!(exported, preview.json);
        assert!(!exported.contains(secret));
        assert!(recorder.export_json(&json!({"previewId":secret})).is_err());
        let next = recorder.preview(false, false).unwrap();
        assert_ne!(next.preview_id, preview.preview_id);
        assert!(recorder.export_json(&payload).is_err());
    }

    #[test]
    fn export_is_private_and_does_not_follow_destination_symlinks() {
        let directory = tempfile::tempdir().unwrap();
        let target = directory.path().join("original.json");
        let output = directory.path().join("report.json");
        std::fs::write(&target, "original").unwrap();
        symlink(&target, &output).unwrap();
        write_export(&output, "{\"schemaVersion\":1}").unwrap();
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "original");
        assert_eq!(
            std::fs::read_to_string(&output).unwrap(),
            "{\"schemaVersion\":1}"
        );
        assert_eq!(
            std::fs::metadata(&output).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert!(
            !std::fs::symlink_metadata(output)
                .unwrap()
                .file_type()
                .is_symlink()
        );
    }

    #[test]
    fn export_errors_never_return_private_paths() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory
            .path()
            .join("CANARY_private_account")
            .join("report.json");
        assert_eq!(write_export(&path, "{}"), Err("diagnostics_write_failed"));
    }
}

#[cfg(test)]
mod polling_regressions {
    use super::*;
    #[test]
    fn successful_polling_does_not_evict_the_action_failure() {
        let mut recorder = Recorder::default();
        recorder.record("steam.game-policy.save", false);
        for _ in 0..1000 {
            recorder.record("steam.status", true);
            recorder.record("downloads.activity", true);
        }
        assert_eq!(
            recorder.events.len(),
            1,
            "successful polling must not replace useful failures"
        );
        assert_eq!(recorder.counts[&Category::Steam].succeeded, 1000);
        assert_eq!(recorder.counts[&Category::Steam].failed, 1);
    }
}

#[cfg(test)]
mod store_polling {
    use super::*;
    use serde_json::json;

    fn polls(operation: &str, payload: Value) -> bool {
        RequestFacts::from_request(operation, Some(&payload)).poll
    }

    /// The `store.*` reads the app repeats (a sign-in polls every second or so) are polls, so
    /// they never evict the launch and failure history from the ring.
    #[test]
    fn store_reads_and_sign_in_polls_are_polls() {
        for (operation, payload) in [
            ("store.account", json!({"store": "steam"})),
            ("store.library", json!({"store": "epic"})),
            ("page.get", json!({"hostId": "local", "store": "steam"})),
            ("store.list", json!({})),
            ("store.web-sign-in.status", json!({"id": "w1"})),
            (
                "store.sign-in",
                json!({"store": "steam", "input": {"input": "continue"}}),
            ),
            ("jobs.list", json!({})),
        ] {
            assert!(polls(operation, payload.clone()), "{operation} {payload}");
        }
        for (operation, payload) in [
            (
                "store.sign-in",
                json!({"store": "steam", "input": {"input": "start"}}),
            ),
            (
                "store.sign-in",
                json!({"store": "steam", "input": {"input": "code", "code": "1"}}),
            ),
            ("store.install", json!({"store": "steam", "game": "620"})),
            ("page.run", json!({"store": "steam", "item": "reconnect"})),
            ("store.sign-out", json!({"store": "steam"})),
        ] {
            assert!(!polls(operation, payload.clone()), "{operation} {payload}");
        }
    }

    #[test]
    fn a_sign_in_does_not_evict_the_launch_failure() {
        let mut recorder = Recorder::default();
        recorder.record_event("receiver.start", false, false, None);
        let poll = RequestFacts::from_request(
            "store.sign-in",
            Some(&json!({"store": "steam", "input": {"input": "continue"}})),
        )
        .poll;
        for _ in 0..1000 {
            recorder.record_event("store.sign-in", true, poll, None);
            recorder.record_event(
                "store.account",
                true,
                RequestFacts::from_request("store.account", None).poll,
                None,
            );
        }
        assert_eq!(recorder.events.len(), 1, "the launch failure stays");
    }
}

#[cfg(test)]
mod fact_regressions {
    use super::*;
    use serde_json::json;
    const GAME: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    #[test]
    fn structured_failure_exports_only_actual_version_identifier_and_allowlisted_code() {
        let mut recorder = Recorder::default();
        let secret = "CANARY_refresh_token_password";
        let request = RequestFacts::from_request(
            "receiver.start",
            Some(
                &json!({"gameId":GAME,"token":secret,"environment":{"PASSWORD":secret},"path":secret}),
            ),
        );
        let failure = json!({"gameId":GAME,"failed":{"family":"ge-proton","version":"GE-Proton10-27","name":secret,"path":secret},"observedFailure":"process-exit","token":secret});
        recorder.record_result(
            "receiver.start",
            &request,
            &Err(format!("runtime-attempt-failed:{failure}")),
        );
        let preview = recorder.preview(true, false).unwrap();
        let report: Value = serde_json::from_str(&preview.json).unwrap();
        assert_eq!(report["lastFailure"]["gameId"], GAME);
        assert_eq!(report["lastFailure"]["runnerVersion"], "GE-Proton10-27");
        assert_eq!(report["lastFailure"]["runnerFamily"], "ge-proton");
        assert_eq!(report["lastFailure"]["code"], "runtime_process_exit");
        assert!(!preview.json.contains(secret));
        assert_eq!(report["events"][0]["errorCode"], "runtime_process_exit");
    }
    #[test]
    fn global_runtime_config_does_not_become_an_observed_game_runtime() {
        let mut recorder = Recorder::default();
        let request = RequestFacts::from_request("compatibility.config.get", None);
        recorder.record_result("compatibility.config.get",&request,&Ok(json!({"resolvedRuntime":{"family":"ge-proton","version":"10-27","path":"CANARY_PRIVATE_PATH"}})));
        let report: Value =
            serde_json::from_str(&recorder.preview(true, false).unwrap().json).unwrap();
        assert!(report["lastFailure"].is_null());
        assert!(report["observedSession"].is_null());
    }
    #[test]
    fn session_backend_requires_an_actual_active_session_not_a_global_preference() {
        let mut recorder = Recorder::default();
        let request = RequestFacts::from_request("steam.status", None);
        recorder.record_result(
            "steam.status",
            &request,
            &Ok(json!({"backend":"standalone","steam_id":"CANARY_ACCOUNT"})),
        );
        assert!(recorder.observed_session.is_none());
        recorder.record_result("steam.status",&request,&Ok(json!({"backend":"standalone","active_session":{"app_id":"620","backend":"hybrid","notice":"CANARY_NOTICE","steam_id":"CANARY_ACCOUNT"}})));
        let preview = recorder.preview(true, false).unwrap();
        let report: Value = serde_json::from_str(&preview.json).unwrap();
        assert_eq!(report["observedSession"]["backend"], "hybrid");
        assert_eq!(
            report["observedSession"]["gameId"],
            format!("{:x}", Sha256::digest("steam:620"))
        );
        assert!(!preview.json.contains("CANARY"));
    }
    #[test]
    fn embedded_status_failure_is_retained_without_its_raw_error() {
        let mut recorder = Recorder::default();
        let request = RequestFacts::from_request("receiver.status", None);
        recorder.record_result(
            "receiver.status",
            &request,
            &Ok(json!({"error":"CANARY_RAW_ERROR"})),
        );
        for _ in 0..1000 {
            recorder.record_result("receiver.status", &request, &Ok(json!({"error":null})));
        }
        let preview = recorder.preview(true, false).unwrap();
        let report: Value = serde_json::from_str(&preview.json).unwrap();
        assert_eq!(report["events"].as_array().unwrap().len(), 1);
        assert_eq!(report["counts"]["host"]["failed"], 1);
        assert!(!preview.json.contains("CANARY"));
    }
    #[test]
    fn arbitrary_opaque_values_and_private_paths_are_not_versions() {
        for value in [
            "CANARY_TOKEN1",
            "/home/player/Proton10-27",
            "0123456789abcdef0123456789abcdef",
            "12345678901234567890123456789012",
            "eyJ0.eyJ1.signature",
        ] {
            assert!(safe_runner_version(value).is_none(), "{value}");
        }
        for value in [
            "10-27",
            "v10.2",
            "wine-10.0-rc2",
            "GE-Proton10-27",
            "Wine-GE-Proton8-26",
            "experimental",
        ] {
            assert!(safe_runner_version(value).is_some(), "{value}");
        }
    }
}
