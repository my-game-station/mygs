//! Desktop notifications, shared by the Tauri app and the native app: the
//! host's notifications shown over D-Bus (`org.freedesktop.Notifications`). Each has a
//! "default" action, so a click is reported to the handler the app registered.
use serde_json::Value;
use std::collections::{HashMap, VecDeque};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

const TITLE_MAX: usize = 120;
const BODY_MAX: usize = 400;
const ICON_MAX: usize = 1024;
/// Shown notifications remembered for a click; the oldest is forgotten first.
const SHOWN_MAX: usize = 64;
const NOTIFICATIONS: &str = "org.freedesktop.Notifications";
const NOTIFICATIONS_PATH: &str = "/org/freedesktop/Notifications";

/// Text cut to `max` characters, control characters other than newlines as spaces.
/// `markup`: the body is markup, so `& < >` are escaped for it.
fn notification_text(text: &str, max: usize, markup: bool) -> String {
    let mut out = String::new();
    for c in text.chars().take(max) {
        match c {
            '&' if markup => out.push_str("&amp;"),
            '<' if markup => out.push_str("&lt;"),
            '>' if markup => out.push_str("&gt;"),
            '\n' => out.push('\n'),
            c if c.is_control() => out.push(' '),
            c => out.push(c),
        }
    }
    out
}

type NotifyArgs = (
    &'static str,
    u32,
    String,
    String,
    String,
    Vec<&'static str>,
    HashMap<&'static str, zbus::zvariant::Value<'static>>,
    i32,
);

/// The `Notify` arguments: no replaced notification, a "default" action so a click on the
/// notification is reported, no hints, the server's default timeout.
pub fn notify_args(icon: &str, title: &str, body: &str) -> NotifyArgs {
    (
        "MyGS",
        0,
        notification_text(icon, ICON_MAX, false),
        notification_text(title, TITLE_MAX, false),
        notification_text(body, BODY_MAX, true),
        vec!["default", "Open"],
        HashMap::new(),
        -1,
    )
}

/// Server notification id to host notification id, for the notifications still on screen.
static SHOWN: Mutex<VecDeque<(u32, String)>> = Mutex::new(VecDeque::new());

fn remember(shown: &mut VecDeque<(u32, String)>, server_id: u32, host_id: &str) {
    shown.retain(|(id, _)| *id != server_id);
    if shown.len() >= SHOWN_MAX {
        shown.pop_front();
    }
    shown.push_back((server_id, host_id.to_owned()));
}

fn forget(shown: &mut VecDeque<(u32, String)>, server_id: u32) -> Option<String> {
    let index = shown.iter().position(|(id, _)| *id == server_id)?;
    shown.remove(index).map(|(_, host_id)| host_id)
}

type ClickHandler = Box<dyn Fn(&str) + Send + Sync>;
/// What a click on a shown notification does, with the host notification id.
static ON_CLICK: OnceLock<ClickHandler> = OnceLock::new();

/// Sets what a click does; the first handler set stays for the process's life.
pub fn on_click(handler: impl Fn(&str) + Send + Sync + 'static) {
    let _ = ON_CLICK.set(Box::new(handler));
}

// shortcut: the session bus connection is kept for the process's life; a restarted session bus
// needs an app restart, which a new login does anyway.
static BUS: Mutex<Option<zbus::blocking::Connection>> = Mutex::new(None);

/// The session bus, connected once; the first connection starts watching for clicks.
fn session_bus() -> zbus::Result<zbus::blocking::Connection> {
    let mut bus = BUS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(connection) = &*bus {
        return Ok(connection.clone());
    }
    let connection = zbus::blocking::connection::Builder::session()?
        .method_timeout(Duration::from_secs(5))
        .build()?;
    let rule = zbus::MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .interface(NOTIFICATIONS)?
        .path(NOTIFICATIONS_PATH)?
        .build();
    let signals = zbus::blocking::MessageIterator::for_match_rule(rule, &connection, Some(64))?;
    std::thread::spawn(move || watch_clicks(signals));
    *bus = Some(connection.clone());
    Ok(connection)
}

/// A click goes to the handler; a closed notification is forgotten.
fn watch_clicks(signals: zbus::blocking::MessageIterator) {
    for message in signals.flatten() {
        let header = message.header();
        let body = message.body();
        match header.member().map(|m| m.as_str()) {
            Some("ActionInvoked") => {
                let Ok((id, action)) = body.deserialize::<(u32, String)>() else {
                    continue;
                };
                let host_id = forget(&mut SHOWN.lock().unwrap_or_else(|e| e.into_inner()), id);
                if action == "default"
                    && let Some(host_id) = host_id
                    && let Some(handler) = ON_CLICK.get()
                {
                    handler(&host_id);
                }
            }
            Some("NotificationClosed") => {
                if let Ok((id, _reason)) = body.deserialize::<(u32, u32)>() {
                    forget(&mut SHOWN.lock().unwrap_or_else(|e| e.into_inner()), id);
                }
            }
            _ => {}
        }
    }
}

/// Shows one host notification on the desktop (blocking D-Bus call).
pub fn show_notification(icon: &str, note: &Value) -> std::io::Result<()> {
    let args = notify_args(
        icon,
        note["title"].as_str().unwrap_or("MyGS"),
        note["body"].as_str().unwrap_or_default(),
    );
    let reply = session_bus()
        .and_then(|bus| {
            bus.call_method(
                Some(NOTIFICATIONS),
                NOTIFICATIONS_PATH,
                Some(NOTIFICATIONS),
                "Notify",
                &args,
            )
        })
        .map_err(std::io::Error::other)?;
    let server_id: u32 = reply.body().deserialize().map_err(std::io::Error::other)?;
    if let Some(host_id) = note["id"].as_str() {
        remember(
            &mut SHOWN.lock().unwrap_or_else(|e| e.into_inner()),
            server_id,
            host_id,
        );
    }
    Ok(())
}

/// Show each pending notification with `show` unless the app is open; returns the ids that
/// were shown. The first failure (no notification daemon) stops the batch: the rest stay
/// pending in the host for the next try or the next app window.
pub fn present_pending(
    app_open: bool,
    pending: &[Value],
    mut show: impl FnMut(&Value) -> std::io::Result<()>,
) -> Vec<String> {
    let mut shown = Vec::new();
    if app_open {
        return shown;
    }
    for note in pending {
        let Some(id) = note["id"].as_str() else {
            continue;
        };
        if show(note).is_err() {
            break;
        }
        shown.push(id.to_owned());
    }
    shown
}

/// MyGS's icon when the installer put one in the user's icon theme.
pub fn notification_icon() -> String {
    let Ok(instance) = crate::instance() else {
        return String::new();
    };
    let path = crate::bridge::home()
        .join(".local/share/icons/hicolor/256x256/apps")
        .join(format!("{}.png", instance.app_id));
    if path.is_file() {
        path.to_string_lossy().into_owned()
    } else {
        String::new()
    }
}

/// Shows `notes` on the desktop off the async runtime; returns the ids shown.
pub async fn show_all(notes: Vec<Value>) -> Vec<String> {
    let icon = notification_icon();
    // A cancelled tray poll must not keep sending the rest of a blocking
    // notification batch. Dropping the receiver stops it after the current call.
    let (cancelled, owner) = tokio::sync::oneshot::channel::<()>();
    let shown = tokio::task::spawn_blocking(move || {
        present_pending(false, &notes, |note| {
            if cancelled.is_closed() {
                return Err(std::io::ErrorKind::Interrupted.into());
            }
            show_notification(&icon, note)
        })
    })
    .await
    .unwrap_or_default();
    drop(owner);
    shown
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn notify_arguments_carry_a_default_action() {
        let (app, replaces, icon, title, body, actions, hints, timeout) =
            notify_args("/icons/mygs.png", "Portal 2 is ready", "Open it");
        assert_eq!(app, "MyGS");
        assert_eq!(replaces, 0);
        assert_eq!(icon, "/icons/mygs.png");
        assert_eq!(title, "Portal 2 is ready");
        assert_eq!(body, "Open it");
        // Clicking the notification body invokes "default".
        assert_eq!(actions, ["default", "Open"]);
        assert!(hints.is_empty());
        assert_eq!(timeout, -1);
    }

    #[test]
    fn notify_text_is_cleaned_and_cut() {
        let (_, _, _, title, body, ..) = notify_args("", "it's\u{7}", "a\nb & <i>c</i>\u{7}d");
        assert_eq!(title, "it's ");
        assert_eq!(body, "a\nb &amp; &lt;i&gt;c&lt;/i&gt; d");
        let long = "x".repeat(5000);
        let (_, _, _, title, body, ..) = notify_args("", &long, &long);
        assert_eq!(title.len(), TITLE_MAX);
        assert_eq!(body.len(), BODY_MAX);
    }

    #[test]
    fn shown_notifications_are_bounded_and_forgotten_once() {
        let mut shown = VecDeque::new();
        for id in 0..(SHOWN_MAX as u32 + 5) {
            remember(&mut shown, id, &format!("host-{id}"));
        }
        assert_eq!(shown.len(), SHOWN_MAX);
        assert_eq!(forget(&mut shown, 0), None, "the oldest went first");
        assert_eq!(forget(&mut shown, 7).as_deref(), Some("host-7"));
        assert_eq!(forget(&mut shown, 7), None);
        // The server reusing an id replaces the old entry.
        remember(&mut shown, 9, "again");
        assert_eq!(forget(&mut shown, 9).as_deref(), Some("again"));
        assert_eq!(forget(&mut shown, 9), None);
    }

    fn note(id: &str, title: &str) -> Value {
        json!({"id": id, "title": title, "body": "b", "kind": "event"})
    }

    #[test]
    fn nothing_is_shown_while_the_app_is_open() {
        let pending = [note("a", "A")];
        let shown = present_pending(true, &pending, |_| panic!("shown with the app open"));
        assert!(shown.is_empty());
    }

    #[test]
    fn pending_notifications_are_shown_once_and_reported() {
        let pending = [note("a", "A"), note("b", "B"), json!({"title": "no id"})];
        let mut titles = Vec::new();
        let shown = present_pending(false, &pending, |n| {
            titles.push(n["title"].as_str().unwrap().to_owned());
            Ok(())
        });
        assert_eq!(shown, ["a", "b"]);
        assert_eq!(titles, ["A", "B"]);
    }

    #[test]
    fn a_failed_notification_stays_pending_with_the_rest() {
        let pending = [note("a", "A"), note("b", "B"), note("c", "C")];
        let mut calls = 0;
        let shown = present_pending(false, &pending, |_| {
            calls += 1;
            if calls == 2 {
                Err(std::io::Error::other("no notification daemon"))
            } else {
                Ok(())
            }
        });
        assert_eq!(shown, ["a"]);
        assert_eq!(calls, 2, "stops at the first failure");
    }
}
