//! Real Linux kernel fixture for the Xbox 360 emulator: one owned uinput pad,
//! read back the way games read it.
use anyhow::{Context, Result, ensure};
use evdev::{AbsoluteAxisCode as Abs, Device, EventSummary, KeyCode};
use myinput::*;
use std::time::{Duration, Instant};

fn node(pad: &mut LinuxInjector) -> Result<Device> {
    let start = Instant::now();
    loop {
        if let Some(device) = pad
            .event_nodes()?
            .into_iter()
            .find_map(|p| Device::open(&p).ok())
        {
            return Ok(device);
        }
        ensure!(
            start.elapsed() < Duration::from_secs(3),
            "owned node did not appear"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
#[ignore = "creates one owned virtual gamepad; requires /dev/uinput and event-node ACLs"]
fn the_xbox_360_pad_reads_like_xpad_to_position_numbering_games() -> Result<()> {
    let mut pad = LinuxInjector::xbox_360()?;
    ensure!(pad.kind() == EmulatorKind::Xbox360, "wrong kind");
    let mut game = node(&mut pad)?;
    let id = game.input_id();
    ensure!(
        (id.bus_type(), id.vendor(), id.product(), id.version())
            == (evdev::BusType::BUS_USB, 0x045e, 0x028e, 0x0114),
        "not xpad's wired Xbox 360 identity: {id:?}"
    );
    ensure!(game.name() == Some(XBOX_360_NAME), "name {:?}", game.name());
    // OIS (libGDX desktop, Slay the Spire) numbers every key the device declares, from code 0
    // up: A, B, X, Y, LB, RB, Back, Start, Guide, LS and RS must be 0 to 10.
    let keys: Vec<u16> = game
        .supported_keys()
        .context("no keys")?
        .iter()
        .map(|k| k.code())
        .collect();
    ensure!(keys == XBOX_360_KEYS, "button order {keys:?}");
    // Axes in xpad's order: sticks, triggers and the d-pad hat, nothing else.
    let axes: Vec<u16> = game
        .supported_absolute_axes()
        .context("no axes")?
        .iter()
        .map(|a| a.0)
        .collect();
    ensure!(
        axes == [
            Abs::ABS_X.0,
            Abs::ABS_Y.0,
            Abs::ABS_Z.0,
            Abs::ABS_RX.0,
            Abs::ABS_RY.0,
            Abs::ABS_RZ.0,
            Abs::ABS_HAT0X.0,
            Abs::ABS_HAT0Y.0
        ],
        "axes {axes:?}"
    );
    game.set_nonblocking(true)?;
    // A, d-pad down and the misc bit (14), which this pad does not have.
    let mut state = InputState::default();
    state.controller.buttons = 1 | 1 << 14;
    state.controller.dpad = [0, 1];
    pad.apply_gamepad(&state)?;
    let start = Instant::now();
    let mut seen = vec![];
    while start.elapsed() < Duration::from_millis(500) {
        match game.fetch_events() {
            Ok(events) => seen.extend(events.filter_map(|e| match e.destructure() {
                EventSummary::Key(_, k, v) => Some(("key", k.code(), v)),
                EventSummary::AbsoluteAxis(_, a, v) if a == Abs::ABS_HAT0Y => Some(("hat", a.0, v)),
                _ => None,
            })),
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(e) => return Err(e.into()),
        }
        if seen.contains(&("key", KeyCode::BTN_SOUTH.code(), 1))
            && seen.contains(&("hat", Abs::ABS_HAT0Y.0, 1))
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    ensure!(
        seen.contains(&("key", KeyCode::BTN_SOUTH.code(), 1)),
        "A missing: {seen:?}"
    );
    ensure!(
        seen.contains(&("hat", Abs::ABS_HAT0Y.0, 1)),
        "d-pad missing: {seen:?}"
    );
    ensure!(
        seen.iter()
            .all(|(kind, code, _)| *kind != "key" || XBOX_360_KEYS.contains(code)),
        "an undeclared button reached the game: {seen:?}"
    );
    pad.release()?;
    Ok(())
}
