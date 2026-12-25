//! The cursor apart from the picture (`session.cursor`, `cursor-apart-v1`): what the host
//! sends each screen while the compositor leaves the cursor out of the shared picture.
use mss_media::cursor::{CursorSnapshot, CursorState};
use mss_transport::cursor::{CursorEvent, hex};

/// One device's cursor stream.
#[derive(Debug, Default)]
pub struct CursorSession {
    draw: bool,
    hide_pending: bool,
    sent_image: u64,
    sent_state: Option<CursorState>,
}

impl CursorSession {
    /// The compositor changed how the cursor is delivered.
    pub fn draw(&mut self, draw: bool) -> Option<bool> {
        if draw == self.draw {
            return None;
        }
        self.draw = draw;
        self.hide_pending = !draw;
        // Drawing again starts from the current image and position.
        self.sent_image = 0;
        self.sent_state = None;
        Some(draw)
    }

    /// What to send for the newest snapshot: the image once per change, then the position
    /// when it moved. Nothing while the device does not draw.
    pub fn events(&mut self, snapshot: &CursorSnapshot) -> Vec<CursorEvent> {
        let mut events = Vec::new();
        if std::mem::take(&mut self.hide_pending) {
            events.push(CursorEvent::InPicture);
        }
        if !self.draw || snapshot.state.width == 0 || snapshot.state.height == 0 {
            return events;
        }
        let state = snapshot.state;
        if state.visible
            && state.id != self.sent_image
            && let Some(image) = snapshot.image.as_ref().filter(|image| image.id == state.id)
        {
            events.push(CursorEvent::Image {
                id: image.id,
                width: image.width,
                height: image.height,
                hot_x: image.hot_x,
                hot_y: image.hot_y,
                rgba: hex(&image.rgba),
            });
            self.sent_image = image.id;
        }
        if self.sent_state != Some(state) {
            events.push(CursorEvent::State {
                id: state.id,
                visible: state.visible,
                x: state.x,
                y: state.y,
                width: state.width,
                height: state.height,
                t_ns: state.t_ns,
            });
            self.sent_state = Some(state);
        }
        events
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mss_media::cursor::CursorImage;
    use std::sync::Arc;

    fn snapshot(id: u64, visible: bool, x: i32) -> CursorSnapshot {
        CursorSnapshot {
            image: Some(Arc::new(CursorImage {
                id: 5,
                width: 1,
                height: 1,
                hot_x: 0,
                hot_y: 0,
                rgba: vec![1, 2, 3, 4],
            })),
            state: CursorState {
                id,
                visible,
                x,
                y: 0,
                width: 1920,
                height: 1080,
                t_ns: x as u64,
            },
        }
    }

    fn kinds(events: &[CursorEvent]) -> Vec<&'static str> {
        events
            .iter()
            .map(|event| match event {
                CursorEvent::Image { .. } => "image",
                CursorEvent::InPicture => "in-picture",
                CursorEvent::State { visible: true, .. } => "shown",
                CursorEvent::State { visible: false, .. } => "hidden",
            })
            .collect()
    }

    #[test]
    fn a_device_that_does_not_draw_gets_nothing_and_keeps_the_cursor_in_the_picture() {
        let mut session = CursorSession::default();
        assert!(session.events(&snapshot(5, true, 1)).is_empty());
        // `draw: false` from a device that never drew changes nothing either.
        assert_eq!(session.draw(false), None);
        assert!(session.events(&snapshot(5, true, 2)).is_empty());
    }

    #[test]
    fn the_image_goes_once_and_positions_follow() {
        let mut session = CursorSession::default();
        assert_eq!(session.draw(true), Some(true));
        assert_eq!(
            kinds(&session.events(&snapshot(5, true, 1))),
            ["image", "shown"]
        );
        assert_eq!(kinds(&session.events(&snapshot(5, true, 2))), ["shown"]);
        assert!(session.events(&snapshot(5, true, 2)).is_empty());
        let CursorEvent::Image { rgba, .. } = &session.events(&{
            let mut s = snapshot(5, true, 3);
            s.image = Some(Arc::new(CursorImage {
                id: 6,
                width: 1,
                height: 1,
                hot_x: 0,
                hot_y: 0,
                rgba: vec![9, 9, 9, 9],
            }));
            s.state.id = 6;
            s
        })[0] else {
            panic!("a new image goes first")
        };
        assert_eq!(rgba, "09090909");
    }

    #[test]
    fn hide_and_show() {
        let mut session = CursorSession::default();
        session.draw(true);
        session.events(&snapshot(5, true, 1));
        assert_eq!(kinds(&session.events(&snapshot(0, false, 1))), ["hidden"]);
        // The image was sent already: showing it again needs no second copy.
        assert_eq!(kinds(&session.events(&snapshot(5, true, 1))), ["shown"]);
    }

    #[test]
    fn stopping_and_drawing_again_resends_the_image() {
        let mut session = CursorSession::default();
        session.draw(true);
        session.events(&snapshot(5, true, 1));
        assert_eq!(session.draw(false), Some(false));
        assert_eq!(
            kinds(&session.events(&snapshot(5, true, 4))),
            ["in-picture"]
        );
        assert_eq!(session.draw(true), Some(true));
        assert_eq!(
            kinds(&session.events(&snapshot(5, true, 4))),
            ["image", "shown"]
        );
    }

    #[tokio::test]
    async fn moves_coalesce_while_a_write_is_in_flight() {
        let (tx, mut rx) = tokio::sync::watch::channel(CursorSnapshot::default());
        let mut session = CursorSession::default();
        session.draw(true);
        for x in 0..100 {
            tx.send_replace(snapshot(5, true, x));
        }
        rx.changed().await.unwrap();
        let events = session.events(&rx.borrow_and_update());
        assert_eq!(kinds(&events), ["image", "shown"]);
        assert!(matches!(events[1], CursorEvent::State { x: 99, .. }));
        assert!(!rx.has_changed().unwrap());
    }
}

#[cfg(test)]
#[test]
fn falling_back_hides_the_separate_cursor_on_every_screen() {
    let mut lead = CursorSession::default();
    let mut joined = CursorSession::default();
    let visible = CursorSnapshot {
        state: CursorState {
            visible: true,
            id: 1,
            width: 1920,
            height: 1080,
            ..Default::default()
        },
        ..Default::default()
    };
    for screen in [&mut lead, &mut joined] {
        screen.draw(true);
        assert!(!screen.events(&visible).is_empty());
    }
    for screen in [&mut lead, &mut joined] {
        screen.draw(false);
        assert!(matches!(
            screen.events(&visible).as_slice(),
            [CursorEvent::InPicture]
        ));
        assert!(screen.events(&visible).is_empty());
    }
}
