//! `myhost pad-test <node>...`: the controller test helper. It opens the one controller
//! whose evdev or hidraw node is named, writes its state to stdout as JSON lines and takes
//! output commands (rumble, light, player lights, trigger effect) on stdin. It ends when
//! stdin closes or the controller leaves, with the motors stopped and the triggers back to
//! normal. The daemon starts it only while a controller's test page is open, so nothing
//! reads a controller otherwise.
use super::pads::{PadReading, PadSource, SdlSource, ds5_trigger_effect};
use anyhow::{Result, bail};
use myinput::ControllerType;
use sdl3::sys::everything::*;
use serde_json::{Value, json};
use std::io::{BufRead, Write};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// The app's button order (the W3C standard gamepad, then the extras): SDL button or `None`
/// for the triggers (6, 7), which carry their travel.
const ORDER: [Option<SDL_GamepadButton>; 23] = [
    Some(SDL_GAMEPAD_BUTTON_SOUTH),
    Some(SDL_GAMEPAD_BUTTON_EAST),
    Some(SDL_GAMEPAD_BUTTON_WEST),
    Some(SDL_GAMEPAD_BUTTON_NORTH),
    Some(SDL_GAMEPAD_BUTTON_LEFT_SHOULDER),
    Some(SDL_GAMEPAD_BUTTON_RIGHT_SHOULDER),
    None,
    None,
    Some(SDL_GAMEPAD_BUTTON_BACK),
    Some(SDL_GAMEPAD_BUTTON_START),
    Some(SDL_GAMEPAD_BUTTON_LEFT_STICK),
    Some(SDL_GAMEPAD_BUTTON_RIGHT_STICK),
    Some(SDL_GAMEPAD_BUTTON_DPAD_UP),
    Some(SDL_GAMEPAD_BUTTON_DPAD_DOWN),
    Some(SDL_GAMEPAD_BUTTON_DPAD_LEFT),
    Some(SDL_GAMEPAD_BUTTON_DPAD_RIGHT),
    Some(SDL_GAMEPAD_BUTTON_GUIDE),
    Some(SDL_GAMEPAD_BUTTON_TOUCHPAD),
    Some(SDL_GAMEPAD_BUTTON_MISC1),
    Some(SDL_GAMEPAD_BUTTON_LEFT_PADDLE2),
    Some(SDL_GAMEPAD_BUTTON_RIGHT_PADDLE2),
    Some(SDL_GAMEPAD_BUTTON_LEFT_PADDLE1),
    Some(SDL_GAMEPAD_BUTTON_RIGHT_PADDLE1),
];

/// How many of `ORDER` this kind of controller has.
pub fn button_count(kind: ControllerType) -> usize {
    match kind {
        ControllerType::DualsenseEdge => 23,
        ControllerType::Dualsense => 19,
        ControllerType::Dualshock4 => 18,
        _ => 17,
    }
}

/// One state line: buttons 0 to 1 in the app's order, the four stick axes, and for the
/// controllers that have them two touch points and the gyro in degrees per second
/// (pitch, roll, yaw).
pub fn frame(reading: &PadReading, buttons: usize) -> Value {
    let round = |v: f32| (f64::from(v) * 1000.).round() / 1000.;
    let values: Vec<f64> = ORDER[..buttons.min(ORDER.len())]
        .iter()
        .enumerate()
        .map(|(i, button)| match button {
            Some(b) => f64::from(u8::from(reading.buttons >> b.0 & 1 != 0)),
            None => round(reading.triggers[i - 6].clamp(0., 1.)),
        })
        .collect();
    let mut value = json!({
        "buttons": values,
        "axes": reading.sticks.map(|v| round(v.clamp(-1., 1.))),
    });
    if buttons > 17 {
        let touch = |id: u8| {
            reading
                .touches
                .iter()
                .find(|t| t.id == id)
                .map(|t| json!({"x": round(t.x.clamp(0., 1.)), "y": round(t.y.clamp(0., 1.))}))
        };
        value["touches"] = json!([touch(0), touch(1)]);
    }
    if let Some([x, y, z]) = reading.gyro {
        value["gyro"] = json!([x, z, y].map(|v| round(v.to_degrees())));
    }
    value
}

/// An output command from the test page.
#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    /// Strong and light motor, 0 to 1, for at most a second.
    Rumble(f32, f32, u32),
    Light([u8; 3]),
    Players(u8),
    Trigger(TriggerEffect),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TriggerEffect {
    Off,
    Resistance,
    Weapon,
    Vibrate,
}
impl TriggerEffect {
    /// The DualSense trigger effect block (mode, then its parameters).
    pub fn block(self) -> [u8; 11] {
        let mut block = [0; 11];
        let bytes: &[u8] = match self {
            Self::Off => &[0x05],
            // Continuous resistance from a quarter of the travel.
            Self::Resistance => &[0x01, 0x30, 0xd0],
            // A stiff section in the middle that gives way, like a gun trigger.
            Self::Weapon => &[0x02, 0x50, 0xa0, 0xff],
            // Vibration while pulled: frequency, strength, start.
            Self::Vibrate => &[0x06, 0x1e, 0xc8, 0x20],
        };
        block[..bytes.len()].copy_from_slice(bytes);
        block
    }
}

/// One command line. Anything malformed or out of range is refused.
pub fn command(line: &str) -> Option<Command> {
    let value: Value = serde_json::from_str(line).ok()?;
    let object = value.as_object().filter(|o| o.len() == 1)?;
    let (key, value) = object.iter().next()?;
    match key.as_str() {
        "rumble" => {
            let list = value.as_array().filter(|a| a.len() == 3)?;
            let unit = |v: &Value| {
                v.as_f64()
                    .filter(|n| (0. ..=1.).contains(n))
                    .map(|n| n as f32)
            };
            let ms = list[2].as_u64().filter(|ms| *ms <= 1000)? as u32;
            Some(Command::Rumble(unit(&list[0])?, unit(&list[1])?, ms))
        }
        "light" => {
            let list = value.as_array().filter(|a| a.len() == 3)?;
            let byte = |v: &Value| v.as_u64().and_then(|n| u8::try_from(n).ok());
            Some(Command::Light([
                byte(&list[0])?,
                byte(&list[1])?,
                byte(&list[2])?,
            ]))
        }
        "players" => Some(Command::Players(value.as_u64().filter(|n| *n <= 4)? as u8)),
        "trigger" => Some(Command::Trigger(match value.as_str()? {
            "off" => TriggerEffect::Off,
            "resistance" => TriggerEffect::Resistance,
            "weapon" => TriggerEffect::Weapon,
            "vibrate" => TriggerEffect::Vibrate,
            _ => return None,
        })),
        _ => None,
    }
}

fn apply(source: &mut SdlSource, id: u32, command: &Command) {
    match command {
        Command::Rumble(low, high, ms) => {
            let unit = |v: f32| (v * 65535.) as u16;
            source.rumble(id, unit(*low), unit(*high), *ms);
        }
        Command::Light(rgb) => {
            source.light(id, *rgb);
        }
        Command::Players(count) => {
            source.player(id, i32::from(*count) - 1);
        }
        Command::Trigger(effect) => {
            let block = effect.block();
            source.effect(id, &ds5_trigger_effect(&block, &block));
        }
    }
}

/// Whether SDL's `path` of a pad is one of the named nodes (`event12`, `hidraw3`).
pub fn names(path: &str, nodes: &[String]) -> bool {
    path.rsplit('/')
        .next()
        .is_some_and(|node| nodes.iter().any(|n| n == node))
}

const TICK: Duration = Duration::from_millis(4);
const FIND: Duration = Duration::from_secs(3);
const KEEPALIVE: Duration = Duration::from_millis(250);

pub fn run(nodes: &[String]) -> Result<()> {
    if nodes.is_empty()
        || nodes
            .iter()
            .any(|n| !n.bytes().all(|b| b.is_ascii_alphanumeric()))
    {
        bail!("usage: myhost pad-test <event node> [<hidraw node>]");
    }
    let mut source = SdlSource::open()?;
    let started = Instant::now();
    let id = loop {
        let found = source.list().into_iter().find_map(|(id, info)| {
            info.path
                .is_some_and(|path| names(&path, nodes))
                .then_some(id)
        });
        if let Some(id) = found {
            break id;
        }
        if started.elapsed() > FIND {
            bail!("controller not found");
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    let opened = source.open(id)?;
    let buttons = button_count(opened.kind);
    source.set_motion(id, true);

    // Stdin on its own thread: a closed stdin (the daemon ended the test) ends the helper.
    let (send, commands) = mpsc::channel::<Option<Command>>();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            if let Some(command) = command(&line)
                && send.send(Some(command)).is_err()
            {
                return;
            }
        }
        let _ = send.send(None);
    });

    let mut out = std::io::stdout().lock();
    let mut last = Value::Null;
    let mut written = Instant::now() - KEEPALIVE;
    let mut used_trigger = false;
    'run: loop {
        loop {
            match commands.try_recv() {
                Ok(Some(command)) => {
                    used_trigger |= matches!(command, Command::Trigger(_));
                    apply(&mut source, id, &command);
                }
                Ok(None) | Err(mpsc::TryRecvError::Disconnected) => break 'run,
                Err(mpsc::TryRecvError::Empty) => break,
            }
        }
        source.update();
        if !source.connected(id) {
            break;
        }
        let reading = source.read(id, started.elapsed().as_nanos() as u64);
        let now = frame(&reading, buttons);
        if now != last || written.elapsed() >= KEEPALIVE {
            if writeln!(out, "{now}").and_then(|()| out.flush()).is_err() {
                break;
            }
            last = now;
            written = Instant::now();
        }
        std::thread::sleep(TICK);
    }
    // Leave the controller as it was found: motors off, triggers free.
    source.rumble(id, 0, 0, 0);
    if used_trigger {
        apply(&mut source, id, &Command::Trigger(TriggerEffect::Off));
    }
    source.close(id);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use myinput::TouchContact;

    #[test]
    fn a_frame_uses_the_apps_button_order_with_trigger_travel() {
        let reading = PadReading {
            buttons: 1 << SDL_GAMEPAD_BUTTON_EAST.0
                | 1 << SDL_GAMEPAD_BUTTON_DPAD_LEFT.0
                | 1 << SDL_GAMEPAD_BUTTON_GUIDE.0
                | 1 << SDL_GAMEPAD_BUTTON_TOUCHPAD.0,
            sticks: [0.5, -1.5, 0., 0.25],
            triggers: [0.281, 0.],
            touches: vec![TouchContact {
                id: 1,
                x: 0.2,
                y: 0.7,
                pressure: 1.,
            }],
            gyro: Some([std::f32::consts::PI, 0., 0.]),
            ..PadReading::default()
        };
        let value = frame(&reading, button_count(ControllerType::Dualsense));
        let buttons = value["buttons"].as_array().unwrap();
        assert_eq!(buttons.len(), 19);
        assert_eq!(buttons[1], 1.0);
        assert_eq!(buttons[6], 0.281);
        assert_eq!(buttons[14], 1.0);
        assert_eq!(buttons[16], 1.0);
        assert_eq!(buttons[17], 1.0);
        assert_eq!(buttons[0], 0.0);
        assert_eq!(value["axes"], json!([0.5, -1.0, 0.0, 0.25]));
        assert_eq!(value["touches"], json!([null, {"x": 0.2, "y": 0.7}]));
        assert_eq!(value["gyro"], json!([180.0, 0.0, 0.0]));
        // A plain controller: the standard buttons only, no touchpad.
        let plain = frame(&PadReading::default(), button_count(ControllerType::Xbox));
        assert_eq!(plain["buttons"].as_array().unwrap().len(), 17);
        assert!(plain.get("touches").is_none());
    }

    #[test]
    fn commands_are_bounded() {
        assert_eq!(
            command(r#"{"rumble":[1,0.5,800]}"#),
            Some(Command::Rumble(1., 0.5, 800))
        );
        assert_eq!(command(r#"{"rumble":[1,0.5,5000]}"#), None);
        assert_eq!(command(r#"{"rumble":[2,0,100]}"#), None);
        assert_eq!(
            command(r#"{"light":[255,0,16]}"#),
            Some(Command::Light([255, 0, 16]))
        );
        assert_eq!(command(r#"{"light":[256,0,0]}"#), None);
        assert_eq!(command(r#"{"players":4}"#), Some(Command::Players(4)));
        assert_eq!(command(r#"{"players":5}"#), None);
        assert_eq!(
            command(r#"{"trigger":"weapon"}"#),
            Some(Command::Trigger(TriggerEffect::Weapon))
        );
        assert_eq!(command(r#"{"trigger":"x"}"#), None);
        assert_eq!(command(r#"{"rumble":[0,0,0],"players":1}"#), None);
        assert_eq!(command("not json"), None);
    }

    #[test]
    fn a_pad_is_matched_by_its_node_name_only() {
        let nodes = vec!["event12".to_owned(), "hidraw3".to_owned()];
        assert!(names("/dev/input/event12", &nodes));
        assert!(names("/dev/hidraw3", &nodes));
        assert!(!names("/dev/input/event1", &nodes));
        assert!(!names("/dev/hidraw30", &nodes));
    }

    #[test]
    fn trigger_off_is_the_reset_mode() {
        assert_eq!(TriggerEffect::Off.block()[0], 0x05);
        assert_eq!(TriggerEffect::Weapon.block()[..4], [0x02, 0x50, 0xa0, 0xff]);
    }
}
