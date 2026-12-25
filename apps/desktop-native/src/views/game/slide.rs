//! slideMotion translates the sheet through one full sheet width. Closing hands
//! focus back immediately and only the outgoing image remains for the drill.
use super::*;
use iced::time::Instant;
pub(super) fn start(app: &mut App, opening: bool) {
    app.game.sliding = !app.reduced_motion();
    if app.game.sliding {
        let at = app.motion_input.unwrap_or_else(Instant::now);
        app.game
            .slide
            .advance(at, f32::from(opening), tokens::MOTION_DRILL);
    } else {
        app.game.slide = ui::motion::Tween::at(f32::from(opening));
        app.game.leaving_panel = None;
    }
}
pub(super) fn frame(app: &mut App, now: Instant) {
    let target = f32::from(app.panel.is_some());
    app.game.sliding = app.game.slide.advance(now, target, tokens::MOTION_DRILL);
    if app.game.sliding {
        ui::motion::frame_log::frame("game panel", now, app.motion_input);
    } else {
        app.game.leaving_panel = None
    }
}
pub(super) fn layer<'a>(app: &App, body: Element<'a, Message>) -> Element<'a, Message> {
    if !app.game.sliding {
        return body;
    }
    let width = tokens::GAME_PANEL_WIDTH.min((app.window_size.width - tokens::SPACE_6).max(0.));
    let distance = (1. - app.game.slide.value) * width * ui::ahead();
    iced::widget::float(body)
        .translate(move |_, _| iced::Vector::new(distance, 0.))
        .into()
}

/// The way of the Variants sheet.
#[derive(Default)]
pub struct VariantMotion {
    pub moving: bool,
    pub sheet: ui::motion::Tween,
    open: bool,
}
impl VariantMotion {
    pub fn sync(&mut self, open: bool, reduced: bool, at: Instant) {
        if reduced {
            self.sheet = ui::motion::Tween::at(f32::from(open));
            self.moving = false;
        } else if open != self.open {
            let target = f32::from(open);
            self.moving = self.sheet.advance(at, target, tokens::MOTION_DRILL);
        }
        self.open = open;
    }
    pub fn frame(&mut self, now: Instant) {
        let target = f32::from(self.open);
        self.moving = self.sheet.advance(now, target, tokens::MOTION_DRILL);
    }
}

#[test]
fn variants_retain_exit_paint_and_obey_reduced_motion() {
    let mut m = VariantMotion::default();
    let start = Instant::now();
    m.sync(true, false, start);
    m.frame(start);
    m.frame(start + tokens::MOTION_MICRO);
    assert!(m.sheet.value > 0. && m.sheet.value < 1.);
    m.sync(false, false, start + tokens::MOTION_MICRO);
    assert!(m.moving);
    m.frame(start + tokens::MOTION_MICRO);
    m.frame(start + tokens::MOTION_DRILL * 2);
    assert_eq!(m.sheet.value, 0.);
    assert!(!m.moving);
    m.sync(true, true, start + tokens::MOTION_DRILL * 2);
    assert_eq!(m.sheet.value, 1.);
    assert!(!m.moving);
}
