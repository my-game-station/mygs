//! Wait for Streamscope's first picture.
use anyhow::{Result, ensure};
use serde_json::Value;

/// Only a receiver that reads session events can hold its no-video timer.
pub fn listed(server: &[String], session_events: bool) -> bool {
    session_events
        && server
            .iter()
            .any(|c| c == mss_transport::CAPTURE_FALLBACK_CAPABILITY)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    Waiting,
}

/// Read the waiting event; older hosts may also send a retired status.
pub fn status(event: &Value) -> Option<Result<Status>> {
    if event["type"] != "capture.status" || event["state"] != "waiting" {
        return None;
    }
    Some((|| {
        ensure!(
            event.as_object().is_some_and(|value| value.len() == 2),
            "invalid capture status"
        );
        Ok(Status::Waiting)
    })())
}

/// Stop holding the no-video timer after a picture arrives.
pub fn video_arrived(hold: &mut Option<u64>, decoded: u64) -> bool {
    hold.take_if(|at| decoded > *at).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn capture_status_events_are_read_and_others_are_left_alone() {
        let read = |v: Value| status(&v).map(|r| r.ok());
        assert_eq!(
            read(json!({"type":"capture.status","state":"waiting"})),
            Some(Some(Status::Waiting))
        );
        assert_eq!(
            read(json!({"type":"capture.status","state":"waiting","extra":1})),
            Some(None)
        );
        assert_eq!(
            read(json!({"type":"stream.format","epoch":4,"width":1280,"height":720,"fps":60})),
            None
        );
    }

    #[test]
    fn the_no_video_hold_ends_on_a_new_picture() {
        let mut hold = Some(4);
        assert!(!video_arrived(&mut hold, 4));
        assert!(video_arrived(&mut hold, 5));
        assert_eq!(hold, None);
    }
}
