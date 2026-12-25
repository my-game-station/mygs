// Adapted from Xalia 499fcfc, MIT, see LICENSE-Xalia (mss/mynav).
// GameControllerInput.cs and InputState.cs. SDL sees the same evdev view as Wine,
// including MyInputV outputs after mapping. Never grab a device or send output.
use super::sdl::Pads;
use crate::controller_relay::pads::PadReading;
use serde_json::json;
use tokio::{io::AsyncWriteExt, sync::watch, time::Duration};

pub(super) const BUTTONS: [&str; 26] = [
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
];

#[derive(Default, Clone, Copy, PartialEq, Debug)]
pub(super) struct State {
    buttons: u32,
    sticks: [[i16; 2]; 2],
    triggers: [i16; 2],
}

fn axis(value: f32) -> i16 {
    (value * 32767.).round() as i16
}

impl State {
    pub(super) fn combine(&mut self, pad: PadReading) {
        self.buttons |= pad.buttons;
        for (target, pair) in self.sticks.iter_mut().zip(pad.sticks.as_chunks::<2>().0) {
            let stick = [axis(pair[0]), axis(pair[1])];
            let intensity = |[x, y]: [i16; 2]| x.saturating_abs().max(y.saturating_abs());
            if intensity(stick) >= intensity(*target) {
                *target = stick;
            }
        }
        for (target, value) in self.triggers.iter_mut().zip(pad.triggers) {
            *target = (*target).max(axis(value));
        }
    }
}

fn changes(old: Option<State>, new: Option<State>) -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut send = |action: &str, state: &str, x: Option<i16>, y: Option<i16>| {
        let state = if new.is_none() { "disconnected" } else { state };
        let mut line = json!({"version":2,"type":"input","action":action,"state":state});
        if new.is_some() {
            if let Some(x) = x {
                line["x"] = x.into();
            }
            if let Some(y) = y {
                line["y"] = y.into();
            }
        }
        bytes.extend(line.to_string().bytes());
        bytes.push(b'\n');
    };
    let all = old.is_some() != new.is_some();
    let (a, b) = (old.unwrap_or_default(), new.unwrap_or_default());
    for (i, name) in BUTTONS.iter().enumerate() {
        let mask = 1 << i;
        if all || (a.buttons ^ b.buttons) & mask != 0 {
            send(
                name,
                if b.buttons & mask != 0 {
                    "pressed"
                } else {
                    "released"
                },
                None,
                None,
            );
        }
    }
    for i in 0..2 {
        if all || a.sticks[i] != b.sticks[i] {
            let [x, y] = b.sticks[i];
            send(
                ["left_stick", "right_stick"][i],
                "analog_joystick",
                Some(x),
                Some(y),
            );
        }
        if all || a.triggers[i] != b.triggers[i] {
            send(["LT", "RT"][i], "analog_button", Some(b.triggers[i]), None);
        }
    }
    bytes
}

// One sampler for all attach attempts. A missing SDL leaves the observer
// running so it can still drain helper output and relay window changes.
pub(super) fn sampler() -> watch::Receiver<Option<State>> {
    let (tx, rx) = watch::channel(None);
    let _ = std::thread::Builder::new()
        .name("mynav-pads".into())
        .spawn(move || {
            let Ok(mut source) = Pads::open() else {
                return;
            };
            let mut scan = 0;
            while !tx.is_closed() {
                let next = source.sample(scan == 0);
                // Without a pad only a scan can find one: scan each time, twice in the 256 ms a
                // new pad may take, because SDL lists it one update after it appears.
                let idle = next.is_none();
                scan = if idle { 0 } else { (scan + 1) % 32 };
                tx.send_if_modified(|last| {
                    let changed = *last != next;
                    *last = next;
                    changed
                });
                std::thread::sleep(Duration::from_millis(if idle { 128 } else { 8 }));
            }
        });
    rx
}

pub(super) async fn feed(
    mut output: tokio::process::ChildStdin,
    mut rx: watch::Receiver<Option<State>>,
) -> anyhow::Result<()> {
    rx.mark_changed();
    write_latest(&mut output, rx).await?;
    // Keep stdin open for the observer even if SDL was unavailable.
    super::report(super::Cause::Pads, 0);
    std::future::pending().await
}

// Keep one pending snapshot. Diff against the last completed write so a
// dropped snapshot cannot leave a button stuck down.
async fn write_latest(
    mut output: impl tokio::io::AsyncWrite + Unpin,
    mut rx: watch::Receiver<Option<State>>,
) -> anyhow::Result<()> {
    let mut sent = None;
    loop {
        // Losing the sampling thread is a disconnect, even if its final
        // published snapshot was a held button. Never leave a key repeating.
        let closed = rx.changed().await.is_err();
        let next = if closed {
            None
        } else {
            *rx.borrow_and_update()
        };
        tokio::time::timeout(
            Duration::from_secs(2),
            output.write_all(&changes(sent, next)),
        )
        .await??;
        if closed {
            return Ok(());
        }
        sent = next;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;
    fn lines(a: Option<State>, b: Option<State>) -> Vec<Value> {
        String::from_utf8(changes(a, b))
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }
    #[test]
    fn every_sdl_button_and_axis_extreme_matches_game_controller_input() {
        use sdl3::sys::everything::*;
        // Xalia 499fcfc, Sdl/GameControllerInput.cs, button_names.
        let table = [
            (SDL_GAMEPAD_BUTTON_SOUTH, "A"),
            (SDL_GAMEPAD_BUTTON_EAST, "B"),
            (SDL_GAMEPAD_BUTTON_WEST, "X"),
            (SDL_GAMEPAD_BUTTON_NORTH, "Y"),
            (SDL_GAMEPAD_BUTTON_BACK, "back"),
            (SDL_GAMEPAD_BUTTON_GUIDE, "guide"),
            (SDL_GAMEPAD_BUTTON_START, "start"),
            (SDL_GAMEPAD_BUTTON_LEFT_STICK, "LS"),
            (SDL_GAMEPAD_BUTTON_RIGHT_STICK, "RS"),
            (SDL_GAMEPAD_BUTTON_LEFT_SHOULDER, "LB"),
            (SDL_GAMEPAD_BUTTON_RIGHT_SHOULDER, "RB"),
            (SDL_GAMEPAD_BUTTON_DPAD_UP, "dpad_up"),
            (SDL_GAMEPAD_BUTTON_DPAD_DOWN, "dpad_down"),
            (SDL_GAMEPAD_BUTTON_DPAD_LEFT, "dpad_left"),
            (SDL_GAMEPAD_BUTTON_DPAD_RIGHT, "dpad_right"),
            (SDL_GAMEPAD_BUTTON_MISC1, "misc1"),
            (SDL_GAMEPAD_BUTTON_RIGHT_PADDLE1, "right_paddle1"),
            (SDL_GAMEPAD_BUTTON_LEFT_PADDLE1, "left_paddle1"),
            (SDL_GAMEPAD_BUTTON_RIGHT_PADDLE2, "right_paddle2"),
            (SDL_GAMEPAD_BUTTON_LEFT_PADDLE2, "left_paddle2"),
            (SDL_GAMEPAD_BUTTON_TOUCHPAD, "touchpad"),
            (SDL_GAMEPAD_BUTTON_MISC2, "misc2"),
            (SDL_GAMEPAD_BUTTON_MISC3, "misc3"),
            (SDL_GAMEPAD_BUTTON_MISC4, "misc4"),
            (SDL_GAMEPAD_BUTTON_MISC5, "misc5"),
            (SDL_GAMEPAD_BUTTON_MISC6, "misc6"),
        ];
        assert_eq!(table.len(), SDL_GAMEPAD_BUTTON_COUNT.0 as usize);
        for (button, action) in table {
            let mut state = State::default();
            state.combine(PadReading {
                buttons: 1 << button.0,
                sticks: [-32768. / 32767., 1., 0., 0.],
                triggers: [1., 0.],
                ..Default::default()
            });
            let updates = lines(Some(State::default()), Some(state));
            assert_eq!(updates.len(), 3, "{action}");
            assert_eq!(
                updates[0],
                json!({"version":2,"type":"input","action":action,"state":"pressed"}),
                "{action}"
            );
            assert_eq!(
                updates[1],
                json!({"version":2,"type":"input","action":"left_stick","state":"analog_joystick","x":-32768,"y":32767})
            );
            assert_eq!(updates[2]["x"], 32767);
            assert!(changes(Some(state), Some(state)).is_empty());
            assert_eq!(
                lines(Some(state), Some(State::default()))[0]["state"],
                "released"
            );
            let cleared = lines(Some(state), None);
            assert_eq!(cleared.len(), 30);
            assert!(
                cleared
                    .iter()
                    .all(|v| v["state"] == "disconnected" && v.get("x").is_none())
            );
        }
    }
    #[test]
    fn every_host_change_decodes_in_the_windows_helper() {
        use mss_mynav::{input::ACTIONS, protocol::decode};
        assert!(
            BUTTONS
                .into_iter()
                .chain(["left_stick", "right_stick", "LT", "RT"])
                .eq(ACTIONS.iter().copied())
        );
        let on = Some(State {
            buttons: u32::MAX,
            sticks: [[i16::MIN, i16::MAX]; 2],
            triggers: [i16::MAX; 2],
        });
        let off = Some(State::default());
        for (before, after) in [(None, on), (on, off), (off, None)] {
            let mut actions = String::from_utf8(changes(before, after))
                .unwrap()
                .lines()
                .map(|line| decode(line).expect("helper rejected host input").action)
                .collect::<Vec<_>>();
            actions.sort();
            let mut expected = ACTIONS.to_vec();
            expected.sort();
            assert_eq!(actions, expected);
        }
    }
    #[test]
    fn strongest_whole_stick_last_on_tie_and_union_of_holds() {
        let mut state = State::default();
        state.combine(PadReading {
            buttons: 1,
            sticks: [0.8, 0., 0., 1.],
            triggers: [1., 0.],
            ..Default::default()
        });
        state.combine(PadReading {
            buttons: 2,
            sticks: [0.7, 0.7, -1., 0.],
            triggers: [0.5, 0.5],
            ..Default::default()
        });
        assert_eq!(state.buttons, 3);
        assert_eq!(state.sticks, [[26214, 0], [-32767, 0]]);
        assert_eq!(state.triggers, [32767, 16384]);
    }
}

#[tokio::test(start_paused = true)]
async fn slow_reader_gets_latest_release_and_stalled_writer_times_out() {
    use tokio::io::AsyncReadExt;
    let (tx, rx) = watch::channel(None);
    let (output, mut input) = tokio::io::duplex(1);
    let task = tokio::spawn(write_latest(output, rx));
    let pressed = Some(State {
        buttons: 1,
        ..Default::default()
    });
    tx.send(pressed).unwrap();
    let mut first = changes(None, pressed);
    let mut actual = vec![0; first.len()];
    input.read_exact(&mut actual[..1]).await.unwrap();
    tx.send(Some(State {
        buttons: 3,
        ..Default::default()
    }))
    .unwrap();
    tx.send(Some(State::default())).unwrap();
    first.extend(changes(pressed, Some(State::default())));
    actual.resize(first.len(), 0);
    input.read_exact(&mut actual[1..]).await.unwrap();
    assert_eq!(actual, first);
    tx.send(pressed).unwrap();
    assert!(
        task.await
            .unwrap()
            .unwrap_err()
            .is::<tokio::time::error::Elapsed>()
    );
}

#[tokio::test(start_paused = true)]
async fn sampler_shutdown_disconnects_the_last_held_state() {
    use tokio::io::AsyncReadExt;
    let (tx, rx) = watch::channel(None);
    let (output, mut input) = tokio::io::duplex(8192);
    let held = Some(State {
        buttons: 1,
        ..Default::default()
    });
    let task = tokio::spawn(write_latest(output, rx));
    tx.send(held).unwrap();
    let mut bytes = vec![0; changes(None, held).len()];
    input.read_exact(&mut bytes).await.unwrap();
    drop(tx);
    tokio::time::timeout(Duration::from_secs(3), task)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    bytes.clear();
    input.read_to_end(&mut bytes).await.unwrap();
    assert_eq!(bytes, changes(held, None));
}
