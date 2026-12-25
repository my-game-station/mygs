//! Staged Play here: a game moving to another device is staged on the
//! running stream before the old screen closes, and the old screen closes only when the new
//! one has its first picture. This module holds the policy and the measurement lines; the
//! host worker (`mygs_host::screen_switch`) applies them under the host lock.
use mygs_store_contract::codes;
use std::time::{Duration, Instant};
use tokio::sync::oneshot;

/// From Play here (Launch) to the device's Stream: past this the switch is dropped and the
/// old screen simply keeps the game.
pub const STREAM_WAIT: Duration = Duration::from_secs(15);
/// From the staged stream to its first keyframe; past this the old screen keeps playing.
pub const FIRST_PICTURE_WAIT: Duration = Duration::from_secs(3);

/// A Play here waiting for its new screen.
#[derive(Debug)]
pub struct Pending {
    pub device: String,
    requested: Instant,
    /// The new screen's connection, once its stream is staged.
    pub staged: Option<usize>,
    /// What the new device's Launch said it plays, for a hand-over when it cannot be staged.
    pub offer: Option<crate::quality::VideoOffer>,
}

impl Pending {
    pub fn new(device: &str, offer: Option<crate::quality::VideoOffer>, now: Instant) -> Self {
        Self {
            device: device.to_owned(),
            requested: now,
            staged: None,
            offer,
        }
    }
    /// Whether `device`'s Resume and Stream belong to this switch. A staged switch is bounded
    /// by its first-picture wait instead.
    pub fn waits_for(&self, device: &str, now: Instant) -> bool {
        self.device == device
            && (self.staged.is_some()
                || now.saturating_duration_since(self.requested) < STREAM_WAIT)
    }
    /// Check admission before the worker allocates a media lane.
    pub fn check_stage(&self) -> anyhow::Result<()> {
        if self.staged.is_some() {
            return Err(mygs_store_contract::StoreError::new(
                mygs_store_contract::ErrorCategory::Conflict,
                codes::CONFLICT,
                "This switch already has a screen.",
            )
            .into());
        }
        Ok(())
    }

    /// Whether the switch staged on `connection` is this one.
    pub fn staged_on(&self, device: &str, connection: usize) -> bool {
        self.device == device && self.staged == Some(connection)
    }
}

/// When the staged screen got its first keyframe, or the code the device is told when it got
/// none in `wait` (its lane ended or the time ran out).
pub async fn first_picture(
    first: oneshot::Receiver<Instant>,
    wait: Duration,
) -> Result<Instant, &'static str> {
    match tokio::time::timeout(wait, first).await {
        Ok(Ok(at)) => Ok(at),
        _ => Err(codes::SWITCH_NO_PICTURE),
    }
}

pub fn staged_line() -> &'static str {
    "MyGS switch staged"
}

pub fn first_picture_line(staged: Instant, first: Instant) -> String {
    format!(
        "MyGS switch first-picture after_ms={}",
        first.saturating_duration_since(staged).as_millis()
    )
}

/// `old_last_frame_to_new_first_ms` is negative when the new screen showed its first picture
/// before the old one's last (the overlap of a staged switch); `none` when the old screen
/// left before the new one had a picture. `input_cutover_ms` runs from the decision to cut
/// over until the new screen's input reaches the game.
pub fn cutover_line(first: Option<Instant>, old_last: Instant, input_live: Instant) -> String {
    let gap = first.map_or("none".to_owned(), |first| {
        let ms = |d: Duration| i128::try_from(d.as_millis()).unwrap_or(i128::MAX);
        if first >= old_last {
            ms(first - old_last).to_string()
        } else {
            (-ms(old_last - first)).to_string()
        }
    });
    format!(
        "MyGS switch cutover old_last_frame_to_new_first_ms={gap} input_cutover_ms={}",
        input_live.saturating_duration_since(old_last).as_millis()
    )
}

/// After cutover the game takes the new lead's shape (one rebuild, which also moves the stream
/// onto its own route) only while no joined screen watches: a live format change ends joined
/// lanes today. `lanes` counts the new lead's own.
pub fn resize_after_cutover(lead_pending: bool, lanes: usize) -> bool {
    lead_pending && lanes <= 1
}

/// `mode` is width, height and refresh.
pub fn resized_line(from: (u32, u32, u32), to: (u32, u32, u32), after: Duration) -> String {
    format!(
        "MyGS switch resized from={}x{}@{} to={}x{}@{} after_ms={}",
        from.0,
        from.1,
        from.2,
        to.0,
        to.1,
        to.2,
        after.as_millis()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn a_duplicate_stream_cannot_replace_a_staged_switch() {
        let now = tokio::time::Instant::now().into_std();
        let mut pending = Pending::new("phone", None, now);
        assert!(pending.check_stage().is_ok());
        pending.staged = Some(7);

        assert!(pending.waits_for("phone", now));
        assert!(pending.check_stage().is_err());
        assert!(pending.staged_on("phone", 7));
    }

    #[test]
    fn a_switch_waits_for_its_device_until_staged_or_too_late() {
        let now = Instant::now();
        let mut pending = Pending::new("phone", None, now);
        assert!(pending.waits_for("phone", now + Duration::from_secs(2)));
        assert!(!pending.waits_for("tv", now));
        assert!(!pending.waits_for("phone", now + STREAM_WAIT));
        pending.staged = Some(7);
        assert!(pending.waits_for("phone", now + STREAM_WAIT));
        assert!(pending.staged_on("phone", 7));
        assert!(!pending.staged_on("phone", 8));
    }

    #[tokio::test(start_paused = true)]
    async fn no_first_picture_in_time_is_a_typed_failure() {
        let (first, picture) = oneshot::channel();
        let at = Instant::now();
        first.send(at).unwrap();
        assert_eq!(first_picture(picture, FIRST_PICTURE_WAIT).await, Ok(at));
        let (_first, picture) = oneshot::channel::<Instant>();
        assert_eq!(
            first_picture(picture, FIRST_PICTURE_WAIT).await,
            Err(codes::SWITCH_NO_PICTURE)
        );
        // The new screen's lane ended before its keyframe.
        let (first, picture) = oneshot::channel::<Instant>();
        drop(first);
        assert_eq!(
            first_picture(picture, FIRST_PICTURE_WAIT).await,
            Err(codes::SWITCH_NO_PICTURE)
        );
    }

    #[test]
    fn the_game_takes_the_new_leads_shape_only_without_joined_screens() {
        assert!(resize_after_cutover(true, 1));
        assert!(
            !resize_after_cutover(true, 2),
            "a joined screen keeps its lane"
        );
        assert!(!resize_after_cutover(false, 1));
        assert_eq!(
            resized_line(
                (3840, 2160, 60),
                (1920, 1200, 60),
                Duration::from_millis(250)
            ),
            "MyGS switch resized from=3840x2160@60 to=1920x1200@60 after_ms=250"
        );
    }

    #[test]
    fn the_measurement_lines_name_their_fields() {
        let t = Instant::now();
        let ms = Duration::from_millis;
        assert_eq!(
            first_picture_line(t, t + ms(42)),
            "MyGS switch first-picture after_ms=42"
        );
        assert_eq!(
            cutover_line(Some(t), t + ms(30), t + ms(31)),
            "MyGS switch cutover old_last_frame_to_new_first_ms=-30 input_cutover_ms=1"
        );
        assert_eq!(
            cutover_line(None, t, t),
            "MyGS switch cutover old_last_frame_to_new_first_ms=none input_cutover_ms=0"
        );
    }
}
