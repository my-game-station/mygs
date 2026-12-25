//! The tray: the host's status, Open MyGS, Start or Stop hosting and Exit MyGS.
//! StatusNotifierItem over D-Bus
//! (`ksni`). The status is read from the host every few seconds while the tray is up.
use crate::i18n::{self, Direction, Language, tr};
use serde_json::Value;
use tokio::sync::mpsc::Sender;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayEvent {
    Show,
    /// Start (`true`) or stop hosting.
    Hosting(bool),
    Quit,
}

// ksni calls watcher_online *before* registering. Its service holds the
// tray mutex through registration and watcher_offline on failure. A queued
// Handle::update therefore observes the completed attempt.
pub struct Registration {
    pub changed: std::sync::Arc<tokio::sync::Notify>,
    online: std::sync::atomic::AtomicBool,
    lease: std::sync::Mutex<Option<std::fs::File>>,
}

impl Registration {
    pub fn new(changed: std::sync::Arc<tokio::sync::Notify>) -> Self {
        Self {
            changed,
            online: true.into(),
            lease: Default::default(),
        }
    }

    fn watcher(&self, online: bool) {
        self.online
            .store(online, std::sync::atomic::Ordering::Release);
        if online {
            self.changed.notify_one();
        } else {
            self.lease.lock().unwrap().take();
        }
    }

    pub fn completed(&self, publish: impl FnOnce() -> std::io::Result<std::fs::File>) {
        if self.online.load(std::sync::atomic::Ordering::Acquire) {
            let mut lease = self.lease.lock().unwrap();
            if lease.is_none() {
                *lease = publish()
                    .inspect_err(|e| {
                        mygs_library::log::line(
                            "tray",
                            &format!("cannot publish icon registration: {e}"),
                        )
                    })
                    .ok();
            }
        }
    }
}

#[test]
fn late_watcher_requires_completed_registration_and_disconnect_revokes_it() {
    use ksni::Tray as _;
    let tray = Tray {
        registration: Registration::new(Default::default()),
        instance: mygs_bridge::instance_for(None).unwrap(),
        sender: tokio::sync::mpsc::channel(1).0,
        language: Language::En,
        status: None,
    };
    assert!(tray.watcher_offline(ksni::OfflineReason::No));
    tray.registration.completed(|| panic!("no watcher"));
    tray.watcher_online();
    tray.watcher_offline(ksni::OfflineReason::No);
    tray.registration
        .completed(|| panic!("registration failed"));
    tray.watcher_online();
    assert!(tray.registration.lease.lock().unwrap().is_none());
    tray.registration.completed(tempfile::tempfile);
    assert!(tray.registration.lease.lock().unwrap().is_some());
    tray.watcher_offline(ksni::OfflineReason::No);
    assert!(tray.registration.lease.lock().unwrap().is_none());
}

pub struct Tray {
    pub registration: Registration,
    pub instance: mygs_bridge::Instance,
    pub sender: Sender<TrayEvent>,
    pub language: Language,
    /// The host's last `status`, `None` while it does not answer.
    pub status: Option<Value>,
}

impl Tray {
    fn send(&mut self, event: TrayEvent) {
        // A full queue means the app is busy with earlier clicks; one more adds nothing.
        let _ = self.sender.try_send(event);
    }
}

/// The status line for the host's `status` reply, in the Tauri tray's words and order.
pub fn status_line(status: Option<&Value>) -> &'static str {
    match status {
        Some(s) if s["stream_game_running"] == true || s["local_game_running"] == true => {
            tr("MyGS · Game running")
        }
        Some(s) if s["hosting_enabled"] == false => tr("MyGS · Hosting off"),
        Some(s) if s["state"] == "Ready" => tr("MyGS · Host available"),
        _ => tr("MyGS · Host offline"),
    }
}

/// One menu entry: its words, the click (`None`: a line that only informs).
pub type Entry = (String, Option<TrayEvent>);

/// The tray menu's entries, in order. Hosting names the action and waits for the host.
pub fn entries(language: Language, status: Option<&Value>) -> Vec<Entry> {
    let hosting = status.map(|s| s["hosting_enabled"] != false);
    vec![
        (status_line(status).to_owned(), None),
        // The Tauri tray's own words; the catalogue has no key for them.
        (tr("Open MyGS").to_owned(), Some(TrayEvent::Show)),
        (
            if hosting == Some(false) {
                tr("Go online")
            } else {
                tr("Go offline")
            }
            .to_owned(),
            hosting.map(|on| TrayEvent::Hosting(!on)),
        ),
        (i18n::t(language, "window.exit"), Some(TrayEvent::Quit)),
    ]
}

impl ksni::Tray for Tray {
    fn watcher_online(&self) {
        self.registration.watcher(true);
    }
    fn watcher_offline(&self, _: ksni::OfflineReason) -> bool {
        self.registration.watcher(false);
        true
    }
    fn id(&self) -> String {
        self.instance.tray_id.into()
    }
    fn title(&self) -> String {
        self.instance.title.into()
    }
    fn icon_name(&self) -> String {
        self.instance.app_id.into()
    }
    fn tool_tip(&self) -> ksni::ToolTip {
        ksni::ToolTip {
            title: status_line(self.status.as_ref()).into(),
            ..Default::default()
        }
    }
    fn text_direction(&self) -> ksni::TextDirection {
        match i18n::direction(self.language) {
            Direction::Rtl => ksni::TextDirection::RightToLeft,
            Direction::Ltr => ksni::TextDirection::LeftToRight,
        }
    }
    fn activate(&mut self, _x: i32, _y: i32) {
        self.send(TrayEvent::Show);
    }
    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        entries(self.language, self.status.as_ref())
            .into_iter()
            .map(|(label, event)| {
                ksni::menu::StandardItem {
                    label,
                    enabled: event.is_some(),
                    activate: Box::new(move |tray: &mut Self| {
                        if let Some(event) = event {
                            tray.send(event);
                        }
                    }),
                    ..Default::default()
                }
                .into()
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn the_menu_shows_the_status_then_opens_hosts_and_exits_in_the_language_shown() {
        let offline = entries(Language::En, None);
        let words: Vec<&str> = offline.iter().map(|(w, _)| w.as_str()).collect();
        assert_eq!(
            words,
            [
                "MyGS · Host offline",
                "Open MyGS",
                "Go offline",
                "Exit MyGS"
            ]
        );
        let clicks: Vec<_> = offline.iter().map(|(_, e)| *e).collect();
        assert_eq!(
            clicks,
            [None, Some(TrayEvent::Show), None, Some(TrayEvent::Quit)],
            "the status informs and Hosting waits for the host"
        );
        let ready = json!({"state": "Ready", "hosting_enabled": true});
        let on = entries(Language::En, Some(&ready));
        assert_eq!(on[0].0, "MyGS · Host available");
        assert_eq!(
            on[2],
            ("Go offline".into(), Some(TrayEvent::Hosting(false)))
        );
        let off = json!({"state": "Ready", "hosting_enabled": false});
        assert_eq!(
            entries(Language::En, Some(&off))[2],
            ("Go online".into(), Some(TrayEvent::Hosting(true)))
        );
        assert_eq!(
            entries(Language::Ar, None)[3].0,
            i18n::t(Language::Ar, "window.exit")
        );
    }

    #[test]
    fn the_status_line_says_the_most_pressing_state_first() {
        let line = |v: Value| status_line(Some(&v));
        assert_eq!(
            line(json!({"state": "Ready", "local_game_running": true})),
            "MyGS · Game running"
        );
        assert_eq!(
            line(json!({"stream_game_running": true})),
            "MyGS · Game running"
        );
        assert_eq!(
            line(json!({"state": "Ready", "hosting_enabled": false})),
            "MyGS · Hosting off"
        );
        assert_eq!(line(json!({"state": "Starting"})), "MyGS · Host offline");
    }
}
