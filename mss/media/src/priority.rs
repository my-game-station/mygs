//! Stream pipeline priority on the host (build list row 2, `hosting.stream_priority`).
//! Each stream child process or thread asks RTKit over D-Bus for a raised nice level and
//! falls back to `setpriority`. One log line says what was granted or why it was refused;
//! a refusal never fails a stream. Nice is per thread on Linux and new threads and children
//! inherit it, so raising a child's main thread right after spawn covers what it starts later.
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::Duration;

/// The nice level asked for; RTKit's default `MinNiceLevel`.
const NICE: i32 = -15;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StreamPriority {
    Off,
    /// Raise the encoder, capture and audio processes; Gamescope stays as it is.
    #[default]
    Auto,
    /// `Auto`, plus `--rt` on the private Gamescope.
    Realtime,
}

/// Off until the host applies its configuration, so a process that was never told does
/// nothing.
static MODE: AtomicU8 = AtomicU8::new(0);

pub fn set_mode(mode: StreamPriority) {
    MODE.store(mode as u8, Ordering::Relaxed);
}

pub fn mode() -> StreamPriority {
    match MODE.load(Ordering::Relaxed) {
        1 => StreamPriority::Auto,
        2 => StreamPriority::Realtime,
        _ => StreamPriority::Off,
    }
}

/// Raise a child process just spawned (its main thread). The D-Bus call can take a moment,
/// so it runs beside the stream, never in its way.
pub fn raise_child(pid: Option<u32>, what: &'static str) {
    let Some(pid) = pid else {
        return;
    };
    if mode() == StreamPriority::Off {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("mygs-priority".into())
        .spawn(move || {
            let line = ladder(what, || rtkit(pid), || nice(pid));
            mygs_library::log::line("media", &line);
        });
}

/// RTKit first, then `setpriority`; the line to log.
fn ladder(
    what: &str,
    rtkit: impl FnOnce() -> Result<(), String>,
    nice: impl FnOnce() -> Result<(), String>,
) -> String {
    let refused = match rtkit() {
        Ok(()) => return format!("priority: {what} raised to nice {NICE} through RTKit"),
        Err(e) => e,
    };
    match nice() {
        Ok(()) => format!("priority: {what} raised to nice {NICE} (RTKit: {refused})"),
        Err(e) => {
            format!("priority: {what} stays at normal priority (RTKit: {refused}; nice: {e})")
        }
    }
}

fn rtkit(pid: u32) -> Result<(), String> {
    let mut command = std::process::Command::new("busctl");
    // `--` keeps the negative nice level from being read as an option.
    command
        .args(["--system", "--timeout=1", "--", "call"])
        .args([
            "org.freedesktop.RealtimeKit1",
            "/org/freedesktop/RealtimeKit1",
            "org.freedesktop.RealtimeKit1",
            "MakeThreadHighPriorityWithPID",
            "tti",
        ])
        .args([pid.to_string(), pid.to_string(), NICE.to_string()])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let output = crate::process::bounded_output(&mut command, Duration::from_secs(3))
        .map_err(|e| format!("{e:#}"))?;
    if output.status.success() {
        return Ok(());
    }
    let reason = String::from_utf8_lossy(&output.stderr);
    Err(reason
        .lines()
        .next()
        .unwrap_or("refused")
        .trim()
        .chars()
        .take(160)
        .collect())
}

fn nice(tid: u32) -> Result<(), String> {
    // On Linux PRIO_PROCESS with a thread id changes that one thread.
    if unsafe { libc::setpriority(libc::PRIO_PROCESS, tid as libc::id_t, NICE) } == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error().to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ladder_stops_at_the_first_grant_and_logs_every_refusal() {
        let unused = || -> Result<(), String> { panic!("fallback after a grant") };
        assert_eq!(
            ladder("encoder", || Ok(()), unused),
            "priority: encoder raised to nice -15 through RTKit"
        );
        assert_eq!(
            ladder("encoder", || Err("no rtkit".into()), || Ok(())),
            "priority: encoder raised to nice -15 (RTKit: no rtkit)"
        );
        assert_eq!(
            ladder(
                "encoder",
                || Err("no rtkit".into()),
                || Err("Permission denied".into())
            ),
            "priority: encoder stays at normal priority (RTKit: no rtkit; nice: Permission denied)"
        );
    }

    #[test]
    fn mode_round_trips_and_defaults() {
        assert_eq!(StreamPriority::default(), StreamPriority::Auto);
        for (mode, text) in [
            (StreamPriority::Off, "\"off\""),
            (StreamPriority::Auto, "\"auto\""),
            (StreamPriority::Realtime, "\"realtime\""),
        ] {
            assert_eq!(serde_json::to_string(&mode).unwrap(), text);
            assert_eq!(serde_json::from_str::<StreamPriority>(text).unwrap(), mode);
        }
    }
}
