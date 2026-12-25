//! Steam Cloud never stops a launch. When Cloud is
//! unavailable the game plays with this host's saves and uploads later; an interrupted
//! pre-launch download gets back the saves from before it, and the next launch downloads.
use serde_json::Value;

/// A Cloud refusal: its public code. A conflict the transfer met is one too: Steam settles
/// conflicts by save time, so one left over plays this host's saves.
pub(crate) fn refusal(error: &anyhow::Error) -> Option<String> {
    let issue: Value = error
        .to_string()
        .strip_prefix("cloud-action-required:")?
        .parse()
        .ok()?;
    Some(
        issue["code"]
            .as_str()
            .unwrap_or("cloud_unavailable")
            .to_owned(),
    )
}

/// What a refused Steam preparation does next.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Next {
    /// The refusal stands.
    Stop,
    /// Put back the saves from before the interrupted download, then play local.
    Restore,
    /// Play this host's saves and upload later (`cloud-local`).
    Local,
}
/// What another preparation to play local costs within the deadline: a core start and
/// sign-in. A try that still overruns it loses nothing (the launch reports a timeout).
pub(crate) const LOCAL_TRY: std::time::Duration = std::time::Duration::from_secs(60);
/// A download retry at its worst: a core start and sign-in (60 s), then status, compare,
/// archive and sync at their 75 s request limit. It never fits the preparation deadline, so
/// an interrupted download goes straight to its exact restore and the next launch downloads
/// again.
const RETRY_TRY: std::time::Duration = std::time::Duration::from_secs(60 + 4 * 75);
const _: () = assert!(RETRY_TRY.as_secs() > crate::admission::PREPARATION_DEADLINE.as_secs());

/// What the fallback needs once a slow download is cut: the core's stop or its end by pid
/// (15 s), the Steam-app close wait (30 s), the exact restore (5 s), then a local try.
const FALLBACK: std::time::Duration =
    std::time::Duration::from_secs(15 + 30 + 5 + LOCAL_TRY.as_secs());
/// The last moment after the launch's start a download can be cut with the fallback still
/// fitting the preparation deadline (70 s).
const CUT_AFTER: std::time::Duration =
    crate::admission::PREPARATION_DEADLINE.saturating_sub(FALLBACK);
/// When a try's Cloud step may be cut, if at all: only a standalone launch that began
/// on an interrupted download (`restarted`), whose re-download is bounded so it never fails
/// every launch on a slow link. A fresh download keeps the whole deadline, and the Steam app
/// route is never cut (it does not restore under the Steam app).
pub(crate) fn cut_point(
    launch_started: std::time::Instant,
    restarted: bool,
) -> Option<std::time::Instant> {
    restarted.then_some(launch_started + CUT_AFTER)
}
/// A try's Cloud step, cut at `cut` (`None` returned) when the entry is still in its Download
/// phase then, so the exact restore and a local try still fit. On a restarted launch that
/// phase is the earlier launch's, so a step still at status or compare is cut too: like
/// Cloud unavailable, it plays local and the background retry settles it.
pub(crate) async fn cut_when_slow<T>(
    transfer: impl std::future::Future<Output = T>,
    cut: Option<tokio::time::Instant>,
    in_flight: impl FnOnce() -> bool,
) -> Option<T> {
    // Boxed: inline, the Cloud step's future overflows a worker stack on the launch path.
    let mut transfer = Box::pin(transfer);
    if let Some(cut) = cut {
        match tokio::time::timeout_at(cut, &mut transfer).await {
            Ok(done) => return Some(done),
            Err(_) if in_flight() => return None,
            Err(_) => {}
        }
    }
    Some(transfer.await)
}

/// The step after a Cloud refusal with public `code`. A legacy receiver's bounded
/// preparation ignores the Cloud action, so it never tries again; an interrupted download is
/// restored exactly (a retry could not finish within the deadline); no local try starts that
/// cannot start within it; MyGS progress the Steam app may replace and that could not be
/// backed up keeps its question.
pub(crate) fn next_step(
    legacy: bool,
    code: &str,
    elapsed: std::time::Duration,
    in_flight: bool,
    action: Option<&str>,
) -> Next {
    let left = crate::admission::PREPARATION_DEADLINE.saturating_sub(elapsed);
    // The player's answer, whose replaced side could not be kept: only a new answer goes on.
    let not_kept = code.starts_with("conflict_preservation_")
        && matches!(action, Some("cloud-use-local" | "cloud-use-remote"));
    if legacy
        || not_kept
        || code.starts_with("official_client_")
        || code.starts_with("mygs_progress_")
    {
        Next::Stop
    } else if in_flight {
        // The exact restore is a quick local step: always taken, whatever time is left.
        Next::Restore
    } else if left < LOCAL_TRY {
        Next::Stop
    } else if action != Some("cloud-local") {
        Next::Local
    } else {
        Next::Stop
    }
}

/// Whether a local try still fits the deadline after the Steam-app close wait.
pub(crate) fn try_fits(elapsed: std::time::Duration) -> bool {
    elapsed + LOCAL_TRY <= crate::admission::PREPARATION_DEADLINE
}

/// Whether a pre-launch download of `app` is in flight, reading only this launch's entries
/// for a standalone launch. An unreadable journal is an error: the fallback stops rather
/// than restore.
pub(crate) fn download_in_flight(app: u32, standalone: bool) -> anyhow::Result<bool> {
    mygs_store_steam::standalone::cloud::download_in_flight_for(
        &mygs_store_steam::default_root()?,
        app,
        standalone,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn marker(issue: &str) -> anyhow::Error {
        anyhow::anyhow!("cloud-action-required:{issue}")
    }

    #[test]
    fn a_local_try_the_close_wait_left_no_room_for_does_not_start() {
        use std::time::Duration;
        assert!(try_fits(Duration::from_secs(120)));
        assert!(!try_fits(Duration::from_secs(121)));
    }
    #[test]
    fn a_launch_on_an_interrupted_download_restores_and_plays_local_in_time() {
        use std::time::{Duration, Instant};
        let start = Instant::now();
        let cut = cut_point(start, true).unwrap();
        // Stopped, the Steam-app close wait, the exact restore, and a local try still fits.
        let stopped = cut - start + Duration::from_secs(15);
        assert_eq!(
            next_step(false, "sync_timeout", stopped, true, None),
            Next::Restore
        );
        assert!(try_fits(stopped + Duration::from_secs(30 + 5)));
        // A fresh download, and the Steam app route, are never cut.
        assert_eq!(cut_point(start, false), None);
    }
    #[tokio::test(start_paused = true)]
    async fn only_a_restarted_download_still_in_flight_is_cut() {
        use tokio::time::{Duration, Instant, sleep};
        let slow = || async {
            sleep(Duration::from_secs(150)).await;
            "done"
        };
        let start = std::time::Instant::now();
        let restarted = cut_point(start, true).map(Instant::from_std);
        // A launch that began on an interrupted download, still downloading: cut.
        assert_eq!(cut_when_slow(slow(), restarted, || true).await, None);
        // Its download done by then (no longer in flight): not cut.
        assert_eq!(
            cut_when_slow(slow(), restarted, || false).await,
            Some("done")
        );
        // A fresh slow download is never cut: it keeps the whole deadline.
        let fresh = cut_point(start, false).map(Instant::from_std);
        assert_eq!(cut_when_slow(slow(), fresh, || true).await, Some("done"));
    }
    #[test]
    fn a_refused_preparation_restores_or_plays_local_within_its_bounds() {
        use std::time::Duration;
        let early = Duration::from_secs(20);
        let step = |code, in_flight, action| next_step(false, code, early, in_flight, action);
        assert_eq!(step("cloud_setup_unavailable", false, None), Next::Local);
        // A conflict the transfer met plays local too.
        assert_eq!(step("versions_diverged", false, None), Next::Local);
        assert_eq!(step("sync_failed", false, Some("cloud-local")), Next::Stop);
        // An answer whose backup failed never starts the game; without an answer it plays.
        let failed = "conflict_preservation_failed";
        for answer in ["cloud-use-local", "cloud-use-remote"] {
            assert_eq!(step(failed, false, Some(answer)), Next::Stop);
        }
        assert_eq!(step(failed, false, None), Next::Local);
        // An interrupted download is never downloaded again within this launch: a retry
        // at its limits could outlast the deadline, so its exact restore comes at once,
        // however early, and with no time left for anything else.
        assert_eq!(step("download_interrupted", true, None), Next::Restore);
        assert_eq!(
            next_step(false, "sync_failed", Duration::ZERO, true, None),
            Next::Restore
        );
        assert_eq!(
            next_step(false, "sync_failed", Duration::from_secs(170), true, None),
            Next::Restore
        );
        // The one question left.
        assert_eq!(step("official_client_not_running", false, None), Next::Stop);
        assert_eq!(step("mygs_progress_close_steam", false, None), Next::Stop);
        // A legacy receiver, or a deadline that leaves no room for another try.
        assert_eq!(
            next_step(true, "sync_timeout", early, false, None),
            Next::Stop
        );
        assert_eq!(
            next_step(false, "sync_failed", Duration::from_secs(150), false, None),
            Next::Stop
        );
    }
    #[test]
    fn every_cloud_refusal_falls_back_and_nothing_else_does() {
        let setup = marker(
            r#"{"code":"cloud_setup_unavailable","state":"unavailable","stage":"reference_plan","actions":["cloud-retry","cloud-local"]}"#,
        );
        assert_eq!(refusal(&setup), Some("cloud_setup_unavailable".into()));
        let interrupted =
            marker(r#"{"code":"download_interrupted","state":"failed","actions":["cloud-retry"]}"#);
        assert_eq!(refusal(&interrupted), Some("download_interrupted".into()));
        // A conflict the transfer met (Cloud moved) plays local too.
        let conflict = marker(
            r#"{"code":"versions_diverged","state":"conflict","actions":["cloud-use-local","cloud-use-remote","cloud-local"]}"#,
        );
        assert_eq!(refusal(&conflict), Some("versions_diverged".into()));
        assert_eq!(refusal(&anyhow::anyhow!("core start failed")), None);
        // A cleanup failure wraps the marker: it is never retried.
        assert_eq!(
            refusal(&setup.context("Steam cleanup remains quarantined")),
            None
        );
    }
}
