//! JSON lines between the desktop and its single-attempt web sign-in child.
use crate::bridge;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::io::BufRead;
use std::time::Duration;
use tokio::sync::oneshot;

pub const FLAG: &str = "--web-sign-in";
const POLL: Duration = Duration::from_millis(500);

/// The ways the helper signs in: its window, or an installed browser it drives.
pub const METHODS: &[&str] = &["web_page", "browser_capture"];

/// The store and the sign-in method after `--web-sign-in` (the window when none is given).
pub fn arguments(args: &[String]) -> Option<(String, String)> {
    let at = args.iter().position(|a| a == FLAG)?;
    let store = args
        .get(at + 1)
        .filter(|s| bridge::valid_store_id(s))?
        .clone();
    let method = match args.get(at + 2) {
        Some(method) => METHODS.iter().find(|m| method.as_str() == **m)?,
        None => METHODS[0],
    };
    Some((store, method.to_string()))
}

/// The native child gets a bounded JSON string before any cancellation line.
/// The old Tauri entry point still takes its title from arguments.
pub fn title_line(name: &str) -> String {
    let title: String = name.chars().filter(|c| !c.is_control()).take(48).collect();
    format!("{}\n", json!(title))
}

pub fn read_title(input: &mut impl BufRead) -> Option<String> {
    use std::io::Read;
    let mut line = String::new();
    input.take(512).read_line(&mut line).ok()?;
    serde_json::from_str(&line).ok()
}

pub fn terminal(snapshot: &Value) -> bool {
    terminal_state(snapshot["state"].as_str().unwrap_or_default())
}

pub(crate) fn terminal_state(state: &str) -> bool {
    !matches!(state, "waiting" | "exchanging")
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Snapshot {
    pub id: String,
    /// Kept for IPC compatibility; remote addresses and auth codes are never sent.
    pub url: String,
    pub state: String,
    pub expires_at: u64,
    pub error: Option<String>,
    pub library_synced: bool,
}

pub const CANCEL: &[u8] = b"cancel\n";
pub const OPEN_FAILED: &str = "Could not open the sign-in window. Try again";
pub const NO_DISPLAY: &str = "sign-in-no-display";

/// Only these codes can cross the helper boundary. Display text stays local.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    Open,
    NoDisplay,
    Window,
    WebKit,
    Terminated,
    MissingPage,
    InvalidPage,
    Cancelled,
    Expired,
    Exchange,
    Timeout,
    NoBrowser,
    BrowserClosed,
}

impl Failure {
    const TABLE: &'static [(Self, &'static str, &'static str)] = &[
        (Self::Open, "sign-in-open-failed", OPEN_FAILED),
        (Self::NoDisplay, NO_DISPLAY, OPEN_FAILED),
        (
            Self::Window,
            "sign-in-window-failed",
            "Could not create the sign-in window. Try again",
        ),
        (
            Self::WebKit,
            "sign-in-webkit-failed",
            "Could not start the sign-in browser. Try again",
        ),
        (
            Self::Terminated,
            "sign-in-webkit-terminated",
            "The sign-in browser stopped. Try again",
        ),
        (
            Self::MissingPage,
            "sign-in-missing-page",
            "The store did not offer a sign-in page",
        ),
        (
            Self::InvalidPage,
            "sign-in-invalid-page",
            "The sign-in page address is invalid",
        ),
        (
            Self::Cancelled,
            "sign-in-cancelled",
            "Sign-in was cancelled",
        ),
        (
            Self::Expired,
            "sign-in-expired",
            "Sign-in expired. Try again",
        ),
        (
            Self::Exchange,
            "sign-in-exchange-failed",
            "Sign-in could not be completed. Try again",
        ),
        (
            Self::Timeout,
            "sign-in-timeout",
            "Sign-in timed out while connecting. Try again",
        ),
        (
            Self::NoBrowser,
            "sign-in-no-browser",
            "No supported browser is installed",
        ),
        (
            Self::BrowserClosed,
            "sign-in-browser-closed",
            "The browser closed before sign-in finished",
        ),
    ];

    pub fn from_code(code: &str) -> Self {
        Self::TABLE
            .iter()
            .find(|row| row.1 == code)
            .map_or(Self::Open, |row| row.0)
    }
    pub fn code(self) -> &'static str {
        Self::TABLE.iter().find(|row| row.0 == self).unwrap().1
    }
    pub fn message(self) -> &'static str {
        Self::TABLE.iter().find(|row| row.0 == self).unwrap().2
    }
    pub fn from_error(error: &anyhow::Error) -> Self {
        error.downcast_ref::<Self>().copied().unwrap_or(Self::Open)
    }
}
impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.message())
    }
}
impl std::error::Error for Failure {}

pub fn friendly(mut value: Value) -> Value {
    if let Some(code) = value["error"].as_str() {
        value["error"] = json!(Failure::from_code(code).message());
    }
    value
}

impl Snapshot {
    fn checked(mut self) -> Option<Self> {
        if self.id.len() != 32
            || !self.id.bytes().all(|b| b.is_ascii_hexdigit())
            || !matches!(
                self.state.as_str(),
                "waiting" | "exchanging" | "cancelled" | "connected" | "expired" | "failed"
            )
        {
            return None;
        }
        self.url.clear();
        if let Some(code) = &self.error {
            self.error = Some(Failure::from_code(code).code().into());
        }
        Some(self)
    }
}

/// Discard unrelated output. Never forward arbitrary fields or free-form diagnostics.
pub fn parse(line: &str) -> Option<Value> {
    let value: Value = serde_json::from_str(line).ok()?;
    if let Some(message) = value["failed"].as_str() {
        return Some(json!({"failed":Failure::from_code(message).code()}));
    }
    let snapshot: Snapshot = serde_json::from_value(value).ok()?;
    serde_json::to_value(snapshot.checked()?).ok()
}

#[derive(Default)]
pub struct Reporter {
    last: Option<String>,
}
impl Reporter {
    pub fn line(&mut self, snapshot: &Value) -> Option<String> {
        let snapshot: Snapshot = serde_json::from_value(snapshot.clone()).ok()?;
        let line = serde_json::to_string(&snapshot.checked()?).ok()?;
        if self.last.as_ref() == Some(&line) {
            return None;
        }
        self.last = Some(line.clone());
        Some(line)
    }
}

fn say(line: &str) {
    use std::io::Write;
    let _ = writeln!(std::io::stdout().lock(), "{line}");
}

pub fn open_failed() {
    say(&json!({"failed":Failure::Open.code()}).to_string());
}

pub fn no_display() -> Snapshot {
    Snapshot {
        id: uuid::Uuid::new_v4().simple().to_string(),
        url: String::new(),
        state: "failed".into(),
        expires_at: 0,
        error: Some(NO_DISPLAY.into()),
        library_synced: false,
    }
}

pub fn report_no_display() {
    say(&serde_json::to_string(&no_display()).expect("serializable snapshot"));
}

/// A dedicated thread lets the runtime stop even while the parent holds stdin open.
pub fn cancellation(input: impl BufRead + Send + 'static) -> oneshot::Receiver<()> {
    let (tx, rx) = oneshot::channel();
    std::thread::spawn(move || {
        for line in input.lines() {
            match line {
                Ok(line) if line.trim() != "cancel" => continue,
                _ => break,
            }
        }
        let _ = tx.send(());
    });
    rx
}

pub async fn follow(
    store: String,
    name: String,
    method: String,
    mut cancel: oneshot::Receiver<()>,
) -> i32 {
    let started = tokio::select! {
        biased;
        _ = &mut cancel => return 0,
        result = bridge::start_web_sign_in(json!({"store": store, "name": name, "method": method})) => result,
    };
    let mut snapshot = match started {
        Ok(value) => value,
        Err(error) => {
            let failure = Failure::from_error(&error);
            mygs_library::log::line("sign-in", failure.code());
            say(&json!({"failed": failure.code()}).to_string());
            return 1;
        }
    };
    let id = snapshot["id"].clone();
    let mut reporter = Reporter::default();
    loop {
        if let Some(line) = reporter.line(&snapshot) {
            say(&line);
        }
        if terminal(&snapshot) {
            return 0;
        }
        let action = tokio::select! {
            _ = &mut cancel => "store.web-sign-in.cancel",
            () = tokio::time::sleep(POLL) => "store.web-sign-in.status",
        };
        match bridge::dispatch(action.into(), json!({"id":id})).await {
            Ok(next) => snapshot = next,
            Err(_) => return 1,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_flag_takes_the_store_and_its_method() {
        let args = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            arguments(&args(&["mygs-sign-in", FLAG, "epic", "browser_capture"])),
            Some(("epic".into(), "browser_capture".into()))
        );
        assert_eq!(
            arguments(&args(&["mygs-sign-in", FLAG, "epic"])),
            Some(("epic".into(), "web_page".into()))
        );
        assert_eq!(
            arguments(&args(&["mygs-sign-in", FLAG, "epic", "Epic Games"])),
            None
        );
        assert_eq!(arguments(&args(&["mygs-sign-in", FLAG])), None);
        assert_eq!(arguments(&args(&["mygs-sign-in", FLAG, "--tray"])), None);
        assert_eq!(arguments(&args(&["mygs-sign-in", "--tray"])), None);
    }

    #[test]
    fn private_title_is_bounded_and_preserves_the_following_cancel() {
        let input = format!(
            "{}cancel\n",
            title_line(&format!("Name\n{}", "x".repeat(1000)))
        );
        let mut reader = input.as_bytes();
        assert_eq!(
            read_title(&mut reader).unwrap(),
            format!("Name{}", "x".repeat(44))
        );
        assert_eq!(reader, CANCEL);
        assert!(read_title(&mut &b"cancel\n"[..]).is_none());
    }

    #[test]
    fn only_failure_codes_cross_the_protocol() {
        for &(failure, code, message) in Failure::TABLE {
            assert_eq!(Failure::from_code(code), failure);
            let line = json!({"failed":code}).to_string();
            assert_eq!(parse(&line).unwrap()["failed"], code);
            assert_eq!(friendly(json!({"error":code}))["error"], message);
            assert_eq!(
                parse(&json!({"failed":message}).to_string()).unwrap()["failed"],
                Failure::Open.code()
            );
        }
    }

    #[test]
    fn a_snapshot_is_printed_once_per_change_without_its_address() {
        let mut reporter = Reporter::default();
        let waiting = json!({"id": "0123456789abcdef0123456789abcdef","expires_at":9,"library_synced":false,"error":null, "url": "https://x.test/?code=1", "state": "waiting"});
        let line = reporter.line(&waiting).unwrap();
        assert!(!line.contains("code=1"), "{line}");
        assert_eq!(reporter.line(&waiting), None);
        let done = json!({"id": "0123456789abcdef0123456789abcdef","expires_at":9,"library_synced":false,"error":null, "url": "", "state": "connected"});
        assert!(reporter.line(&done).is_some());
        assert!(terminal(&done) && !terminal(&waiting));
        assert!(!terminal(&json!({"state": "exchanging"})));
    }

    #[test]
    fn protocol_only_passes_snapshot_fields_and_known_errors() {
        let mut value = json!({"id":"0123456789abcdef0123456789abcdef","expires_at":9,"library_synced":false,"error":"cookie=secret","url":"https://example.test/?code=secret","state":"failed","token":"secret"});
        let line = Reporter::default().line(&value).unwrap();
        assert!(!line.contains("secret"));
        assert_eq!(parse(&line).unwrap()["error"], Failure::Open.code());
        assert_eq!(
            parse(r#"{"failed":"token=secret"}"#).unwrap()["failed"],
            Failure::Open.code()
        );
        value["id"] = json!("secret");
        assert!(parse(&value.to_string()).is_none());
        assert!(parse("starting").is_none());
        assert!(parse(r#"{"state":"waiting"}"#).is_none());
    }

    #[tokio::test]
    async fn eof_or_cancel_stops_before_requesting_a_page() {
        use std::io::{BufReader, Write, pipe};
        for close in [true, false] {
            let (input, mut parent) = pipe().unwrap();
            let stop = cancellation(BufReader::new(input));
            parent.write_all(b"unrelated\n").unwrap();
            if close {
                drop(parent);
            } else {
                parent.write_all(CANCEL).unwrap();
            }
            tokio::time::timeout(Duration::from_secs(2), async {
                while stop.is_empty() {
                    tokio::task::yield_now().await;
                }
                assert_eq!(
                    follow("fixture".into(), String::new(), "web_page".into(), stop).await,
                    0
                );
            })
            .await
            .unwrap();
        }
    }
}
