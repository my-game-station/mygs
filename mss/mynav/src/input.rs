// Adapted from Xalia Input and UiDom, Copyright (c) 2022 Esme Povirk. MIT, see ../LICENSE-Xalia.
use serde::Deserialize;
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    #[default]
    Disconnected,
    Released,
    Pressed,
    AnalogJoystick,
    AnalogButton,
    #[serde(skip)]
    Repeat,
    #[serde(skip)]
    Pulse,
    #[serde(skip)]
    PixelDelta,
}
use Kind::*;
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Default)]
pub struct State {
    #[serde(rename = "state")]
    pub kind: Kind,
    #[serde(default)]
    pub x: i16,
    #[serde(default)]
    pub y: i16,
}
impl State {
    pub fn new(kind: Kind) -> Self {
        Self { kind, x: 0, y: 0 }
    }
    pub fn intensity(self) -> i16 {
        match self.kind {
            Pressed | Repeat | Pulse => 32767,
            AnalogJoystick | PixelDelta => self.x.saturating_abs().max(self.y.saturating_abs()),
            AnalogButton => self.x,
            _ => 0,
        }
    }
    pub fn pressed(self) -> bool {
        if self.kind == PixelDelta {
            self.intensity() > 0
        } else {
            self.intensity() >= 10000
        }
    }
    pub fn just_pressed(self, prev: Self) -> bool {
        self.kind == Pulse
            || (prev.kind != Disconnected
                && self.kind != PixelDelta
                && (self.kind == Repeat || self.pressed() && !prev.pressed()))
    }
    pub fn combine(self, b: Self) -> Self {
        let rank = |s: Self| match s.kind {
            Pulse => 6,
            Repeat => 5,
            PixelDelta if s.pressed() => 4,
            Pressed => 3,
            AnalogJoystick | AnalogButton | PixelDelta => 2,
            Released => 1,
            Disconnected => 0,
        };
        if rank(b) > rank(self)
            || rank(b) == 2 && rank(self) == 2 && b.intensity() >= self.intensity()
        {
            b
        } else {
            self
        }
    }
    pub fn deadzone(mut self, d: f64) -> Self {
        let edge = |x: i16| {
            if x > 0 {
                1. - x as f64 / 32767.
            } else {
                -1. - x as f64 / 32768.
            }
        };
        match self.kind {
            AnalogJoystick => {
                let e = edge(self.x).abs().min(edge(self.y).abs());
                let m = if 1. - e <= d {
                    0.
                } else {
                    (1. - e / (1. - d)) / (1. - e)
                };
                self.x = (self.x as f64 * m).round_ties_even() as i16;
                self.y = (self.y as f64 * m).round_ties_even() as i16;
            }
            AnalogButton => {
                let e = edge(self.x);
                let a = e / (1. - d);
                self.x = if 1. - e <= d {
                    0
                } else if a > 0. {
                    ((1. - a) * 32767.).round_ties_even() as i16
                } else {
                    ((-1. - a) * 32768.).round_ties_even() as i16
                };
            }
            _ => {}
        }
        self
    }
    pub fn directions(self) -> [i16; 4] {
        [
            self.x.saturating_neg().max(0),
            self.y.max(0),
            self.y.saturating_neg().max(0),
            self.x.max(0),
        ]
    }
}
#[derive(Debug, Deserialize, PartialEq)]
pub struct Input {
    pub action: String,
    #[serde(flatten)]
    pub state: State,
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn combine_and_edges() {
        let a = State {
            kind: AnalogJoystick,
            x: -32768,
            y: 15000,
        };
        let b = State {
            kind: AnalogButton,
            x: 32767,
            y: 0,
        };
        assert_eq!(a.combine(b), b);
        assert_eq!(b.combine(a), a);
        assert_eq!(a.combine(State::new(Pressed)).kind, Pressed);
        assert_eq!(State::new(Pulse).combine(State::new(Repeat)).kind, Pulse);
        assert!(!a.just_pressed(State::default()));
        assert!(a.just_pressed(State::new(Released)));
        assert_eq!(a.deadzone(0.2).directions(), [32767, 15000, 0, 0]);
        assert_eq!(
            State {
                x: 6000,
                y: -3000,
                ..a
            }
            .deadzone(0.2)
            .intensity(),
            0
        );
        assert_eq!(
            State {
                x: -16384,
                y: 8192,
                ..a
            }
            .deadzone(0.2)
            .directions(),
            [12288, 6144, 0, 0]
        );
    }
}

/// GameControllerInput button order, followed by synthesized axes.
/// The SDL artwork and glyph map are unused by the headless helper.
pub const ACTIONS: &[&str] = &[
    "A",
    "B",
    "X",
    "Y",
    "back",
    "guide",
    "start",
    "LS",
    "RS",
    "LB",
    "RB",
    "dpad_up",
    "dpad_down",
    "dpad_left",
    "dpad_right",
    "misc1",
    "right_paddle1",
    "left_paddle1",
    "right_paddle2",
    "left_paddle2",
    "touchpad",
    "misc2",
    "misc3",
    "misc4",
    "misc5",
    "misc6",
    "left_stick",
    "right_stick",
    "LT",
    "RT",
];

use std::collections::{BTreeMap, HashSet};
/// The host has already combined pads. Merge virtual do_action sinks with
/// that physical backend, recomputing routes when a declaration changes.
#[derive(Default)]
pub struct InputSystem(BTreeMap<String, State>);
impl InputSystem {
    pub(crate) fn clear_events(&mut self) {
        self.0
            .retain(|_, s| !matches!(s.kind, PixelDelta | Pulse | Repeat));
    }
    pub fn set(&mut self, input: Input) {
        if input.state.kind == Disconnected {
            self.0.remove(&input.action);
        } else {
            self.0.insert(input.action, input.state);
        }
    }
    pub fn states(&self, route: impl Fn(&str) -> Option<String>) -> BTreeMap<String, State> {
        let mut result = BTreeMap::new();
        for (name, &s) in &self.0 {
            let mut seen = HashSet::new();
            let mut current = name.clone();
            while seen.insert(current.clone()) {
                result
                    .entry(current.clone())
                    .and_modify(|v: &mut State| *v = v.combine(s))
                    .or_insert(s);
                let Some(next) = route(&current) else { break };
                current = next;
            }
        }
        result
    }
}
