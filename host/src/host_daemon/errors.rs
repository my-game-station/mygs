//! Typed error replies of the control socket.
//!
//! A typed failure is
//! `{"ok":false,"message":"<sentence>","error":{"category","code","message"}}`, with the
//! launch-time `choice` beside it when the store gives one. `message` repeats the sentence at
//! the top level, so a reader that takes `error` as a string (an older desktop or a remote
//! host) falls back to it. A store's `detail` is never sent; it goes to the log, redacted.
//! Failures that carry no typed error keep the older `{"ok":false,"error":"<sentence>"}`.
//! `bridge/API.md` documents the shape.
use mygs_store_contract::{ErrorCategory, StoreError, codes};
use serde_json::{Value, json};
use std::sync::Mutex;

/// The typed reply of `error`; `message` is the sentence the owner sees.
pub(crate) fn typed_reply(error: &StoreError, message: &str, choice: Option<Value>) -> Value {
    log_detail(error);
    let mut reply = json!({
        "ok": false,
        "message": message,
        "error": {"category": error.category, "code": error.code, "message": message},
    });
    if let Some(choice) = choice {
        reply["choice"] = choice;
    }
    reply
}

/// The typed error in `error`'s chain, if any.
pub(crate) fn typed(error: &anyhow::Error) -> Option<&StoreError> {
    error.downcast_ref::<StoreError>()
}

/// A failed control reply: typed when the chain carries a `StoreError`, otherwise the older
/// string reply with the same sentence.
pub(crate) fn failure(error: &anyhow::Error) -> Value {
    let message = format!("{error:#}");
    match typed(error) {
        Some(typed) => typed_reply(typed, &message, None),
        None => json!({"ok": false, "error": message}),
    }
}

/// A failed Steam-specific operation, or another operation of the store family
/// (`downloads.*`, `compatibility.*`). The store's own mapping gives the code; the sentence
/// is the one the owner saw before typed errors.
pub(crate) fn store_failure(op: &str, error: &anyhow::Error) -> Value {
    let message = format!("{error:#}");
    let typed = typed(error).cloned().unwrap_or_else(|| {
        if op.starts_with("steam.") {
            mygs_store_steam::contract::store_error(error)
        } else {
            internal(&message)
        }
    });
    typed_reply(&typed, &message, None)
}

/// A failure no store code describes.
pub(crate) fn internal(message: &str) -> StoreError {
    StoreError::new(ErrorCategory::Internal, codes::STORE_FAILED, message)
}

/// Another game or host operation holds the host itself (admission): the one refusal the
/// desktop answers with its "host is busy" Launch dialog. A store's own `busy` (a download,
/// a sign-in) is not this.
pub(crate) fn host_busy(message: &str) -> StoreError {
    StoreError::new(ErrorCategory::Conflict, codes::HOST_BUSY, message)
}

/// A launch failure that reached the host as text (the launcher's stderr): its typed error
/// and launch-time choice from the store that wrote it.
pub(crate) fn launch_failure(text: &str) -> Option<(StoreError, Option<Value>)> {
    // Launch failures carry the older Steam and Epic wire codes.
    text.lines()
        .map(str::trim)
        .find_map(|line| {
            // The launcher puts a known code first in its anyhow error, with the
            // canonical sentence as its cause.
            let line = line.strip_prefix("Error: ").unwrap_or(line);
            let (code, said) = line.split_once(':').unwrap_or((line, ""));
            let mut error = crate::launch_resolver::launch_refusal(code)?;
            // An install step failure names the step in the launcher's own sentence.
            if code == codes::INSTALL_SCRIPT_FAILED && !said.trim().is_empty() {
                error.message = said.trim().to_owned();
            }
            Some(error)
        })
        .map(|error| (error, None))
        .or_else(|| mygs_store_steam::contract::launch_failure(text))
        .or_else(|| mygs_store_epic::launch_failure(text))
}

/// The plain sentence of a failed reply in either shape.
pub(crate) fn reply_message(reply: &Value) -> Option<&str> {
    reply["error"]
        .as_str()
        .or_else(|| reply["error"]["message"].as_str())
        .or_else(|| reply["message"].as_str())
}

/// Logs a typed error's detail once per distinct line, redacted.
fn log_detail(error: &StoreError) {
    if error.detail.is_empty() {
        return;
    }
    static LAST: Mutex<String> = Mutex::new(String::new());
    let line = format!(
        "typed {}: {}",
        error.code,
        mygs_library::log::redact(&error.detail)
    );
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if *last != line {
        mygs_library::log::line("errors", &line);
        *last = line;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_typed_reply_carries_the_code_and_never_the_detail() {
        let error = StoreError::new(
            ErrorCategory::Account,
            codes::SIGNIN_REQUIRED,
            "Connect Epic Games in Accounts first",
        )
        .with_detail("access_token=secret-token");
        let reply = typed_reply(&error, &error.message, None);
        assert_eq!(
            reply,
            json!({
                "ok": false,
                "message": "Connect Epic Games in Accounts first",
                "error": {
                    "category": "account",
                    "code": "signin-required",
                    "message": "Connect Epic Games in Accounts first",
                },
            })
        );
        assert!(!reply.to_string().contains("secret"));
        // An older reader takes `error` as a string, then falls back to `message`.
        assert_eq!(
            reply["error"].as_str().or(reply["message"].as_str()),
            Some("Connect Epic Games in Accounts first")
        );
        assert_eq!(
            reply_message(&reply),
            Some("Connect Epic Games in Accounts first")
        );
        assert_eq!(
            reply_message(&json!({"ok": false, "error": "older"})),
            Some("older")
        );
    }

    #[test]
    fn untyped_failures_keep_the_older_string_reply() {
        let reply = failure(&anyhow::anyhow!("Invalid local launch request."));
        assert_eq!(
            reply,
            json!({"ok": false, "error": "Invalid local launch request."})
        );
        let reply = failure(&anyhow::Error::new(host_busy(
            "A game already owns this host",
        )));
        assert_eq!(reply["error"]["code"], codes::HOST_BUSY);
        assert_eq!(reply["error"]["category"], "conflict");
        assert_eq!(reply["message"], "A game already owns this host");
    }

    fn mapped(op: &str, error: anyhow::Error) -> (String, String, String) {
        let reply = store_failure(op, &error);
        assert_eq!(reply["ok"], false);
        assert!(reply["error"].get("detail").is_none());
        assert_eq!(reply["message"], reply["error"]["message"]);
        let code = reply["error"]["code"].as_str().unwrap().to_owned();
        let category: ErrorCategory =
            serde_json::from_value(reply["error"]["category"].clone()).unwrap();
        codes::check_pair(&code, category).unwrap();
        (
            reply["error"]["category"].as_str().unwrap().to_owned(),
            code,
            reply["message"].as_str().unwrap().to_owned(),
        )
    }

    /// Each alias maps its service's failure through that store's adapter; the sentence is
    /// the one the owner saw before.
    #[test]
    fn steam_operations_use_steam_error_mapping() {
        use mygs_store_steam::policy::LaunchRequirement;
        assert_eq!(
            mapped(
                "steam.game-policy.save",
                anyhow::Error::new(LaunchRequirement::SignIn)
            ),
            (
                "account".into(),
                "signin-required".into(),
                LaunchRequirement::SignIn.to_string()
            )
        );
        assert_eq!(
            mapped(
                "steam.status",
                anyhow::anyhow!("Finish or cancel Steam downloads before signing out")
            ),
            (
                "conflict".into(),
                "busy".into(),
                "Finish or cancel Steam downloads before signing out".into()
            )
        );
        assert_eq!(
            mapped(
                "downloads.preferences.save",
                anyhow::anyhow!("Choose pause while gaming")
            ),
            (
                "internal".into(),
                "store-failed".into(),
                "Choose pause while gaming".into()
            )
        );
        // A typed error in the chain wins over the store's mapping.
        assert_eq!(
            mapped(
                "compatibility.runtime-jobs",
                anyhow::Error::new(internal("Stores are not ready on this host. Retry"))
            )
            .1,
            "store-failed"
        );
    }

    #[test]
    fn launch_text_maps_through_the_store_that_wrote_it() {
        let (error, choice) =
            launch_failure("steam-standalone-failed: Didn't start with MyGS. Play through Steam?")
                .unwrap();
        assert_eq!(error.code, codes::STANDALONE_FAILED);
        assert_eq!(choice.unwrap()["choice"], "route_fallback");
        let (error, choice) = launch_failure(
            "epic-update-or-offline: Update available. Update the game or play offline.",
        )
        .unwrap();
        assert_eq!(error.code, codes::UPDATE_REQUIRED);
        assert_eq!(choice.unwrap()["choice"], "epic_update");
        assert!(launch_failure("Local game exited unsuccessfully.").is_none());
        // A failed install step keeps the launcher's sentence naming the step.
        let (error, _) = launch_failure(
            "Error: install-script-failed: The game's install step \"Registry\" did not finish. Try again.",
        )
        .unwrap();
        assert_eq!(error.code, codes::INSTALL_SCRIPT_FAILED);
        assert_eq!(
            error.message,
            "The game's install step \"Registry\" did not finish. Try again."
        );
        let (error, _) = launch_failure("install-script-failed").unwrap();
        assert!(!error.message.is_empty());
    }

    /// Host operations decide by typed codes, not by error wording: no `contains("` on error
    /// text outside test modules in `host/src/operations` and the store reply modules.
    #[test]
    fn host_operations_never_match_error_text() {
        // (file, needle, reason): uses that do not read a control reply's error text.
        const ALLOWED: &[(&str, &str, &str)] = &[(
            "operations/transfers.rs",
            "rate limit",
            "job retry pacing reads the job error's cause marker; JobError has no code yet",
        )];
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files: Vec<_> = std::fs::read_dir(root.join("operations"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| {
                path.extension().is_some_and(|ext| ext == "rs")
                    && !path.to_string_lossy().ends_with("_tests.rs")
            })
            .collect();
        for file in ["stores.rs", "store_ops.rs", "errors.rs"] {
            files.push(root.join("host_daemon").join(file));
        }
        let mut found = vec![];
        for path in files {
            let name = path
                .strip_prefix(&root)
                .unwrap()
                .to_string_lossy()
                .into_owned();
            for (line, text) in text_matches(&std::fs::read_to_string(&path).unwrap()) {
                if !ALLOWED
                    .iter()
                    .any(|(file, needle, _)| *file == name && text.contains(needle))
                {
                    found.push(format!("{name}:{line}: {}", text.trim()));
                }
            }
        }
        assert!(
            found.is_empty(),
            "error text matched in host operations:\n{}",
            found.join("\n")
        );
        // The scan sees the older wording checks.
        assert_eq!(
            text_matches("let text = format!(\"{e:#}\");\nif text.contains(\"Close Steam\") {}\n")
                .len(),
            1
        );
    }

    /// Lines outside test modules with `contains("`, comments left out.
    fn text_matches(source: &str) -> Vec<(usize, String)> {
        let mut found = vec![];
        let mut lines = source.lines().enumerate().peekable();
        while let Some((index, line)) = lines.next() {
            let trimmed = line.trim_start();
            if trimmed == "#[cfg(test)]"
                && lines.peek().is_some_and(|(_, next)| {
                    let next = next.trim_start();
                    next.starts_with("mod ")
                        || next.starts_with("pub(crate) mod ")
                        || next.starts_with("pub(super) mod ")
                        || next.starts_with("#[path")
                })
            {
                break;
            }
            let code = line.split("//").next().unwrap_or("");
            if code.contains("contains(\"") {
                found.push((index + 1, line.to_owned()));
            }
        }
        found
    }
}
