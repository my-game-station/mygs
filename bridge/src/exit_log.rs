//! One app log line for every way this process ends, so a window that went away is never
//! mistaken for a crash: the reason is set where the exit is decided and written when the
//! app's loop ends (Tauri or iced). A panic is logged by `mygs_library::log::install_panic_hook`. A signal
//! (logout, oomd, SIGKILL) writes nothing here and journald does not record it for an app
//! that is not a service.
//! `std::process::exit` paths in the apps bypass this and log their own line.

use crate::cli::Role;
use std::sync::Mutex;

/// Why the app is exiting; "unexpected" when no MyGS path asked for it (Tauri or GTK quit).
static REASON: Mutex<&str> = Mutex::new("unexpected");

pub fn set(reason: &'static str) {
    *REASON.lock().unwrap_or_else(|e| e.into_inner()) = reason;
}

/// The reason recorded so far.
pub fn reason() -> &'static str {
    *REASON.lock().unwrap_or_else(|e| e.into_inner())
}

/// The reason for an exit through the app's own exit policy.
pub fn policy_reason(exit_mygs: bool) -> &'static str {
    if exit_mygs { "exit-mygs" } else { "quit" }
}

fn line(role: Role, reason: &str) -> String {
    let role = match role {
        Role::App => "app",
        Role::Tray => "tray",
    };
    format!("{role} exit reason={reason} pid={}", std::process::id())
}

/// The app's loop ended: the last line this process writes.
pub fn exited(role: Role) {
    mygs_library::log::line("desktop", &line(role, reason()));
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_policy_exit_names_its_reason() {
        assert_eq!(super::policy_reason(true), "exit-mygs");
        assert_eq!(super::policy_reason(false), "quit");
        let line = super::line(super::Role::App, "quit");
        assert!(line.starts_with("app exit reason=quit pid="), "{line}");
        assert!(
            super::line(super::Role::Tray, "unexpected").starts_with("tray exit reason=unexpected")
        );
    }
}
