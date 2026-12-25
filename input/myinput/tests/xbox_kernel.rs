//! Creates one owned virtual Xbox pad through UHID and checks the kernel side.
use anyhow::{Context, Result, ensure};
use myinput::{ControllerState, Feedback, virtual_xbox::VirtualXbox};
use std::time::{Duration, Instant};

#[test]
#[ignore = "uhid"]
fn the_xbox_emulator_binds_its_driver_and_returns_rumble() -> Result<()> {
    let session = format!(
        "{:016x}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos() as u64
    )
    .repeat(2);
    let mut pad = VirtualXbox::create(session, 0)?;
    let ready = pad.readiness()?;
    eprintln!("virtual Xbox readiness: {ready:?}");
    ensure!(ready.driver.is_some(), "no driver bound");
    let mut gamepad = ready
        .event_nodes
        .iter()
        .filter_map(|p| evdev::Device::open(p).ok())
        .find(|d| {
            d.supported_keys()
                .is_some_and(|k| k.contains(evdev::KeyCode::BTN_SOUTH))
        })
        .context("no evdev node with BTN_SOUTH")?;
    pad.apply(&ControllerState {
        buttons: 1,
        ..Default::default()
    })?;
    let deadline = Instant::now() + Duration::from_secs(2);
    while !gamepad.get_key_state()?.contains(evdev::KeyCode::BTN_SOUTH) {
        ensure!(Instant::now() < deadline, "South did not reach evdev");
        std::thread::sleep(Duration::from_millis(5));
    }
    ensure!(
        gamepad
            .supported_ff()
            .is_some_and(|ff| ff.contains(evdev::FFEffectCode::FF_RUMBLE)),
        "driver exposes no FF_RUMBLE"
    );
    let mut effect = gamepad.upload_ff_effect(evdev::FFEffectData {
        direction: 0,
        trigger: evdev::FFTrigger {
            button: 0,
            interval: 0,
        },
        replay: evdev::FFReplay {
            length: 300,
            delay: 0,
        },
        kind: evdev::FFEffectKind::Rumble {
            strong_magnitude: 40000,
            weak_magnitude: 15000,
        },
    })?;
    effect.play(1)?;
    let deadline = Instant::now() + Duration::from_secs(3);
    let rumble = loop {
        let found = pad.feedback()?.into_iter().find(
            |f| matches!(f, Feedback::Rumble { strong, weak, .. } if *strong > 0 && *weak > 0),
        );
        if let Some(found) = found {
            break found;
        }
        ensure!(Instant::now() < deadline, "rumble output did not arrive");
        std::thread::sleep(Duration::from_millis(5));
    };
    eprintln!("virtual Xbox rumble: {rumble:?}");
    effect.stop()?;
    drop(effect);
    pad.release()?;
    Ok(())
}
