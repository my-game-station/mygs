//! Final privacy boundary between selected controller snapshots and owned-window desktop events.
use anyhow::Result;
use myinput::{ControllerSnapshot, InputState, TouchContact};

pub fn scoped_input(
    devices: &[(Option<u8>, InputState)],
    desktop: &mss_window::Snapshot,
    focused: bool,
    raw_input_proxy: bool,
) -> Result<InputState> {
    if !focused {
        return Ok(InputState::default());
    }
    let mut state = super::merge_inputs(devices)?;
    if !raw_input_proxy {
        state.keyboard_keys = desktop.keyboard_keys.clone();
        state.mouse_delta = desktop.mouse_delta;
        state.mouse_scroll = desktop.mouse_scroll;
        state.scroll_hi_res = Some(desktop.scroll_hi_res);
        state.pointer = desktop.pointer;
        state.mouse_buttons = desktop.mouse_buttons;
        state.touches = desktop
            .touches
            .iter()
            .map(|touch| TouchContact {
                id: touch.id,
                x: touch.x,
                y: touch.y,
                pressure: touch.pressure,
            })
            .collect();
    }
    state.validate()?;
    Ok(state)
}
/// The mouse options applied where input is sampled: left and right swapped (bits 0 and 1),
/// the wheel sign flipped.
pub fn mouse_options(state: &mut InputState, swap_buttons: bool, reverse_scroll: bool) {
    if swap_buttons {
        let b = state.mouse_buttons;
        state.mouse_buttons = (b & !3) | (b & 1) << 1 | (b >> 1) & 1;
    }
    if reverse_scroll {
        state.mouse_scroll = state.mouse_scroll.map(|v| v.saturating_neg());
        state.scroll_hi_res = state.scroll_hi_res.map(|v| v.map(i32::saturating_neg));
    }
}
/// While the window is not focused (controllers always play in the background): the controllers only, never
/// a keyboard, mouse or touch, and nothing from the desktop. SDL pads are added by the caller.
pub fn background_input(devices: &[(Option<u8>, InputState)]) -> Result<InputState> {
    Ok(InputState {
        controllers: super::merge_inputs(devices)?.controllers,
        ..Default::default()
    })
}
/// Adds this step's scroll in 1/120 notches (whole notches when the source has no finer
/// scroll) to the running `total` and sends it, for a host listing `input-v2`.
pub fn add_scroll_total(state: &mut InputState, total: &mut [i64; 2]) {
    let step = state
        .scroll_hi_res
        .unwrap_or(state.mouse_scroll.map(|n| n * 120));
    for (total, step) in total.iter_mut().zip(step) {
        *total = total.wrapping_add(i64::from(step));
    }
    state.scroll_total = Some(*total);
}
/// For a host without `input-v2`: drops the fields it would refuse the packet over.
pub fn strip_input_v2(state: &mut InputState) {
    state.pointer = None;
    state.controller.battery = None;
    for c in &mut state.controllers {
        c.state.battery = None;
    }
}
/// Focus loss: everything released, but the slots `last` sent stay listed, neutral at the
/// same generations. A packet that omits a slot ends it on the host, which then refuses
/// every later packet naming it at that generation.
pub fn released(last: Option<&InputState>) -> InputState {
    let controllers = last.map_or(&[][..], |state| &state.controllers);
    InputState {
        controllers: controllers
            .iter()
            .map(|c| ControllerSnapshot {
                state: Default::default(),
                ..c.clone()
            })
            .collect(),
        ..Default::default()
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mouse_options_swap_left_right_and_flip_the_wheel() {
        let mut state = InputState {
            mouse_buttons: 0b10101,
            mouse_scroll: [3, -2],
            ..Default::default()
        };
        mouse_options(&mut state, false, false);
        assert_eq!(
            (state.mouse_buttons, state.mouse_scroll),
            (0b10101, [3, -2])
        );
        mouse_options(&mut state, true, true);
        assert_eq!(
            (state.mouse_buttons, state.mouse_scroll),
            (0b10110, [-3, 2])
        );
        // An input-v2 host scrolls by scroll_total, built from scroll_hi_res.
        let mut state = InputState {
            mouse_scroll: [0, 1],
            scroll_hi_res: Some([0, 45]),
            ..Default::default()
        };
        mouse_options(&mut state, false, true);
        let mut total = [0; 2];
        add_scroll_total(&mut state, &mut total);
        assert_eq!(state.scroll_total, Some([0, -45]));
    }
    #[test]
    fn focus_loss_keeps_the_seated_slots_so_the_host_accepts_what_follows() {
        let pads = |buttons| InputState {
            controllers: [(0, 1), (1, 3)]
                .map(|(slot, generation)| myinput::ControllerSnapshot {
                    slot,
                    generation,
                    state: myinput::ControllerState {
                        buttons,
                        ..Default::default()
                    },
                })
                .to_vec(),
            ..Default::default()
        };
        let mut host = myinput::InputTracker::new("s".into());
        let now = std::time::Instant::now();
        let mut sequence = 0;
        let mut send = |state: InputState| {
            sequence += 1;
            let packet = myinput::InputEnvelope {
                session_id: "s".into(),
                sequence,
                state,
            };
            host.accept(packet, now).map(|_| ())
        };
        let playing = pads(1);
        send(playing.clone()).unwrap();
        let focus_lost = released(Some(&playing));
        assert!(
            focus_lost
                .controllers
                .iter()
                .all(|c| c.state == Default::default())
        );
        send(focus_lost).unwrap();
        send(pads(0)).expect("the slots still play after focus loss");
        // A client without controllers[] sends the bare released state, as before.
        assert_eq!(released(None), InputState::default());
        assert_eq!(
            released(Some(&InputState::default())),
            InputState::default()
        );
    }
    #[test]
    fn background_pads_keep_controllers_and_drop_keyboard_and_mouse() {
        let selected = InputState {
            keyboard_keys: vec![30],
            mouse_buttons: 1,
            mouse_delta: [4, 5],
            mouse_scroll: [1, 0],
            controller: myinput::ControllerState {
                buttons: 1,
                ..Default::default()
            },
            ..Default::default()
        };
        let devices = vec![(Some(0), selected)];
        let state = background_input(&devices).unwrap();
        assert_eq!(state.controllers[0].state.buttons, 1);
        assert_eq!(
            state,
            InputState {
                controllers: state.controllers.clone(),
                ..Default::default()
            }
        );
    }
    #[test]
    fn an_older_host_gets_no_pointer_or_battery() {
        let battery = Some(myinput::ControllerBattery {
            percent: 50,
            charging: false,
        });
        let mut state = InputState {
            pointer: Some([0.5, 0.5]),
            controllers: vec![ControllerSnapshot {
                slot: 0,
                generation: 1,
                state: myinput::ControllerState {
                    battery,
                    ..Default::default()
                },
            }],
            ..Default::default()
        };
        let sent = state.clone();
        assert_eq!(sent.controllers[0].state.battery, battery);
        strip_input_v2(&mut state);
        assert_eq!(state.pointer, None);
        assert_eq!(state.controllers[0].state.battery, None);
        assert!(!serde_json::to_string(&state).unwrap().contains("battery"));
    }
    #[test]
    fn scroll_totals_carry_fine_window_scroll_and_whole_notches_of_plain_devices() {
        let desktop = mss_window::Snapshot {
            mouse_scroll: [0, 0],
            scroll_hi_res: [0, 45],
            pointer: Some([0.5, 0.25]),
            ..Default::default()
        };
        let mut total = [0; 2];
        let mut state = scoped_input(&[], &desktop, true, false).unwrap();
        add_scroll_total(&mut state, &mut total);
        assert_eq!(state.scroll_total, Some([0, 45]));
        assert_eq!(state.pointer, Some([0.5, 0.25]));
        // A raw device that only reports notches: each counts 120.
        let wheel = InputState {
            mouse_scroll: [1, -1],
            ..Default::default()
        };
        let mut state = scoped_input(&[(None, wheel)], &desktop, true, true).unwrap();
        assert_eq!(state.scroll_hi_res, None);
        add_scroll_total(&mut state, &mut total);
        assert_eq!(state.scroll_total, Some([120, -75]));
        // Merged with a hi-res device, the plain device's notches still count.
        let fine = InputState {
            scroll_hi_res: Some([0, 30]),
            ..Default::default()
        };
        let wheel = InputState {
            mouse_scroll: [0, 1],
            ..Default::default()
        };
        let merged = super::super::merge_inputs(&[(None, wheel), (None, fine)]).unwrap();
        assert_eq!(merged.scroll_hi_res, Some([0, 150]));
    }
    #[test]
    fn raw_desktop_cannot_escape_normal_window_and_focus_loss_releases_every_source() {
        let selected = InputState {
            keyboard_keys: vec![30],
            mouse_buttons: 1,
            mouse_delta: [4, 5],
            controller: myinput::ControllerState {
                buttons: 1,
                ..Default::default()
            },
            ..Default::default()
        };
        let devices = vec![(Some(0), selected)];
        let state = scoped_input(&devices, &Default::default(), true, false).unwrap();
        assert_eq!(state.controllers[0].state.buttons, 1);
        assert!(state.keyboard_keys.is_empty());
        assert_eq!(state.mouse_buttons, 0);
        assert_eq!(state.mouse_delta, [0, 0]);
        let desktop = mss_window::Snapshot {
            keyboard_keys: vec![31],
            ..Default::default()
        };
        assert_eq!(
            scoped_input(&devices, &desktop, false, true).unwrap(),
            InputState::default()
        );
        assert_eq!(
            scoped_input(&devices, &desktop, true, false)
                .unwrap()
                .keyboard_keys,
            vec![31]
        );
        assert_eq!(
            scoped_input(&devices, &desktop, true, false)
                .unwrap()
                .controller,
            Default::default()
        );
    }
}
