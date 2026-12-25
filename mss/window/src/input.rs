use crate::keys::scancode_to_evdev;
use std::collections::{BTreeMap, BTreeSet};
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snapshot {
    pub keyboard_keys: Vec<u16>,
    pub mouse_delta: [i32; 2],
    pub mouse_scroll: [i32; 2],
    /// The same scroll in 1/120 notch units, without the notch rounding.
    pub scroll_hi_res: [i32; 2],
    pub mouse_buttons: u8,
    pub touches: Vec<Touch>,
    /// Absolute mode: the pointer over the picture, normalized 0..1.
    pub pointer: Option<[f32; 2]>,
}
#[derive(Clone, Debug, PartialEq)]
pub struct Touch {
    pub id: u8,
    pub x: f32,
    pub y: f32,
    pub pressure: f32,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shortcut {
    pub scancode: u32,
    pub control: bool,
    pub alt: bool,
    pub shift: bool,
}
impl Shortcut {
    /// Ctrl+Alt+Shift and one key: the in-stream chords.
    const fn chord(scancode: u32) -> Self {
        Self {
            scancode,
            control: true,
            alt: true,
            shift: true,
        }
    }
    /// A chord written as `ctrl+alt+shift+q`: any of the three modifiers, then one key
    /// (a letter, a digit, `f1`..`f12`, `escape` or `end`), in any letter case.
    pub fn parse(text: &str) -> Option<Self> {
        let lower = text.to_ascii_lowercase();
        let mut parts: Vec<&str> = lower.split('+').map(str::trim).collect();
        let key = parts.pop()?;
        let mut shortcut = Self::chord(key_scancode(key)?);
        (shortcut.control, shortcut.alt, shortcut.shift) = (false, false, false);
        for part in parts {
            let flag = match part {
                "ctrl" | "control" => &mut shortcut.control,
                "alt" => &mut shortcut.alt,
                "shift" => &mut shortcut.shift,
                _ => return None,
            };
            if std::mem::replace(flag, true) {
                return None;
            }
        }
        Some(shortcut)
    }
}
/// USB HID usage ids, which SDL scancodes follow.
fn key_scancode(key: &str) -> Option<u32> {
    let bytes = key.as_bytes();
    match key {
        "escape" | "esc" => Some(41),
        "end" => Some(77),
        _ if bytes.len() == 1 && bytes[0].is_ascii_lowercase() => {
            Some(4 + (bytes[0] - b'a') as u32)
        }
        _ if bytes.len() == 1 && bytes[0].is_ascii_digit() => Some(if bytes[0] == b'0' {
            39
        } else {
            30 + (bytes[0] - b'1') as u32
        }),
        _ => match key.strip_prefix('f')?.parse::<u32>().ok()? {
            n @ 1..=12 => Some(57 + n),
            _ => None,
        },
    }
}
#[derive(Clone, Copy, Debug)]
pub struct InputConfig {
    pub quit: Shortcut,
    pub release_capture: Shortcut,
    pub fullscreen: Shortcut,
    pub minimize: Shortcut,
    /// Locked: the pointer is hidden and held in the window. Unlocked: the local cursor
    /// shows and moves freely while motion still reaches the game.
    pub pointer_lock: Shortcut,
}
impl Default for InputConfig {
    fn default() -> Self {
        Self {
            quit: Shortcut::chord(20),
            release_capture: Shortcut::chord(29),
            fullscreen: Shortcut::chord(9),
            minimize: Shortcut::chord(16),
            pointer_lock: Shortcut::chord(6),
        }
    }
}
#[derive(Clone, Debug, PartialEq)]
pub enum WindowEvent {
    Snapshot(Snapshot),
    FocusLost,
    Quit,
    ToggleStats,
    /// Ctrl+Alt+Shift+V: type the local clipboard text into the game.
    Paste,
    ToggleFullscreen,
    Minimize,
    /// The pointer-lock preference changed; it applies while input is captured.
    PointerLock(bool),
    Resize {
        width: u32,
        height: u32,
        pixel_width: u32,
        pixel_height: u32,
    },
    CaptureChanged(bool),
    /// Absolute mouse mode on or off; the window shows the system pointer while it is on.
    AbsoluteChanged(bool),
}
#[derive(Clone, Debug)]
pub enum LocalInput {
    Focus(bool),
    Capture(bool),
    Key {
        scancode: u32,
        down: bool,
        repeat: bool,
    },
    Motion {
        dx: i32,
        dy: i32,
    },
    Button {
        button: u8,
        down: bool,
    },
    /// Whole notches and the same scroll in 1/120 notch units.
    Scroll {
        x: i32,
        y: i32,
        fine: [i32; 2],
    },
    /// Absolute mode: the pointer over the picture, normalized 0..1.
    Pointer {
        x: f32,
        y: f32,
    },
    Finger {
        device: u64,
        id: u64,
        x: f32,
        y: f32,
        pressure: f32,
        begin: bool,
        up: bool,
    },
}
pub struct InputState {
    focused: bool,
    captured: bool,
    capture_on_focus: bool,
    config: InputConfig,
    raw_keys: BTreeSet<u32>,
    pointer_locked: bool,
    /// Chord keys kept from the game until they are released.
    swallowed: BTreeSet<u32>,
    event_modifiers: Option<[bool; 3]>,
    keys: BTreeSet<u16>,
    snapshot: Snapshot,
    fingers: BTreeMap<(u64, u64), Touch>,
    /// Pressed since the last snapshot. A press and release that land in the
    /// same poll batch (e.g. while presentation waited for vsync) are still
    /// reported as one pressed snapshot followed by a released one.
    latched_buttons: u8,
    latched_keys: BTreeSet<u16>,
    /// The latched presses of the previous snapshot, repeated once so a tap shorter than one
    /// snapshot survives the loss of one datagram.
    carried_buttons: u8,
    carried_keys: BTreeSet<u16>,
    /// The host takes an absolute pointer (it lists `input-v2`).
    absolute_allowed: bool,
    absolute: bool,
}
/// Toggles absolute mouse mode: Ctrl+Alt+Shift+A (M minimizes).
const ABSOLUTE: Shortcut = Shortcut {
    scancode: 4,
    control: true,
    alt: true,
    shift: true,
};
impl InputState {
    pub fn new(config: InputConfig, capture_on_focus: bool) -> Self {
        Self {
            focused: false,
            captured: false,
            capture_on_focus,
            config,
            raw_keys: BTreeSet::new(),
            pointer_locked: true,
            swallowed: BTreeSet::new(),
            event_modifiers: None,
            keys: BTreeSet::new(),
            snapshot: Snapshot::default(),
            fingers: BTreeMap::new(),
            latched_buttons: 0,
            latched_keys: BTreeSet::new(),
            carried_buttons: 0,
            carried_keys: BTreeSet::new(),
            absolute_allowed: false,
            absolute: false,
        }
    }
    pub fn set_absolute_allowed(&mut self, allowed: bool) {
        self.absolute_allowed = allowed;
        self.absolute &= allowed;
    }
    pub fn is_absolute(&self) -> bool {
        self.absolute
    }
    pub fn is_focused(&self) -> bool {
        self.focused
    }
    pub fn is_captured(&self) -> bool {
        self.captured
    }
    pub fn is_pointer_locked(&self) -> bool {
        self.pointer_locked
    }
    fn clear(&mut self) {
        self.raw_keys.clear();
        self.swallowed.clear();
        self.event_modifiers = None;
        self.keys.clear();
        self.snapshot = Snapshot::default();
        self.fingers.clear();
        self.latched_buttons = 0;
        self.latched_keys.clear();
        self.carried_buttons = 0;
        self.carried_keys.clear();
    }
    pub fn sync_local_modifiers(&mut self, control: bool, alt: bool, shift: bool) {
        self.event_modifiers = Some([control, alt, shift]);
    }
    fn chord(&self, chord: Shortcut, key: u32) -> bool {
        let modifiers = self.event_modifiers.unwrap_or([
            self.raw_keys.contains(&224) || self.raw_keys.contains(&228),
            self.raw_keys.contains(&226) || self.raw_keys.contains(&230),
            self.raw_keys.contains(&225) || self.raw_keys.contains(&229),
        ]);
        chord.scancode == key && modifiers == [chord.control, chord.alt, chord.shift]
    }
    pub fn feed(&mut self, input: LocalInput) -> Vec<WindowEvent> {
        let mut events = vec![];
        match input {
            LocalInput::Focus(focused) => {
                let gained_focus = focused && !self.focused;
                self.focused = focused;
                if !focused {
                    let was = self.captured;
                    self.captured = false;
                    self.clear();
                    events.push(WindowEvent::Snapshot(Snapshot::default()));
                    events.push(WindowEvent::FocusLost);
                    if was {
                        events.push(WindowEvent::CaptureChanged(false));
                    }
                } else if gained_focus && self.capture_on_focus {
                    events.extend(self.feed(LocalInput::Capture(true)));
                }
            }
            LocalInput::Capture(captured) => {
                let captured = captured && self.focused;
                if captured != self.captured {
                    self.clear();
                    self.captured = captured;
                    events.push(WindowEvent::Snapshot(Snapshot::default()));
                    events.push(WindowEvent::CaptureChanged(captured));
                }
            }
            LocalInput::Key {
                scancode,
                down,
                repeat,
            } => {
                if !self.focused {
                    return events;
                }
                if down {
                    if (224..=231).contains(&scancode) {
                        self.raw_keys.insert(scancode);
                    }
                } else {
                    self.raw_keys.remove(&scancode);
                }
                if self.swallowed.contains(&scancode) {
                    if !down {
                        self.swallowed.remove(&scancode);
                    }
                    return events;
                }
                const STATS: Shortcut = Shortcut::chord(22);
                const PASTE: Shortcut = Shortcut::chord(25);
                let config = self.config;
                let local = [
                    (STATS, WindowEvent::ToggleStats),
                    (PASTE, WindowEvent::Paste),
                    (config.fullscreen, WindowEvent::ToggleFullscreen),
                    (config.minimize, WindowEvent::Minimize),
                    (
                        config.pointer_lock,
                        WindowEvent::PointerLock(!self.pointer_locked),
                    ),
                ];
                if down
                    && !repeat
                    && let Some((_, event)) = local
                        .into_iter()
                        .find(|(chord, _)| self.chord(*chord, scancode))
                {
                    if let WindowEvent::PointerLock(locked) = event {
                        self.pointer_locked = locked;
                    }
                    self.swallowed.insert(scancode);
                    events.push(event);
                    return events;
                }
                if scancode == ABSOLUTE.scancode
                    && down
                    && !repeat
                    && self.captured
                    && self.absolute_allowed
                    && self.chord(ABSOLUTE, scancode)
                {
                    self.absolute = !self.absolute;
                    self.snapshot.pointer = None;
                    events.push(WindowEvent::AbsoluteChanged(self.absolute));
                    return events;
                }
                if down
                    && !repeat
                    && (self.chord(self.config.quit, scancode)
                        || self.chord(self.config.release_capture, scancode))
                {
                    let quit = self.chord(self.config.quit, scancode);
                    let was = self.captured;
                    self.captured = false;
                    self.clear();
                    events.push(WindowEvent::Snapshot(Snapshot::default()));
                    if was {
                        events.push(WindowEvent::CaptureChanged(false));
                    }
                    if quit {
                        events.push(WindowEvent::Quit);
                    }
                    return events;
                }
                if self.captured
                    && let Some(key) = scancode_to_evdev(scancode)
                {
                    if down && !repeat {
                        if self.keys.len() < 128 {
                            self.keys.insert(key);
                            self.latched_keys.insert(key);
                        }
                    } else if !down {
                        self.keys.remove(&key);
                    }
                }
            }
            LocalInput::Button {
                button: 0,
                down: true,
            } if self.focused && !self.captured => return self.feed(LocalInput::Capture(true)),
            LocalInput::Button { button, down } if self.focused && self.captured && button < 5 => {
                if down {
                    self.snapshot.mouse_buttons |= 1 << button;
                    self.latched_buttons |= 1 << button;
                } else {
                    self.snapshot.mouse_buttons &= !(1 << button);
                }
            }
            LocalInput::Motion { dx, dy } if self.focused && self.captured => {
                for (index, value) in [dx, dy].into_iter().enumerate() {
                    self.snapshot.mouse_delta[index] = self.snapshot.mouse_delta[index]
                        .saturating_add(value)
                        .clamp(-32767, 32767);
                }
            }
            LocalInput::Scroll { x, y, fine } if self.focused && self.captured => {
                for (index, value) in [x, y].into_iter().enumerate() {
                    self.snapshot.mouse_scroll[index] = self.snapshot.mouse_scroll[index]
                        .saturating_add(value)
                        .clamp(-32767, 32767);
                    self.snapshot.scroll_hi_res[index] = self.snapshot.scroll_hi_res[index]
                        .saturating_add(fine[index])
                        .clamp(-32767 * 120, 32767 * 120);
                }
            }
            LocalInput::Pointer { x, y }
                if self.focused
                    && self.captured
                    && self.absolute
                    && x.is_finite()
                    && y.is_finite() =>
            {
                self.snapshot.pointer = Some([x.clamp(0., 1.), y.clamp(0., 1.)]);
            }
            LocalInput::Finger {
                begin: true,
                up: false,
                ..
            } if self.focused && !self.captured => {
                return self.feed(LocalInput::Capture(true));
            }
            LocalInput::Finger {
                device,
                id,
                x,
                y,
                pressure,
                begin,
                up,
            } if self.focused && self.captured => {
                if up {
                    self.fingers.remove(&(device, id));
                } else if x.is_finite() && y.is_finite() && pressure.is_finite() {
                    if let Some(touch) = self.fingers.get_mut(&(device, id)) {
                        touch.x = x.clamp(0., 1.);
                        touch.y = y.clamp(0., 1.);
                        touch.pressure = pressure.clamp(0., 1.);
                    } else if begin && self.fingers.len() < 10 {
                        let slot = (0..10)
                            .find(|slot| self.fingers.values().all(|touch| touch.id != *slot))
                            .unwrap();
                        self.fingers.insert(
                            (device, id),
                            Touch {
                                id: slot,
                                x: x.clamp(0., 1.),
                                y: y.clamp(0., 1.),
                                pressure: pressure.clamp(0., 1.),
                            },
                        );
                    }
                }
            }
            _ => {}
        }
        events
    }
    pub fn take_snapshot(&mut self) -> Snapshot {
        if !self.focused || !self.captured {
            return Snapshot::default();
        }
        let mut snapshot = self.snapshot.clone();
        let latched = std::mem::take(&mut self.latched_buttons);
        snapshot.mouse_buttons |= latched | std::mem::replace(&mut self.carried_buttons, latched);
        let mut keys = self.keys.clone();
        let latched_keys = std::mem::take(&mut self.latched_keys);
        keys.extend(self.carried_keys.iter().copied());
        keys.extend(latched_keys.iter().copied());
        self.carried_keys = latched_keys;
        snapshot.keyboard_keys = keys.into_iter().take(128).collect();
        snapshot.touches = self.fingers.values().cloned().collect();
        self.snapshot.mouse_delta = [0, 0];
        self.snapshot.mouse_scroll = [0, 0];
        self.snapshot.scroll_hi_res = [0, 0];
        snapshot
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn click_inside_one_poll_batch_is_reported_then_released() {
        let mut state = InputState::new(Default::default(), true);
        state.feed(LocalInput::Focus(true));
        state.feed(LocalInput::Button {
            button: 0,
            down: true,
        });
        state.feed(LocalInput::Button {
            button: 0,
            down: false,
        });
        state.feed(LocalInput::Key {
            scancode: 4,
            down: true,
            repeat: false,
        });
        state.feed(LocalInput::Key {
            scancode: 4,
            down: false,
            repeat: false,
        });
        let first = state.take_snapshot();
        assert_eq!((first.mouse_buttons, first.keyboard_keys), (1, vec![30]));
        // A released tap stays in a second snapshot, then is gone.
        let second = state.take_snapshot();
        assert_eq!((second.mouse_buttons, second.keyboard_keys), (1, vec![30]));
        let third = state.take_snapshot();
        assert_eq!((third.mouse_buttons, third.keyboard_keys), (0, vec![]));
    }
    #[test]
    fn focus_loss_neutralizes_and_blocks_all_desktop_input() {
        let mut state = InputState::new(Default::default(), false);
        state.feed(LocalInput::Focus(true));
        state.feed(LocalInput::Capture(true));
        state.feed(LocalInput::Key {
            scancode: 4,
            down: true,
            repeat: false,
        });
        state.feed(LocalInput::Button {
            button: 0,
            down: true,
        });
        assert_eq!(state.take_snapshot().keyboard_keys, vec![30]);
        let events = state.feed(LocalInput::Focus(false));
        assert!(events.contains(&WindowEvent::FocusLost));
        state.feed(LocalInput::Key {
            scancode: 5,
            down: true,
            repeat: false,
        });
        state.feed(LocalInput::Motion { dx: 10, dy: 10 });
        assert_eq!(state.take_snapshot(), Snapshot::default());
    }
    #[test]
    fn activating_click_and_release_chord_never_activate_the_remote_game() {
        let mut state = InputState::new(Default::default(), false);
        state.feed(LocalInput::Focus(true));
        state.feed(LocalInput::Button {
            button: 0,
            down: true,
        });
        assert!(state.is_captured());
        assert_eq!(state.take_snapshot().mouse_buttons, 0);
        for scan in [224, 225, 226, 29] {
            state.feed(LocalInput::Key {
                scancode: scan,
                down: true,
                repeat: false,
            });
        }
        assert!(!state.is_captured());
        assert_eq!(state.take_snapshot(), Snapshot::default());
    }
    #[test]
    fn activation_touch_and_inherited_contact_motion_are_suppressed_until_fresh_down() {
        let mut state = InputState::new(Default::default(), false);
        state.feed(LocalInput::Focus(true));
        let contact = |begin, up| LocalInput::Finger {
            device: 1,
            id: 1,
            x: 0.5,
            y: 0.5,
            pressure: 1.,
            begin,
            up,
        };
        state.feed(contact(true, false));
        assert!(state.is_captured());
        state.feed(contact(false, false));
        assert!(state.take_snapshot().touches.is_empty());
        state.feed(contact(false, true));
        state.feed(contact(true, false));
        assert_eq!(state.take_snapshot().touches.len(), 1);
        state.feed(LocalInput::Focus(false));
        state.feed(LocalInput::Focus(true));
        state.feed(LocalInput::Capture(true));
        state.feed(contact(false, false));
        assert!(state.take_snapshot().touches.is_empty());
    }
    #[test]
    fn relative_motion_is_one_shot_and_touch_is_bounded() {
        let mut state = InputState::new(Default::default(), false);
        state.feed(LocalInput::Focus(true));
        state.feed(LocalInput::Capture(true));
        state.feed(LocalInput::Motion { dx: 10, dy: -5 });
        assert_eq!(state.take_snapshot().mouse_delta, [10, -5]);
        assert_eq!(state.take_snapshot().mouse_delta, [0, 0]);
        for id in 0..100 {
            state.feed(LocalInput::Finger {
                device: 1,
                id,
                x: 0.5,
                y: 0.5,
                pressure: 1.,
                begin: true,
                up: false,
            });
        }
        assert_eq!(state.take_snapshot().touches.len(), 10);
    }
    #[test]
    fn fine_scroll_rides_beside_notches_and_is_one_shot() {
        let mut state = InputState::new(Default::default(), false);
        state.feed(LocalInput::Focus(true));
        state.feed(LocalInput::Capture(true));
        state.feed(LocalInput::Scroll {
            x: 0,
            y: 0,
            fine: [0, 30],
        });
        state.feed(LocalInput::Scroll {
            x: -1,
            y: 0,
            fine: [-120, 45],
        });
        let snapshot = state.take_snapshot();
        assert_eq!(snapshot.mouse_scroll, [-1, 0]);
        assert_eq!(snapshot.scroll_hi_res, [-120, 75]);
        assert_eq!(state.take_snapshot().scroll_hi_res, [0, 0]);
    }
    #[test]
    fn absolute_chord_toggles_only_when_the_host_takes_it() {
        let chord = |state: &mut InputState| {
            state.sync_local_modifiers(true, true, true);
            state.feed(LocalInput::Key {
                scancode: 4,
                down: true,
                repeat: false,
            })
        };
        let mut state = InputState::new(Default::default(), false);
        state.feed(LocalInput::Focus(true));
        state.feed(LocalInput::Capture(true));
        // An older host: the chord is an ordinary key and no pointer goes out.
        assert!(chord(&mut state).is_empty());
        state.feed(LocalInput::Pointer { x: 0.5, y: 0.5 });
        assert_eq!(state.take_snapshot().pointer, None);
        state.feed(LocalInput::Key {
            scancode: 4,
            down: false,
            repeat: false,
        });
        state.set_absolute_allowed(true);
        assert_eq!(chord(&mut state), vec![WindowEvent::AbsoluteChanged(true)]);
        state.feed(LocalInput::Pointer { x: 0.25, y: 1.5 });
        assert_eq!(state.take_snapshot().pointer, Some([0.25, 1.]));
        // The position stays until the pointer moves again.
        assert_eq!(state.take_snapshot().pointer, Some([0.25, 1.]));
        assert_eq!(chord(&mut state), vec![WindowEvent::AbsoluteChanged(false)]);
        assert_eq!(state.take_snapshot().pointer, None);
    }
}

#[cfg(test)]
mod shortcut_tests {
    use super::*;
    #[test]
    fn custom_quit_chord_is_consumed_and_repeat_cannot_inherit_a_desktop_key() {
        let config = InputConfig {
            quit: Shortcut {
                scancode: 69,
                control: false,
                alt: false,
                shift: false,
            },
            ..Default::default()
        };
        let mut state = InputState::new(config, false);
        state.feed(LocalInput::Focus(true));
        state.feed(LocalInput::Capture(true));
        state.feed(LocalInput::Key {
            scancode: 4,
            down: true,
            repeat: true,
        });
        assert!(state.take_snapshot().keyboard_keys.is_empty());
        let quit = state.feed(LocalInput::Key {
            scancode: 69,
            down: true,
            repeat: false,
        });
        assert!(quit.contains(&WindowEvent::Quit));
        assert_eq!(state.take_snapshot(), Snapshot::default());
    }
}

#[cfg(test)]
mod window_chord_tests {
    use super::*;
    fn press(state: &mut InputState, scancode: u32, down: bool, repeat: bool) -> Vec<WindowEvent> {
        state.feed(LocalInput::Key {
            scancode,
            down,
            repeat,
        })
    }
    fn captured(config: InputConfig) -> InputState {
        let mut state = InputState::new(config, true);
        state.feed(LocalInput::Focus(true));
        state
    }
    #[test]
    fn window_chords_make_one_event_keep_capture_and_never_reach_the_game() {
        for (scancode, event) in [
            (25, WindowEvent::Paste),
            (9, WindowEvent::ToggleFullscreen),
            (16, WindowEvent::Minimize),
            (6, WindowEvent::PointerLock(false)),
        ] {
            let mut state = captured(InputConfig::default());
            state.sync_local_modifiers(true, true, true);
            assert_eq!(press(&mut state, scancode, true, false), [event]);
            assert!(press(&mut state, scancode, true, true).is_empty());
            state.sync_local_modifiers(false, false, false);
            assert!(press(&mut state, scancode, false, false).is_empty());
            assert!(state.is_captured());
            assert!(state.take_snapshot().keyboard_keys.is_empty());
        }
    }
    #[test]
    fn pointer_lock_chord_toggles_and_a_plain_key_still_reaches_the_game() {
        let mut state = captured(InputConfig::default());
        assert!(state.is_pointer_locked());
        for locked in [false, true] {
            state.sync_local_modifiers(true, true, true);
            assert_eq!(
                press(&mut state, 6, true, false),
                [WindowEvent::PointerLock(locked)]
            );
            press(&mut state, 6, false, false);
            assert_eq!(state.is_pointer_locked(), locked);
        }
        state.sync_local_modifiers(false, false, false);
        assert!(press(&mut state, 9, true, false).is_empty());
        assert_eq!(state.take_snapshot().keyboard_keys, vec![33]);
    }
    #[test]
    fn user_defined_chords_replace_the_defaults() {
        let config = InputConfig {
            fullscreen: Shortcut::parse("Alt+F11").unwrap(),
            minimize: Shortcut::parse("ctrl+shift+end").unwrap(),
            ..Default::default()
        };
        let mut state = captured(config);
        state.sync_local_modifiers(false, true, false);
        assert_eq!(
            press(&mut state, 68, true, false),
            [WindowEvent::ToggleFullscreen]
        );
        state.sync_local_modifiers(true, true, true);
        assert!(press(&mut state, 9, true, false).is_empty());
        state.sync_local_modifiers(true, false, true);
        assert_eq!(press(&mut state, 77, true, false), [WindowEvent::Minimize]);
    }
    #[test]
    fn chords_parse_in_any_case_and_refuse_the_unknown() {
        assert_eq!(
            Shortcut::parse("ctrl+alt+shift+q"),
            Some(InputConfig::default().quit)
        );
        assert_eq!(
            Shortcut::parse("Ctrl+Alt+Shift+Z"),
            Some(InputConfig::default().release_capture)
        );
        assert_eq!(
            Shortcut::parse("f12"),
            Some(Shortcut {
                scancode: 69,
                control: false,
                alt: false,
                shift: false
            })
        );
        assert_eq!(Shortcut::parse("alt+0").map(|s| s.scancode), Some(39));
        assert_eq!(
            Shortcut::parse("shift+escape").map(|s| s.scancode),
            Some(41)
        );
        for bad in [
            "",
            "ctrl+",
            "ctrl+ctrl+q",
            "super+q",
            "ctrl+qq",
            "f13",
            "ctrl+alt",
        ] {
            assert_eq!(Shortcut::parse(bad), None, "{bad}");
        }
    }
}

#[cfg(test)]
#[test]
fn stats_shortcut_makes_one_local_event_and_never_forwards_s() {
    let mut state = InputState::new(InputConfig::default(), true);
    state.feed(LocalInput::Focus(true));
    state.sync_local_modifiers(true, true, true);
    let key = |down, repeat| LocalInput::Key {
        scancode: 22,
        down,
        repeat,
    };
    assert_eq!(state.feed(key(true, false)), [WindowEvent::ToggleStats]);
    assert!(state.feed(key(true, true)).is_empty());
    state.sync_local_modifiers(false, false, false);
    assert!(state.feed(key(false, false)).is_empty());
    assert!(!state.keys.contains(&31));
    assert!(!state.latched_keys.contains(&31));
}
