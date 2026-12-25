use super::*;

/// Why MyGS did not exit, for the refusals the player can act on.
pub(crate) fn refusal(language: Language, code: Option<&str>) -> Option<String> {
    let key = match code? {
        "management-active" => "exit.hostBusy",
        "host-shutdown-failed" => "exit.hostRuns",
        _ => return None,
    };
    Some(i18n::t(language, key))
}

/// The native exit's ports: Leaving runs
/// the bridge's `shutdown` and, for Exit MyGS, `host.exit`, as the Tauri app's
/// `exit_with_policy` does; closing the app alone never stops the host.
struct NativeExit<C> {
    saves: crate::state::settings::Saves,
    exit_mygs: bool,
    call: C,
}

impl<C, F> ExitPorts for NativeExit<C>
where
    C: FnMut(String, Value) -> F,
    F: Future<Output = Result<Value, Value>>,
{
    async fn flush(&mut self) -> bool {
        self.saves.flush().await
    }
    async fn exit(&mut self) -> Result<(), Value> {
        let mut policy = json!({});
        if self.exit_mygs {
            policy["exitMygs"] = json!(true);
        }
        (self.call)("shutdown".into(), policy).await?;
        if self.exit_mygs {
            (self.call)("host.exit".into(), json!({})).await?;
        }
        Ok(())
    }
}

/// A quit through the real bridge.
fn quit(saves: crate::state::settings::Saves, exit_mygs: bool, flush: bool) -> Task<Message> {
    Task::perform(
        async move {
            let mut ports = NativeExit {
                exit_mygs,
                saves,
                call: mygs_bridge::bridge::dispatch_typed,
            };
            if flush {
                exit::perform_exit(&mut ports).await
            } else {
                exit::finish_exit(&mut ports).await
            }
        },
        Message::Exited,
    )
}

impl App {
    /// Leaves the app through the exit checks (`exitSafely`, `exitMygs`).
    pub(crate) fn quit(&mut self, exit_mygs: bool, flush: bool) -> Task<Message> {
        if self.quitting {
            return Task::none();
        }
        if let Some(asked) = library_view::add::holds_exit(self, exit_mygs) {
            return Task::batch([asked, self.show_window()]);
        }
        self.quitting = true;
        // Closing the window ends here too. A quit that is refused does not bring Play back.
        self.asks.abandon_play();
        self.exit_mygs = exit_mygs;
        let typed = if flush {
            game_view::save_typed(self)
        } else {
            Task::none()
        };
        let quit = quit(self.settings_page.saves.clone(), exit_mygs, flush);
        Task::batch([typed, quit])
    }

    pub(super) fn exited(
        &mut self,
        result: Result<ExitOutcome, Value>,
        exit_tray: impl FnOnce(),
    ) -> Task<Message> {
        match result {
            // Set here, not in `quit`: a quit the dialogs cancel must not leave "quit".
            Ok(ExitOutcome::Exited) => self.confirmed_exit(exit_tray),
            // Saves did not flush: ask in the window (`showUnsaved`).
            Ok(ExitOutcome::Unsaved) => {
                let exit_mygs = self.exit_mygs;
                dialogs_view::open(self, dialogs::Dialog::UnsavedExit { exit_mygs });
                self.show_window()
            }
            Err(cause) => {
                mygs_library::log::line("native", &format!("exit failed: {cause}"));
                let message = refusal(self.language, cause["code"].as_str())
                    .unwrap_or_else(|| i18n::t(self.language, "common.failed"));
                if !dialogs_view::exit_failed(self, message.clone()) {
                    self.notify(&message, Severity::Error, None);
                }
                Task::none()
            }
        }
    }

    fn confirmed_exit(&self, exit_tray: impl FnOnce()) -> Task<Message> {
        exit_log::set(exit_log::policy_reason(self.exit_mygs));
        if self.exit_mygs {
            exit_tray();
        }
        iced::exit()
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use iced::futures::executor::block_on;

    fn exit_with(
        exit_mygs: bool,
        shutdown: Result<Value, Value>,
    ) -> (Result<ExitOutcome, Value>, Value) {
        let mut calls = Vec::new();
        let call = |operation: String, payload: Value| {
            let reply = if operation == "shutdown" {
                shutdown.clone()
            } else {
                Ok(json!({"ok": true}))
            };
            calls.push(json!([operation, payload]));
            async move { reply }
        };
        let outcome = block_on(exit::perform_exit(&mut NativeExit {
            saves: Default::default(),
            exit_mygs,
            call,
        }));
        (outcome, Value::from(calls))
    }

    #[test]
    fn exit_mygs_shuts_down_then_stops_the_host_and_closing_only_shuts_down() {
        let (outcome, calls) = exit_with(true, Ok(json!({"ok": true})));
        assert_eq!(outcome, Ok(ExitOutcome::Exited));
        assert_eq!(
            calls,
            json!([["shutdown", {"exitMygs": true}], ["host.exit", {}]])
        );
        let (outcome, calls) = exit_with(false, Ok(json!({"ok": true})));
        assert_eq!(outcome, Ok(ExitOutcome::Exited));
        assert_eq!(calls, json!([["shutdown", {}]]));
    }

    #[tokio::test(start_paused = true)]
    async fn settings_writes_gate_exit_until_success_failure_or_timeout() {
        use crate::state::settings::{Then, testing};
        use crate::views::settings::Msg;
        let second = std::time::Duration::from_secs(1);
        for mode in ["none", "success", "failed", "storage", "timeout"] {
            let (page, desktop, mut host) = testing::open("Appearance");
            let mut app = App {
                settings_page: page,
                settings: desktop,
                ..Default::default()
            };
            let mut ports = NativeExit {
                saves: app.settings_page.saves.clone(),
                exit_mygs: false,
                call: |_, _| async { Ok(json!({})) },
            };
            let start = tokio::time::Instant::now();
            let outcome = if mode == "none" {
                exit::perform_exit(&mut ports).await
            } else {
                let request = app
                    .settings_page
                    .change("app.language", json!("ar"), &app.settings)
                    .unwrap();
                let wait = exit::perform_exit(&mut ports);
                tokio::pin!(wait);
                assert!(
                    tokio::time::timeout(second, &mut wait).await.is_err(),
                    "exit overtook the page write"
                );
                let reply = match mode {
                    "success" => Some(Ok(host.answer(&request))),
                    "failed" => Some(Err(json!({}))),
                    "storage" => Some(Ok(json!({"ok": false, "error": "storage"}))),
                    _ => None,
                };
                if let Some(reply) = reply {
                    let _ = app.update(Message::Settings(Msg::Reply(request.then, reply)));
                }
                if mode == "success" {
                    assert_eq!(app.settings["language"], "ar");
                    assert!(
                        tokio::time::timeout(second, &mut wait).await.is_err(),
                        "exit overtook the save that follows"
                    );
                    let saved = Then::Saved("app.language".into());
                    let _ = app.update(Message::Settings(Msg::Reply(saved, Ok(json!({})))));
                }
                if mode == "storage" {
                    assert_eq!(app.settings_page.errors["app.language"], "Could not save");
                }
                wait.await
            };
            if mode == "none" || mode == "success" {
                assert_eq!(outcome, Ok(ExitOutcome::Exited));
                if mode == "none" {
                    assert!(start.elapsed().is_zero());
                }
            } else {
                assert_eq!(outcome, Ok(ExitOutcome::Unsaved), "{mode}");
                let _ = app.update(Message::Exited(outcome));
                assert_eq!(app.route.modal, "unsaved-exit");
                if mode == "timeout" {
                    assert_eq!(start.elapsed().as_secs(), 3);
                }
            }
        }
    }

    #[test]
    fn typed_refusals_reach_the_exit_dialog_by_code() {
        use mygs_bridge::lifecycle::Failure;
        for (failure, message) in [
            (
                Failure::ManagementActive,
                "Wait for host operations to finish",
            ),
            (Failure::HostShutdown, "Could not stop the host"),
        ] {
            let mut error = failure.value();
            error["message"] = json!("unrelated wording");
            let outcome = block_on(exit::perform_exit(&mut NativeExit {
                saves: Default::default(),
                exit_mygs: true,
                call: |op: String, _| {
                    let result = if (op == "host.exit") == (failure == Failure::HostShutdown) {
                        Err(error.clone())
                    } else {
                        Ok(json!({}))
                    };
                    async move { result }
                },
            }));
            assert_eq!(outcome, Err(error));
            let mut app = App::default();
            let _ = app.update(Message::Exited(Ok(ExitOutcome::Unsaved)));
            let _ = app.update(Message::Exited(outcome));
            assert_eq!(app.dialogs.error.as_deref(), Some(message));
        }
    }

    #[test]
    fn a_confirmed_exit_records_its_reason() {
        let mut app = App {
            exit_mygs: true,
            ..App::default()
        };
        let mut called = false;
        let _ = app.exited(Ok(ExitOutcome::Exited), || called = true);
        assert!(called);
        assert_eq!(exit_log::reason(), "exit-mygs");
    }
}
