//! Controller shortcuts on the Linux client (`streaming.pad_leave`, `streaming.pad_stats`).
//! By default Start+Select+LB+RB leaves the stream and Select+LB+RB+X toggles the stats; each
//! is one chord of the registry's list, or off. Each pad is watched on its own, so two pads
//! cannot share a chord; a chord fires once when its last button goes down. The buttons
//! still reach the game, as every other press does.
use anyhow::{Context, Result};
use myinput::InputState;

/// Canonical bits (`pads::to_state`): X is West, Y is North, Select is Back.
const X: u32 = 1 << 2;
const Y: u32 = 1 << 3;
const LB: u32 = 1 << 4;
const RB: u32 = 1 << 5;
const SELECT: u32 = 1 << 6;
const START: u32 = 1 << 7;
const L3: u32 = 1 << 9;
const R3: u32 = 1 << 10;
const LEAVE: u32 = START | SELECT | LB | RB;
const STATS: u32 = SELECT | LB | RB | X;

/// The buttons of a chord written as `start+select+lb+rb`; `off` is no chord (0).
pub fn chord(text: &str) -> Result<u32> {
    if text == "off" {
        return Ok(0);
    }
    text.split('+').try_fold(0, |mask, name| {
        let bit = match name {
            "x" => X,
            "y" => Y,
            "lb" => LB,
            "rb" => RB,
            "select" => SELECT,
            "start" => START,
            "l3" => L3,
            "r3" => R3,
            _ => None.with_context(|| format!("unknown controller button {name}"))?,
        };
        Ok(mask | bit)
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Combo {
    Leave,
    Stats,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Pad {
    /// `InputState::controller`, the `--input` evdev pad.
    Legacy,
    Typed(u8, u64),
    /// The raw-lane DualSense, whose buttons never reach `InputState`.
    Raw,
}
pub struct PadCombos {
    last: Vec<(Pad, u32)>,
    /// The chord of each shortcut; 0 is off.
    leave: u32,
    stats: u32,
}
impl Default for PadCombos {
    fn default() -> Self {
        Self::new(LEAVE, STATS)
    }
}
impl PadCombos {
    pub fn new(leave: u32, stats: u32) -> Self {
        Self {
            last: Vec::new(),
            leave,
            stats,
        }
    }
    /// The typed pads of one input tick.
    pub fn observe(&mut self, state: &InputState) -> Option<Combo> {
        let now: Vec<_> = std::iter::once((Pad::Legacy, state.controller.buttons))
            .chain(
                state
                    .controllers
                    .iter()
                    .map(|c| (Pad::Typed(c.slot, c.generation), c.state.buttons)),
            )
            .collect();
        let fired = now
            .iter()
            .find_map(|&(pad, buttons)| self.edge(pad, buttons));
        let raw = self.last.iter().copied().find(|(pad, _)| *pad == Pad::Raw);
        self.last = now.into_iter().chain(raw).collect();
        fired
    }
    /// A raw-lane DualSense input report 01 in USB layout (as `controllers_only` reads PS).
    pub fn observe_raw(&mut self, report: &[u8]) -> Option<Combo> {
        let (Some(&face), Some(&shoulders)) = (report.get(8), report.get(9)) else {
            return None;
        };
        let bit = |on: bool, bit: u32| if on { bit } else { 0 };
        let buttons = bit(face & 0x10 != 0, X)
            | bit(face & 0x80 != 0, Y)
            | bit(shoulders & 0x40 != 0, L3)
            | bit(shoulders & 0x80 != 0, R3)
            | bit(shoulders & 0x01 != 0, LB)
            | bit(shoulders & 0x02 != 0, RB)
            | bit(shoulders & 0x10 != 0, SELECT)
            | bit(shoulders & 0x20 != 0, START);
        let fired = self.edge(Pad::Raw, buttons);
        self.last.retain(|(pad, _)| *pad != Pad::Raw);
        self.last.push((Pad::Raw, buttons));
        fired
    }
    fn edge(&self, pad: Pad, buttons: u32) -> Option<Combo> {
        let before = self
            .last
            .iter()
            .find(|(p, _)| *p == pad)
            .map_or(0, |(_, b)| *b);
        [(Combo::Leave, self.leave), (Combo::Stats, self.stats)]
            .into_iter()
            .find(|(_, mask)| *mask != 0 && buttons & mask == *mask && before & mask != *mask)
            .map(|(combo, _)| combo)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use myinput::{ControllerSnapshot, ControllerState};
    fn pads(buttons: &[u32]) -> InputState {
        InputState {
            controllers: buttons
                .iter()
                .enumerate()
                .map(|(slot, &buttons)| ControllerSnapshot {
                    slot: slot as u8,
                    generation: 1,
                    state: ControllerState {
                        buttons,
                        ..Default::default()
                    },
                })
                .collect(),
            ..Default::default()
        }
    }
    #[test]
    fn a_chord_fires_once_on_its_last_button_and_again_after_release() {
        let mut combos = PadCombos::default();
        assert_eq!(combos.observe(&pads(&[SELECT | LB | RB])), None);
        assert_eq!(combos.observe(&pads(&[LEAVE])), Some(Combo::Leave));
        assert_eq!(combos.observe(&pads(&[LEAVE])), None, "held, not repeated");
        assert_eq!(combos.observe(&pads(&[LEAVE | X])), Some(Combo::Stats));
        assert_eq!(combos.observe(&pads(&[0])), None);
        assert_eq!(combos.observe(&pads(&[STATS])), Some(Combo::Stats));
        // Start alone, or any three of the four, is an ordinary press.
        let mut combos = PadCombos::default();
        for partial in [
            START,
            SELECT | LB | RB,
            START | LB | RB,
            START | SELECT | LB,
        ] {
            assert_eq!(combos.observe(&pads(&[partial])), None, "{partial:#x}");
        }
    }
    #[test]
    fn each_shortcut_takes_a_listed_chord_or_is_off() -> Result<()> {
        assert_eq!(chord("start+select+lb+rb")?, LEAVE);
        assert_eq!(chord("select+lb+rb+x")?, STATS);
        assert_eq!(chord("off")?, 0);
        assert!(chord("start+home").is_err());
        // Every chord the registry offers is one this client reads.
        for key in ["streaming.pad_leave", "streaming.pad_stats"] {
            let def = mygs_library::settings_registry::find(key).unwrap();
            for choice in &def.values {
                chord(choice.value.as_str().unwrap())?;
            }
        }
        // Leave on the other chord, stats off: the default chords are ordinary presses.
        let mut combos = PadCombos::new(chord("start+select+l3+r3")?, chord("off")?);
        assert_eq!(combos.observe(&pads(&[LEAVE | X])), None);
        assert_eq!(
            combos.observe(&pads(&[START | SELECT | L3 | R3])),
            Some(Combo::Leave)
        );
        // The raw DualSense reads Triangle, L3 and R3 too.
        let mut combos = PadCombos::new(chord("start+select+l3+r3")?, chord("select+lb+rb+y")?);
        let mut report = [0u8; 64];
        report[0] = 0x01;
        report[9] = 0x10 | 0x20 | 0x40 | 0x80;
        assert_eq!(combos.observe_raw(&report), Some(Combo::Leave));
        report[9] = 0x01 | 0x02 | 0x10;
        report[8] = 0x80;
        assert_eq!(combos.observe_raw(&report), Some(Combo::Stats));
        Ok(())
    }
    #[test]
    fn two_pads_cannot_complete_one_chord() {
        let mut combos = PadCombos::default();
        assert_eq!(combos.observe(&pads(&[START | SELECT, LB | RB])), None);
        // The legacy evdev pad is a pad of its own.
        let legacy = InputState {
            controller: ControllerState {
                buttons: LEAVE,
                ..Default::default()
            },
            ..Default::default()
        };
        assert_eq!(combos.observe(&legacy), Some(Combo::Leave));
    }
    #[test]
    fn raw_dualsense_reports_are_read_from_the_usb_layout() {
        let mut report = [0u8; 64];
        report[0] = 0x01;
        let mut combos = PadCombos::default();
        assert_eq!(combos.observe_raw(&report), None);
        report[9] = 0x01 | 0x02 | 0x10 | 0x20;
        assert_eq!(combos.observe_raw(&report), Some(Combo::Leave));
        // A typed tick between raw ones keeps the raw pad's held state.
        assert_eq!(combos.observe(&pads(&[])), None);
        assert_eq!(combos.observe_raw(&report), None);
        report[9] = 0x01 | 0x02 | 0x10;
        report[8] = 0x10;
        assert_eq!(combos.observe_raw(&report), Some(Combo::Stats));
        assert_eq!(combos.observe_raw(&[0x01]), None, "short report ignored");
    }
}
