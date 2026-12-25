//! Launch diagnostics stay on the host. The context travels only in the existing
//! internal session plan and is removed before settings or game state are used.
use crate::resolver::ResolvedLaunch;
use mygs_library::log::{self, LaunchTimeline};

pub(crate) const CONTEXT: &str = "_mygs_launch_log";

pub fn take_timeline(launch: &mut ResolvedLaunch) -> LaunchTimeline {
    launch
        .session
        .applied
        .remove(CONTEXT)
        .as_ref()
        .and_then(LaunchTimeline::from_context)
        .unwrap_or_else(|| LaunchTimeline::new(launch.game.id.clone()))
}

/// A dropped launch future still leaves an end marker. Successful callers may
/// hand ownership to the worker that continues the launch instead.
pub struct Attempt {
    timeline: LaunchTimeline,
    finished: bool,
}
impl Attempt {
    pub fn new(timeline: LaunchTimeline) -> Self {
        Self {
            timeline,
            finished: false,
        }
    }
    pub fn finish(&mut self, details: &str) {
        self.timeline.stage("end", details);
        self.finished = true;
    }
    pub fn handoff(&mut self) {
        self.finished = true;
    }
}
impl Drop for Attempt {
    fn drop(&mut self) {
        if !self.finished {
            self.timeline
                .stage("end", "result=cancelled reason=request-dropped");
        }
    }
}

/// The ids a paired device may answer a Cloud question with, "cancel" being its own.
const PAIRED_CLOUD_ACTIONS: [&str; 5] = [
    "cloud-use-remote",
    "cloud-use-local",
    "cloud-retry",
    "cloud-local",
    "cloud-steam",
];

/// One side of a Cloud conflict, field by field: numbers, and the device only as the literal
/// "this host". A side without a byte count is not a side.
fn paired_side(side: &serde_json::Value) -> Option<serde_json::Value> {
    Some(serde_json::json!({
        "saved": side["saved"].as_u64(),
        "bytes": side["bytes"].as_u64()?,
        "device": side["device"].as_str().filter(|device| *device == "this host"),
    }))
}

/// The account note only as the store writes it and every client reads it: "Steam account …"
/// and the last four digits.
fn paired_account(account: &serde_json::Value) -> Option<&str> {
    account.as_str().filter(|note| {
        note.strip_prefix("Steam account …")
            .is_some_and(|digits| digits.len() == 4 && digits.bytes().all(|b| b.is_ascii_digit()))
    })
}

/// What a paired device is told about a refused action: a typed error where the host knows
/// one, and one sentence that is safe to show. A device that may launch answers a launch's
/// Cloud and route question, so the refusal carries the
/// choice and the allowed actions, each field checked here. The cause stays in the host log
/// (`failure_details`).
pub fn paired_refusal(
    error: &anyhow::Error,
    opening_stream: bool,
) -> (Option<serde_json::Value>, String) {
    use mygs_store_contract::codes;
    use mygs_store_steam::policy::LaunchRequirement;
    use serde_json::json;
    if let Some(timeout) = error.downcast_ref::<crate::launch_progress::GameReadyTimeout>() {
        let code = timeout.code();
        return (
            Some(json!({"code": code, "category": codes::category(code)})),
            timeout.to_string(),
        );
    }
    // Per link: a store may put the marker in a context over its typed cause (Steam `setup_at`).
    if let Some(facts) = error.chain().find_map(|link| {
        link.to_string()
            .split_once("cloud-action-required:")
            .map(|(_, facts)| facts.lines().next().unwrap_or_default().to_owned())
    }) {
        let facts: serde_json::Value = serde_json::from_str(&facts).unwrap_or_default();
        let reason = facts["code"].as_str().filter(|reason| {
            (1..=80).contains(&reason.len())
                && reason.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
        });
        let actions: Vec<&str> = facts["actions"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(serde_json::Value::as_str)
            .filter(|action| PAIRED_CLOUD_ACTIONS.contains(action))
            .collect();
        let conflict = facts["state"] == "conflict";
        let (code, category, message) = if conflict {
            (
                codes::CLOUD_CONFLICT,
                "conflict",
                "Cloud and the host have different progress.",
            )
        } else if reason == Some("official_client_version_unsupported") {
            (
                codes::CLOUD_UNAVAILABLE,
                "temporary",
                "MyGS cannot check Cloud with this Steam client version.",
            )
        } else {
            (
                codes::CLOUD_UNAVAILABLE,
                "temporary",
                "Cloud sync is unavailable.",
            )
        };
        let mut typed =
            json!({"code": code, "category": category, "reason": reason, "actions": actions});
        if conflict {
            // The answers that keep a copy of the side they replace. Steam and Epic both
            // keep the replaced side before either transfer.
            typed["backup"] = json!(
                actions
                    .iter()
                    .filter(|action| matches!(**action, "cloud-use-remote" | "cloud-use-local"))
                    .collect::<Vec<_>>()
            );
        }
        if conflict
            && let (Some(local), Some(remote)) =
                (paired_side(&facts["local"]), paired_side(&facts["remote"]))
        {
            typed["choice"] = json!({
                "local": local,
                "remote": remote,
                "account": paired_account(&facts["account"]),
            });
        }
        return (Some(typed), message.into());
    }
    if let Some(requirement @ LaunchRequirement::StandaloneFailed) = error.downcast_ref() {
        return (
            Some(json!({
                "code": codes::STANDALONE_FAILED,
                "category": "conflict",
                "actions": ["steam-client"],
            })),
            requirement.to_string(),
        );
    }
    if let Some(typed) = error.downcast_ref::<mygs_store_contract::StoreError>()
        && let Some(public) = crate::launch_resolver::contract_launch_refusal(&typed.code)
    {
        return (
            Some(json!({"code": public.code, "category": public.category})),
            public.message,
        );
    }
    if let Some(requirement) = error.downcast_ref::<LaunchRequirement>() {
        return (None, requirement.to_string());
    }
    if let Some(reason) = error.downcast_ref::<mygs_store_epic::EpicLaunchError>() {
        return (None, reason.to_string());
    }
    let message = error.to_string();
    // These markers are part of the existing receiver protocol.
    if matches!(
        message.as_str(),
        crate::OWN_SESSION_RUNNING | "connection-test-busy" | "host-busy"
    ) {
        return (None, message);
    }
    // Older non-launch operations retain their existing path and JSON filter.
    if opening_stream || message.contains(['/', '{']) {
        return (
            Some(serde_json::json!({"code": codes::STORE_FAILED, "category": "internal"})),
            crate::launch_resolver::LAUNCH_FAILED_MESSAGE.into(),
        );
    }
    (None, message)
}

pub fn failure_details(error: &anyhow::Error) -> String {
    let kind = if let Some(error) = error.downcast_ref::<mygs_store_contract::StoreError>() {
        error.code.as_str()
    } else if let Some(requirement) =
        error.downcast_ref::<mygs_store_steam::policy::LaunchRequirement>()
    {
        requirement.code()
    } else if let Some(error) = error.downcast_ref::<mygs_store_epic::EpicLaunchError>() {
        error.code()
    } else if let Some(error) = error.downcast_ref::<crate::resolver::ResolveError>() {
        error.code()
    } else if let Some(timeout) = error.downcast_ref::<crate::launch_progress::GameReadyTimeout>() {
        timeout.code()
    } else {
        "launch-error"
    };
    format!(
        "result=refused kind={kind} reason={}",
        log::redact(&format!("{error:#}"))
    )
}

#[cfg(test)]
mod paired_refusal_tests {
    use super::paired_refusal;
    use serde_json::json;

    fn cloud(facts: serde_json::Value) -> (serde_json::Value, String) {
        let (typed, message) = paired_refusal(
            &anyhow::anyhow!("cloud-action-required:{facts}").context("Steam"),
            true,
        );
        (typed.unwrap(), message)
    }

    #[test]
    fn an_unavailable_cloud_names_its_actions() {
        // The refusal of 28 November 2026, wrapped as a launch error wraps it.
        assert_eq!(
            cloud(json!({"actions":["cloud-retry","cloud-local"],
                "code":"official_client_version_unsupported","state":"unavailable"})),
            (
                json!({"code":"cloud-unavailable","category":"temporary",
                    "reason":"official_client_version_unsupported",
                    "actions":["cloud-retry","cloud-local"]}),
                "MyGS cannot check Cloud with this Steam client version.".into()
            )
        );
        let (typed, message) = cloud(json!({"actions":["cloud-retry","cloud-local"],
            "code":"cloud_setup_unavailable","stage":"startup_baseline","state":"unavailable"}));
        assert_eq!(
            typed,
            json!({"code":"cloud-unavailable","category":"temporary",
                "reason":"cloud_setup_unavailable","actions":["cloud-retry","cloud-local"]})
        );
        assert_eq!(message, "Cloud sync is unavailable.");
        // A Steam-app copy's question reaches a paired device with its own answer.
        let (typed, _) = cloud(json!({"actions":["cloud-retry","cloud-steam"],
            "code":"mygs_progress_unfinished","state":"failed"}));
        assert_eq!(
            (&typed["reason"], &typed["actions"]),
            (
                &json!("mygs_progress_unfinished"),
                &json!(["cloud-retry", "cloud-steam"])
            )
        );

        // A payload that does not parse is still a Cloud refusal, not raw text.
        let (typed, message) =
            paired_refusal(&anyhow::anyhow!("cloud-action-required:{{oops"), true);
        assert_eq!(
            typed.unwrap(),
            json!({"code":"cloud-unavailable","category":"temporary","reason":null,"actions":[]})
        );
        assert!(!message.contains('{'));
    }

    #[test]
    fn a_conflict_carries_the_choice_field_by_field() {
        let side = |saved: Option<u64>, device: Option<&str>| json!({"saved":saved,"bytes":2048,"device":device});
        let (typed, message) = cloud(json!({"code":"versions_diverged","state":"conflict",
            "actions":["cloud-use-remote","cloud-use-local","cancel"],"choice":"cloud_conflict",
            "local":side(Some(1_700_000_000), Some("this host")),
            "remote":side(None, None),"account":null}));
        assert_eq!(
            typed,
            json!({"code":"cloud-conflict","category":"conflict","reason":"versions_diverged",
                "actions":["cloud-use-remote","cloud-use-local"],
                "backup":["cloud-use-remote","cloud-use-local"],
                "choice":{"local":{"saved":1_700_000_000u64,"bytes":2048,"device":"this host"},
                    "remote":{"saved":null,"bytes":2048,"device":null},"account":null}})
        );
        assert_eq!(message, "Cloud and the host have different progress.");

        let (typed, _) = cloud(json!({"code":"other_account","state":"conflict",
            "actions":["cloud-use-remote","cloud-use-local","cancel"],
            "local":side(Some(1), Some("this host")),"remote":side(Some(2), Some("this host")),
            "account":"Steam account …5678"}));
        assert_eq!(typed["reason"], "other_account");
        assert_eq!(typed["choice"]["account"], "Steam account …5678");
        assert_eq!(typed["choice"]["remote"]["device"], "this host");
    }

    #[test]
    fn a_marker_over_a_typed_cause_keeps_its_actions() {
        // Steam `setup_at`: the marker is a context over its typed cause, so `{:#}` appends
        // ": cloud_setup_unavailable" after the JSON.
        #[derive(Debug)]
        struct Setup;
        impl std::fmt::Display for Setup {
            fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("cloud_setup_unavailable")
            }
        }
        impl std::error::Error for Setup {}
        let issue = json!({"code":"cloud_setup_unavailable","state":"unavailable",
            "actions":["cloud-retry","cloud-local"],"stage":"startup_baseline"});
        let setup = || anyhow::Error::new(Setup).context(format!("cloud-action-required:{issue}"));
        for error in [setup(), setup().context("Steam")] {
            let (typed, message) = paired_refusal(&error, true);
            assert_eq!(
                typed.unwrap(),
                json!({"code":"cloud-unavailable","category":"temporary",
                    "reason":"cloud_setup_unavailable","actions":["cloud-retry","cloud-local"]})
            );
            assert_eq!(message, "Cloud sync is unavailable.");
        }
    }

    #[test]
    fn a_native_conflict_without_sides_asks_without_a_choice() {
        // Steam `action_required` for a conflict the core reports: no sides, the host's order.
        let (typed, message) = cloud(json!({"code":"local_changes","state":"conflict",
            "actions":["cloud-use-local","cloud-use-remote","cloud-local"]}));
        assert_eq!(
            typed,
            json!({"code":"cloud-conflict","category":"conflict","reason":"local_changes",
                "actions":["cloud-use-local","cloud-use-remote","cloud-local"],
                "backup":["cloud-use-local","cloud-use-remote"]})
        );
        assert_eq!(message, "Cloud and the host have different progress.");
    }

    #[test]
    fn hostile_fields_are_dropped() {
        let (typed, _) = cloud(json!({"code":"/home/x","state":"conflict",
            "actions":["cloud-use-local","rm -rf","standalone",7,"/home/x","cloud-use-local-x"],
            "stage":"/home/x","token":"secret",
            "local":{"saved":"/home/x","bytes":5,"device":"/home/x","path":"/home/x"},
            "remote":{"saved":-4,"bytes":6,"device":"Sam's laptop","extra":{"a":1}},
            "account":"Steam account /home/x"}));
        assert_eq!(
            typed,
            json!({"code":"cloud-conflict","category":"conflict","reason":null,
                "actions":["cloud-use-local"],"backup":["cloud-use-local"],
                "choice":{"local":{"saved":null,"bytes":5,"device":null},
                    "remote":{"saved":null,"bytes":6,"device":null},"account":null}})
        );
        // A side that is no side sends no choice; the actions still answer.
        for (local, remote) in [
            (json!({"bytes":"/home/x"}), json!({"bytes":1})),
            (json!({"bytes":1}), json!("/home/x")),
            (json!({}), json!({})),
        ] {
            let (typed, _) = cloud(json!({"state":"conflict","actions":["cloud-use-remote"],
                "local":local,"remote":remote,"account":"76561198000000000"}));
            assert_eq!(
                typed,
                json!({"code":"cloud-conflict","category":"conflict","reason":null,
                    "actions":["cloud-use-remote"],"backup":["cloud-use-remote"]})
            );
        }
        // The choice belongs to a conflict only.
        let (typed, _) = cloud(json!({"state":"unavailable","actions":"cloud-retry",
            "local":{"bytes":1},"remote":{"bytes":1}}));
        assert_eq!(
            typed,
            json!({"code":"cloud-unavailable","category":"temporary","reason":null,"actions":[]})
        );
        for account in [
            "Steam account …",
            "Steam account …12a4",
            "Steam account …123",
            "Steam account …12345678",
            "Steam account …123456789",
            "x Steam account …1234",
        ] {
            let (typed, _) = cloud(json!({"state":"conflict","actions":[],
                "local":{"bytes":1},"remote":{"bytes":1},"account":account}));
            assert_eq!(typed["choice"]["account"], json!(null), "{account}");
        }
    }

    #[test]
    fn the_route_question_is_typed_with_its_one_answer() {
        use mygs_store_steam::policy::LaunchRequirement;
        assert_eq!(
            paired_refusal(&LaunchRequirement::StandaloneFailed.into(), true),
            (
                Some(
                    json!({"code":"standalone-failed","category":"conflict","actions":["steam-client"]})
                ),
                "Didn't start with MyGS. Play through Steam?".into()
            )
        );
        let sign_in = LaunchRequirement::SignIn;
        assert_eq!(
            paired_refusal(&sign_in.into(), true),
            (None, sign_in.to_string())
        );
    }

    #[test]
    fn unknown_stream_launch_refusals_use_the_generic_code() {
        for raw in [
            "owner launch operation rejected (404)",
            "unrecognized owner diagnostic",
            r#"capture-action-required:{"gameId":"fixture","reason":"private /host/path","actions":["compositor_gpu"]}"#,
        ] {
            assert_eq!(
                paired_refusal(&anyhow::anyhow!(raw.to_owned()), true),
                (
                    Some(json!({"code":"store-failed","category":"internal"})),
                    "This game could not start on the host.".into()
                )
            );
        }
    }

    #[test]
    fn paths_and_json_stay_on_the_host_and_plain_refusals_pass() {
        for raw in [
            "Cloud journal unreadable: /home/player/.local/share/mygs/steam/cloud-journal",
            r#"unexpected reply {"token":"x"}"#,
        ] {
            let (typed, message) = paired_refusal(&anyhow::anyhow!(raw.to_owned()), false);
            assert_eq!(
                typed.unwrap(),
                json!({"code":"store-failed","category":"internal"})
            );
            assert_eq!(message, "This game could not start on the host.");
        }
        // Words and markers the receivers already read go unchanged.
        for kept in [
            "own-session-running",
            "connection-test-busy",
            "host is stopping",
        ] {
            assert_eq!(
                paired_refusal(&anyhow::anyhow!(kept.to_owned()), false),
                (None, kept.to_owned())
            );
        }
    }
}
