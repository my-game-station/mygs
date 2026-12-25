//! `GET /mygs/v1/host/log`: the host's diagnostic report for a paired phone or TV, so a
//! problem on a host can be looked into from another device. It carries the version, the
//! log level and the newest lines of the host log. Lines were redacted when written; they
//! are redacted again and every path is replaced, so no host path or secret leaves.
// shortcut: the messages themselves, error chains included, leave as written, for every
// paired device; put the route behind an owner switch if a log line ever says too much.
use super::wire::WireReply;
use super::{Shared, blocking};
use crate::feature::TrustedClient;
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Arc;

pub const PATH: &str = "/mygs/v1/host/log";
const LINES: usize = 400;
const WINDOW: u64 = 256 * 1024;

/// Replaces every path. One starts at a `/` that does not follow a letter or digit, or at a
/// drive letter before `:\` (a path inside Proton), and may hold spaces: it runs to its
/// closing `"` when it opened with one, else to the next `: ` or the end of the line.
fn scrub(line: &str) -> String {
    let line = mygs_library::log::redact(line);
    let bytes = line.as_bytes();
    let mut out = String::with_capacity(line.len());
    let (mut copied, mut at) = (0, 0);
    while at < bytes.len() {
        let drive = bytes[at].is_ascii_alphabetic() && bytes[at + 1..].starts_with(b":\\");
        // `at` is an ASCII byte here, so a character boundary.
        let before = (bytes[at] == b'/' || drive)
            .then(|| line[..at].chars().next_back())
            .filter(|before| !before.is_some_and(char::is_alphanumeric));
        let Some(before) = before else {
            at += 1;
            continue;
        };
        let rest = &line[at..];
        let end = (before == Some('"'))
            .then(|| rest.find('"'))
            .flatten()
            .or_else(|| rest.find(": "))
            .unwrap_or(rest.len());
        out.push_str(&line[copied..at]);
        out.push_str("<path>");
        at += end;
        copied = at;
    }
    out.push_str(&line[copied..]);
    out
}

/// The report for the log at `log` (none when the host's stderr is not a log file).
pub fn report(log: Option<&Path>) -> Value {
    let lines: Vec<String> = log
        .and_then(|path| mygs_library::log_file::tail(path, LINES, WINDOW).ok())
        .unwrap_or_default()
        .iter()
        .map(|line| scrub(line))
        .collect();
    json!({
        "version": env!("CARGO_PKG_VERSION"),
        "log_level": mygs_library::log::level().name(),
        "lines": lines,
    })
}

pub(super) async fn route(
    shared: &Arc<Shared>,
    method: &str,
    client: Option<&TrustedClient>,
) -> WireReply {
    if method != "GET" {
        return WireReply::error(405, "method-not-allowed");
    }
    if !super::controllers::paired(shared, client).await {
        return WireReply::error(403, "not-paired");
    }
    let report = blocking(|| {
        // The log this host appends to, current after any rotation.
        let log = mygs_library::log_file::stderr_path()
            .and_then(|p| mygs_library::log_file::current_log(&p));
        report(log.as_deref())
    })
    .await;
    WireReply::json(200, &report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_and_secrets_never_leave_and_messages_stay() {
        for (line, scrubbed) in [
            (
                "2026-11-24T10:00:00.000Z myhost[7] host cannot open /home/player/.local/share/x.json: denied",
                "2026-11-24T10:00:00.000Z myhost[7] host cannot open <path>: denied",
            ),
            // A path with spaces has no end of its own: the rest of the line goes with it.
            (
                "guardian exe=/mnt/Big Disk/SteamLibrary/steamapps/common/Elden Ring/eldenring.exe pid=7",
                "guardian exe=<path>",
            ),
            (
                "launch exe=\"/mnt/Big Disk/Elden Ring/x.exe\" cwd=\"/opt/My Games\" (~/x) a/b ratio 3/4",
                "launch exe=\"<path>\" cwd=\"<path>\" (~<path>",
            ),
            (
                "proton Z:\\home\\ali\\Games\\Elden Ring\\x.exe: not found",
                "proton <path>: not found",
            ),
            ("wine exe=C:\\Program Files\\x.exe", "wine exe=<path>"),
            (
                "roots a,/home/player/x </home/player/y> {/home/player/z}",
                "roots a,<path>",
            ),
            ("failed: /a/b: /c d/e: gone", "failed: <path>: <path>: gone"),
            ("fetch https://example.org/a b", "fetch https:<path>"),
            (
                "sent 3/4 at 50 MB/s over TCP/IP n/a",
                "sent 3/4 at 50 MB/s over TCP/IP n/a",
            ),
            (
                "unicode \u{e9}/x \u{2014} /y",
                "unicode \u{e9}/x \u{2014} <path>",
            ),
        ] {
            assert_eq!(scrub(line), scrubbed);
        }
        assert!(!scrub("store token=abcdefghijklmnopqrstuvwxyz0123456789").contains("abcdefghij"));
    }

    #[test]
    fn the_report_holds_the_newest_scrubbed_lines() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("host.log");
        let text: String = (0..500)
            .map(|n| format!("line {n} at /tmp/{n}\n"))
            .collect();
        std::fs::write(&log, text).unwrap();
        let full = report(Some(&log));
        let lines = full["lines"].as_array().unwrap();
        assert_eq!(lines.len(), LINES);
        assert_eq!(lines[LINES - 1], "line 499 at <path>");
        assert_eq!(full["log_level"], "normal");
        assert_eq!(report(None)["lines"], json!([]));
    }
}
