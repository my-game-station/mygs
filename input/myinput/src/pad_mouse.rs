//! Gamepad as mouse: in mouse mode the left stick moves the pointer, the right stick
//! scrolls, A and B are the left and right buttons, and the pads read as released to the
//! game. Holding Start alone for `HOLD` switches the mode when the hold is enabled
//! (`input.pad_mouse_hold`); a quick Start tap still reaches the game, a held one never.
//! Trackpads pass through in either mode: the layout engine (`mapping_layout`) handles them.
use crate::{ControllerState, InputState, MAX_HI_RES_SCROLL};
use std::time::{Duration, Instant};

pub const HOLD: Duration = Duration::from_millis(750);
/// How long a withheld quick Start tap is pressed for the game after its release.
const TAP: Duration = Duration::from_millis(60);
const START: u32 = 1 << 7;
const SOUTH: u32 = 1;
const EAST: u32 = 1 << 1;
const DEAD_ZONE: f32 = 0.15;
/// Pointer pixels per second at full deflection.
const POINTER_SPEED: f32 = 1500.;
/// Wheel notches per second at full deflection.
const SCROLL_SPEED: f32 = 12.;
/// A longer gap (a stalled client) moves no further than this.
const MAX_STEP: Duration = Duration::from_millis(100);

#[derive(Clone, Copy, Debug, PartialEq)]
enum Start {
    Up,
    /// Start alone since then, withheld from the game.
    Pending(Instant),
    /// Start pressed in a chord (Start+Select and the like): it reaches the game.
    Passing,
    /// The hold switched the mode: this press never reaches the game.
    Swallowed,
}

pub struct PadMouse {
    hold: bool,
    active: bool,
    start: Start,
    start_slot: u8,
    tap_until: Option<Instant>,
    /// The client's last state, its one-shot pointer motion removed.
    raw: InputState,
    last_out: InputState,
    moved_at: Option<Instant>,
    carry: [f32; 4],
    changed: bool,
}

/// The stick after the dead zone, with a squared curve: slow near the centre for aiming,
/// fast at the edge. Radial, so diagonals are not faster.
pub fn curve(stick: [f32; 2]) -> [f32; 2] {
    let magnitude = stick[0].hypot(stick[1]);
    if !magnitude.is_finite() || magnitude <= DEAD_ZONE {
        return [0., 0.];
    }
    let n = ((magnitude.min(1.) - DEAD_ZONE) / (1. - DEAD_ZONE)).powi(2);
    [stick[0] / magnitude * n, stick[1] / magnitude * n]
}

fn pads(state: &mut InputState) -> Vec<(u8, &mut ControllerState)> {
    if state.controllers.is_empty() {
        vec![(0, &mut state.controller)]
    } else {
        let slots = state.controllers.iter_mut();
        slots.map(|c| (c.slot, &mut c.state)).collect()
    }
}

impl PadMouse {
    /// `hold`: holding Start switches the mode (`input.pad_mouse_hold`).
    pub fn new(hold: bool) -> Self {
        Self {
            hold,
            active: false,
            start: Start::Up,
            start_slot: 0,
            tap_until: None,
            raw: InputState::default(),
            last_out: InputState::default(),
            moved_at: None,
            carry: [0.; 4],
            changed: false,
        }
    }
    pub fn active(&self) -> bool {
        self.active
    }
    pub fn set_active(&mut self, on: bool) {
        self.changed |= self.active != on;
        self.active = on;
    }
    /// The mode changed since the last call (by the hold or `set_active`).
    pub fn take_changed(&mut self) -> bool {
        std::mem::take(&mut self.changed)
    }
    /// The slot and controller generation whose Start was pressed last, for its feedback.
    pub fn start_pad(&self) -> (u8, u64) {
        let slot = self.start_slot;
        let generation = self.raw.controllers.iter().find(|c| c.slot == slot);
        (slot, generation.map_or(0, |c| c.generation))
    }
    /// The client left: nothing it held is replayed. The mode stays for its return.
    pub fn release(&mut self) {
        self.raw = InputState::default();
        self.last_out = InputState::default();
        self.start = Start::Up;
        self.tap_until = None;
    }
    /// A client state: what the game and the desktop get instead.
    pub fn input(&mut self, state: InputState, now: Instant) -> InputState {
        self.raw = InputState {
            mouse_delta: [0, 0],
            mouse_scroll: [0, 0],
            motion_total: None,
            scroll_total: None,
            scroll_hi_res: None,
            ..state.clone()
        };
        let mut out = self.output(now);
        // A hi-res step replaces the notches on the host, so the pointer's notches join it.
        out.scroll_hi_res = state.scroll_hi_res.map(|hi| {
            [0, 1].map(|i| {
                (out.mouse_scroll[i] * 120)
                    .saturating_add(hi[i])
                    .clamp(-MAX_HI_RES_SCROLL, MAX_HI_RES_SCROLL)
            })
        });
        for i in 0..2 {
            let add = |a: i32, b: i32| a.saturating_add(b).clamp(-32767, 32767);
            out.mouse_delta[i] = add(out.mouse_delta[i], state.mouse_delta[i]);
            out.mouse_scroll[i] = add(out.mouse_scroll[i], state.mouse_scroll[i]);
        }
        out
    }
    /// Between client states: the new output when it changed (pointer motion, a hold
    /// reached, the end of a replayed tap).
    pub fn tick(&mut self, now: Instant) -> Option<InputState> {
        if !self.hold && !self.active && self.tap_until.is_none() {
            return None;
        }
        let before = self.last_out.clone();
        let out = self.output(now);
        let moved = out.mouse_delta != [0, 0] || out.mouse_scroll != [0, 0];
        (moved || out != before || self.changed).then_some(out)
    }

    fn output(&mut self, now: Instant) -> InputState {
        let mut out = self.raw.clone();
        if self.hold {
            self.start_hold(&mut out, now);
        }
        if let Some(until) = self.tap_until {
            if now < until {
                let slot = self.start_slot;
                for (_, pad) in pads(&mut out).into_iter().filter(|(s, _)| *s == slot) {
                    pad.buttons |= START;
                }
            } else {
                self.tap_until = None;
            }
        }
        if self.active {
            self.pointer(&mut out, now);
        } else {
            self.moved_at = None;
            self.carry = [0.; 4];
        }
        self.last_out = InputState {
            mouse_delta: [0, 0],
            mouse_scroll: [0, 0],
            scroll_hi_res: None,
            ..out.clone()
        };
        out
    }

    fn start_hold(&mut self, out: &mut InputState, now: Instant) {
        let mut pads = pads(out);
        let held = pads
            .iter()
            .find(|(_, p)| p.buttons & START != 0)
            .map(|(s, _)| *s);
        let chord = pads.iter().any(|(_, p)| p.buttons & !START != 0);
        self.start = match (self.start, held) {
            (_, None) => {
                if let Start::Pending(_) = self.start {
                    // Released before the hold: the game gets its Start press now.
                    self.tap_until = Some(now + TAP);
                }
                Start::Up
            }
            (Start::Up, Some(slot)) => {
                self.start_slot = slot;
                if chord {
                    Start::Passing
                } else {
                    Start::Pending(now)
                }
            }
            (Start::Pending(_), Some(_)) if chord => Start::Passing,
            (Start::Pending(since), Some(_)) if now.saturating_duration_since(since) >= HOLD => {
                self.set_active(!self.active);
                Start::Swallowed
            }
            (state, Some(_)) => state,
        };
        if matches!(self.start, Start::Pending(_) | Start::Swallowed) {
            for (_, pad) in &mut pads {
                pad.buttons &= !START;
            }
        }
    }

    fn pointer(&mut self, out: &mut InputState, now: Instant) {
        let (mut left, mut right, mut buttons) = ([0f32; 2], [0f32; 2], 0);
        for (_, pad) in pads(out) {
            for i in 0..2 {
                left[i] += pad.left_stick[i];
                right[i] += pad.right_stick[i];
            }
            buttons |= pad.buttons;
            // The game sees the pad released while the mode is on; its seat stays.
            *pad = ControllerState {
                trackpads: std::mem::take(&mut pad.trackpads),
                ..ControllerState::default()
            };
        }
        if buttons & SOUTH != 0 {
            out.mouse_buttons |= 1;
        }
        if buttons & EAST != 0 {
            out.mouse_buttons |= 2;
        }
        let dt = self
            .moved_at
            .map_or(Duration::ZERO, |at| now.saturating_duration_since(at))
            .min(MAX_STEP)
            .as_secs_f32();
        self.moved_at = Some(now);
        let (pointer, scroll) = (curve(left), curve(right));
        // Right stick up scrolls up (wheel positive); stick y grows downward.
        let speeds = [
            pointer[0] * POINTER_SPEED,
            pointer[1] * POINTER_SPEED,
            scroll[0] * SCROLL_SPEED,
            -scroll[1] * SCROLL_SPEED,
        ];
        let mut whole = [0i32; 4];
        for i in 0..4 {
            if speeds[i] == 0. {
                self.carry[i] = 0.;
                continue;
            }
            let total = self.carry[i] + speeds[i] * dt;
            whole[i] = total.trunc() as i32;
            self.carry[i] = total.fract();
        }
        out.mouse_delta = [whole[0], whole[1]];
        out.mouse_scroll = [whole[2], whole[3]];
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ControllerSnapshot;

    fn pad(buttons: u32, left: [f32; 2], right: [f32; 2]) -> InputState {
        InputState {
            controller: ControllerState {
                buttons,
                left_stick: left,
                right_stick: right,
                ..Default::default()
            },
            ..Default::default()
        }
    }
    fn ms(t: Instant, n: u64) -> Instant {
        t + Duration::from_millis(n)
    }

    #[test]
    fn the_curve_has_a_dead_zone_and_full_speed_at_the_edge() {
        assert_eq!(curve([0.1, 0.]), [0., 0.]);
        assert_eq!(curve([1., 0.]), [1., 0.]);
        assert_eq!(curve([0., -2.]), [0., -1.]);
        let half = curve([0.575, 0.])[0];
        assert!((half - 0.25).abs() < 1e-3, "{half}");
        assert_eq!(curve([f32::NAN, 0.]), [0., 0.]);
    }

    #[test]
    fn holding_start_switches_the_mode_and_no_start_reaches_the_game() {
        let t = Instant::now();
        let mut m = PadMouse::new(true);
        for n in [0, 20, 400, 740] {
            let out = m.input(pad(START, [0.; 2], [0.; 2]), ms(t, n));
            assert_eq!(out.controller.buttons & START, 0, "at {n} ms");
            assert!(!m.active());
        }
        // The hold is reached between client states, on the host's tick.
        let out = m.tick(ms(t, 750)).expect("the mode changed");
        assert!(m.active() && m.take_changed());
        assert_eq!(out.controller.buttons, 0);
        let out = m.input(pad(START, [0.; 2], [0.; 2]), ms(t, 900));
        assert_eq!(out.controller.buttons & START, 0);
        let out = m.input(pad(0, [0.; 2], [0.; 2]), ms(t, 950));
        assert_eq!(out.controller.buttons & START, 0, "no tap after a hold");
        assert_eq!(m.tick(ms(t, 1100)), None);
        // Held again: back to the game, still without a Start.
        m.input(pad(START, [0.; 2], [0.; 2]), ms(t, 2000));
        let out = m.input(pad(START, [0.; 2], [0.; 2]), ms(t, 2800));
        assert!(!m.active() && m.take_changed());
        assert_eq!(out.controller.buttons & START, 0);
    }

    #[test]
    fn a_quick_tap_reaches_the_game_after_release() {
        let t = Instant::now();
        let mut m = PadMouse::new(true);
        let out = m.input(pad(START, [0.; 2], [0.; 2]), t);
        assert_eq!(out.controller.buttons & START, 0);
        let out = m.input(pad(0, [0.; 2], [0.; 2]), ms(t, 100));
        assert_eq!(out.controller.buttons & START, START, "the tap is replayed");
        let out = m.tick(ms(t, 200)).expect("the replayed tap ends");
        assert_eq!(out.controller.buttons & START, 0);
        assert!(!m.active());
    }

    #[test]
    fn start_in_a_chord_passes_at_once() {
        let t = Instant::now();
        let mut m = PadMouse::new(true);
        let select = 1 << 6;
        let out = m.input(pad(START | select, [0.; 2], [0.; 2]), t);
        assert_eq!(out.controller.buttons, START | select);
        let out = m.input(pad(START | select, [0.; 2], [0.; 2]), ms(t, 1000));
        assert_eq!(out.controller.buttons, START | select);
        assert!(!m.active());
    }

    #[test]
    fn with_the_hold_off_start_is_untouched() {
        let t = Instant::now();
        let mut m = PadMouse::new(false);
        for n in [0, 800, 2000] {
            let out = m.input(pad(START, [0.; 2], [0.; 2]), ms(t, n));
            assert_eq!(out.controller.buttons, START);
        }
        assert_eq!(m.tick(ms(t, 2100)), None);
        assert!(!m.active());
    }

    #[test]
    fn mouse_mode_moves_scrolls_and_clicks_and_mutes_the_pad() {
        let t = Instant::now();
        let mut m = PadMouse::new(false);
        m.set_active(true);
        let state = pad(SOUTH | EAST, [1., 0.], [0., -1.]);
        let out = m.input(state.clone(), t);
        assert_eq!(out.controller, ControllerState::default());
        assert_eq!(out.mouse_buttons, 3);
        assert_eq!(out.mouse_delta, [0, 0], "no time has passed");
        let out = m.tick(ms(t, 100)).expect("the stick is held");
        assert_eq!(out.mouse_delta, [150, 0]);
        assert_eq!(out.mouse_scroll, [0, 1]);
        // A stall moves at most one step's worth.
        let out = m.tick(ms(t, 2000)).unwrap();
        assert_eq!(out.mouse_delta, [150, 0]);
        // The client's own mouse motion is kept.
        let mut own = pad(0, [0.; 2], [0.; 2]);
        own.mouse_delta = [3, 4];
        assert_eq!(m.input(own, ms(t, 2010)).mouse_delta, [3, 4]);
    }

    #[test]
    fn client_hi_res_scroll_passes_through_and_is_never_replayed() {
        let t = Instant::now();
        let mut m = PadMouse::new(false);
        let mut own = pad(0, [0.; 2], [0.; 2]);
        own.scroll_hi_res = Some([0, 45]);
        own.scroll_total = Some([0, 45]);
        assert_eq!(m.input(own, t).scroll_hi_res, Some([0, 45]));
        m.set_active(true);
        assert_eq!(m.tick(ms(t, 10)).and_then(|o| o.scroll_hi_res), None);
    }

    #[test]
    fn every_pad_is_muted_and_its_seat_kept() {
        // The layout engine's own trackpad pointer still reads the contacts.
        let trackpads = vec![crate::TouchContact {
            id: 1,
            x: 0.5,
            y: 0.5,
            pressure: 1.,
        }];
        let mut m = PadMouse::new(false);
        m.set_active(true);
        let state = InputState {
            controllers: vec![ControllerSnapshot {
                slot: 2,
                generation: 1,
                state: ControllerState {
                    buttons: SOUTH,
                    trackpads: trackpads.clone(),
                    ..Default::default()
                },
            }],
            ..Default::default()
        };
        let out = m.input(state, Instant::now());
        assert_eq!(out.controllers.len(), 1);
        let muted = ControllerState {
            trackpads,
            ..Default::default()
        };
        assert_eq!(out.controllers[0].state, muted);
        assert_eq!(out.mouse_buttons, 1);
    }
}
