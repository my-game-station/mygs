//! The app release check: port of `lib/state/appUpdate.ts`. At most once a day, only while
//! nothing is played, only with Check for app updates on. A newer release becomes a notice
//! whose action installs an AppImage in place or opens the release page of a package.
use crate::i18n::{Language, t_with};
use serde_json::{Value, json};
use std::time::Duration;

pub const UPDATE_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppUpdateRef {
    pub version: String,
    pub page: String,
    pub in_place: bool,
}

/// A notice for the banners: its text, whether it warns, and the update it offers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notice {
    pub message: String,
    pub warning: bool,
    pub update: Option<AppUpdateRef>,
}

#[derive(Debug, Default)]
pub struct AppUpdate {
    last: Option<Duration>,
    busy: bool,
}

impl AppUpdate {
    /// The `app.update-check` call to make now, if a check is due. `now` is time since start.
    pub fn check(
        &mut self,
        now: Duration,
        enabled: bool,
        channel: &str,
        playing: bool,
    ) -> Option<(&'static str, Value)> {
        let recent = self.last.is_some_and(|last| now < last + UPDATE_INTERVAL);
        if self.busy || recent || !enabled || playing {
            return None;
        }
        self.busy = true;
        self.last = Some(now);
        Some(("app.update-check", json!({ "channel": channel })))
    }

    /// The check's reply: a notice for a newer release. A failure stays quiet; the next
    /// check is a day later.
    pub fn checked(&mut self, language: Language, reply: Result<Value, Value>) -> Option<Notice> {
        self.busy = false;
        let reply = reply.ok()?;
        let (version, page) = (reply["version"].as_str()?, reply["page"].as_str()?);
        Some(Notice {
            message: t_with(language, "notif.appAvailable", &[("version", version)]),
            warning: false,
            update: Some(AppUpdateRef {
                version: version.to_owned(),
                page: page.to_owned(),
                in_place: reply["inPlace"] == json!(true),
            }),
        })
    }
}

/// The call the notice's action makes.
pub fn run(target: &AppUpdateRef) -> (&'static str, Value) {
    if target.in_place {
        ("app.update-install", json!({ "version": target.version }))
    } else {
        ("app.open-url", json!({ "url": target.page }))
    }
}

/// What the player sees after the action ran; `error` is the bridge's message.
pub fn ran(
    language: Language,
    target: &AppUpdateRef,
    result: Result<(), String>,
) -> Option<Notice> {
    match result {
        Err(message) => Some(Notice {
            message,
            warning: true,
            update: None,
        }),
        Ok(()) if target.in_place => Some(Notice {
            message: t_with(
                language,
                "notif.appRestart",
                &[("version", &target.version)],
            ),
            warning: false,
            update: None,
        }),
        Ok(()) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks_once_a_day_never_during_play_or_when_switched_off() {
        let mut update = AppUpdate::default();
        let start = Duration::ZERO;
        assert_eq!(update.check(start, true, "stable", true), None);
        assert_eq!(update.check(start, false, "stable", false), None);
        assert_eq!(
            update.check(start, true, "testing", false),
            Some(("app.update-check", json!({"channel": "testing"})))
        );
        assert_eq!(update.check(start, true, "testing", false), None, "busy");
        let notice = update
            .checked(
                Language::En,
                Ok(json!({"version": "0.31.0", "page": "https://x", "inPlace": true})),
            )
            .unwrap();
        assert_eq!(notice.message, "MyGS 0.31.0 is available");
        assert!(notice.update.unwrap().in_place);
        assert_eq!(update.check(start, true, "testing", false), None, "a day");
        assert!(
            update
                .check(UPDATE_INTERVAL, true, "testing", false)
                .is_some()
        );
    }

    #[test]
    fn no_newer_release_and_a_failed_check_stay_quiet() {
        let mut update = AppUpdate::default();
        update.check(Duration::ZERO, true, "stable", false);
        assert_eq!(update.checked(Language::En, Ok(json!({}))), None);
        assert_eq!(update.checked(Language::En, Err(json!("offline"))), None);
    }

    #[test]
    fn an_appimage_installs_in_place_and_a_package_opens_its_release_page() {
        let mut target = AppUpdateRef {
            version: "0.31.0".into(),
            page: "https://p".into(),
            in_place: true,
        };
        assert_eq!(
            run(&target),
            ("app.update-install", json!({"version": "0.31.0"}))
        );
        assert_eq!(
            ran(Language::En, &target, Ok(())).unwrap().message,
            "Restart MyGS to finish updating to 0.31.0"
        );
        assert!(
            ran(Language::En, &target, Err("No space".into()))
                .unwrap()
                .warning
        );
        target.in_place = false;
        assert_eq!(run(&target), ("app.open-url", json!({"url": "https://p"})));
        assert_eq!(ran(Language::En, &target, Ok(())), None);
    }
}
