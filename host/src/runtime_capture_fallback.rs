//! Streamscope's first-picture status and recovery from proven GPU failures.
use super::RunningGame;
use mss_capture::GpuFailureReason;
use std::time::{Duration, Instant};

pub(super) const FIRST_PICTURE_LIMIT: Duration = mss_transport::GAME_READY_TIMEOUT;

#[derive(Default)]
pub(super) struct FirstPicture {
    pub(super) since: Option<Instant>,
    sent: bool,
}

impl RunningGame {
    pub(super) fn first_picture_wait(&self) -> Option<(bool, Duration)> {
        let spec = self.attachment_spec.as_ref()?;
        Some((
            spec.media_route.sent_frames().any(),
            self.first_picture.since?.elapsed(),
        ))
    }

    /// Whether the screen got its first picture, and how long it has waited; none detached.
    pub fn first_picture_status(&self) -> Option<(bool, Duration)> {
        self.first_picture_wait()
    }

    pub(super) fn first_picture_overdue(&self) -> Option<String> {
        let (sent, waited) = self.first_picture_wait()?;
        (!sent && waited >= FIRST_PICTURE_LIMIT).then(|| {
            format!(
                "the game sent no picture within {} s",
                FIRST_PICTURE_LIMIT.as_secs()
            )
        })
    }

    /// A Steam core game with no picture, no window and no running program of its own did not
    /// start; when its program is unknown, Steam answering it is not running decides. Asked once. A core already out of step is not asked: the fallbacks go on.
    /// One that stops answering this check cannot sync the game's saves any more, so the game
    /// with no window ends as not started too, its Cloud session kept to record the upload.
    pub async fn never_reached_steam(&mut self) -> bool {
        if self.first_picture_overdue().is_none() {
            return false;
        }
        let (Some(app), Some(runtime)) = (
            self.steam_app_unconfirmed.take(),
            self.steam_runtime.as_mut(),
        ) else {
            return false;
        };
        let shown = self.compositor.ready_events.as_ref().is_some_and(|events| {
            *events.subscribe().borrow() != mss_media::GameReadyState::Waiting
        });
        // A running program started the game: a missing picture is a capture problem.
        let program = self
            .steam_program
            .as_mut()
            .and_then(|program| program.running());
        if shown || !runtime.usable() || program == Some(true) {
            return false;
        }
        match runtime.app_running(app).await {
            Ok(Some(false)) => {
                runtime.abandon();
                // A game that never ran changed no saves; its abandoned core would answer nothing.
                if let Some(cloud) = self.steam_cloud.as_mut() {
                    cloud.not_started();
                }
                self.steam_cloud = None;
                true
            }
            _ => !runtime.usable(),
        }
    }

    pub fn capture_status_due(&mut self) -> Option<serde_json::Value> {
        let (sent, waited) = self.first_picture_wait()?;
        if sent
            || waited >= FIRST_PICTURE_LIMIT
            || self.first_picture.sent
            || !self.screen_lists(mss_transport::CAPTURE_FALLBACK_CAPABILITY)
        {
            return None;
        }
        self.first_picture.sent = true;
        Some(serde_json::json!({"type":"capture.status","state":"waiting"}))
    }

    pub fn forget_capture_status(&mut self) {
        self.first_picture.sent = false;
    }

    pub(super) fn reset_capture_status(&mut self) {
        self.first_picture = FirstPicture {
            since: Some(Instant::now()),
            sent: false,
        };
    }

    fn gpu_failure(&self) -> Option<GpuFailureReason> {
        if !self.gpu_capture {
            return None;
        }
        self.tasks
            .iter()
            .find_map(|task| *task.gpu_failure.lock().unwrap())
    }

    /// The same running Streamscope instance can be read through system memory.
    pub fn take_gpu_fallback(
        &mut self,
        subscribed: bool,
    ) -> Option<(mss_media::VideoConfig, GpuFailureReason)> {
        if !subscribed && !self.can_retry_capture_in_place() {
            // Once video has gone out, the receiver needs a replacement format.
            return None;
        }
        let reason = self.gpu_failure()?;
        let spec = self.attachment_spec.as_mut()?;
        self.gpu_capture = false;
        spec.gpu = false;
        // A failed worker may have reserved an epoch that was never published.
        // Reuse the last accepted epoch so recovery can publish its successor.
        spec.epoch = self.media_epoch;
        let mut video = spec.video.clone();
        self.reset_capture_status();
        video.encoder = mss_media::Encoder::Auto;
        Some((video, reason))
    }

    pub fn reported_capture(&self) -> &'static str {
        if self.gpu_capture && !self.va_copied.load(std::sync::atomic::Ordering::Relaxed) {
            "compositor_gpu"
        } else {
            "compositor"
        }
    }
}
