//! `HostRaw` without hardware: the node asked for does not exist, so the open fails before
//! any guard starts.
use super::super::pads::JoinOnPress;
use super::super::pads::trace_tests::Fake;
use super::super::{DirectHost, DirectRelay, RelayInput, direct, host::step};
use super::*;
use anyhow::Context;
use myinput::ControllerType;
use sdl3::sys::everything::SDL_GAMEPAD_BUTTON_SOUTH;
use std::time::Duration;

/// A host relay with one DualSense that has just pressed to join, and the node it asks for.
fn asking() -> Result<(
    tempfile::TempDir,
    Fake,
    Pads,
    DirectRelay,
    DirectHost,
    PathBuf,
)> {
    let root = tempfile::tempdir()?;
    let sys = root.path().join("sys/class");
    std::fs::create_dir_all(sys.join("input/event10/device/device/hidraw/hidraw5"))?;
    std::fs::create_dir_all(sys.join("hidraw/hidraw5/device"))?;
    std::fs::write(
        sys.join("hidraw/hidraw5/device/uevent"),
        "HID_ID=0003:0000054C:00000CE6\n",
    )?;
    let fake = Fake::default();
    fake.plug(10, 0x054c, 0x0ce6, ControllerType::Dualsense, "a");
    let gate = JoinOnPress {
        emulator: Box::new(|_| Some(false)),
        seat_at_open: false,
        native: vec![],
    };
    let mut pads = Pads::join_on_press(Box::new(fake.clone()), root.path(), gate)?;
    let (mut relay, host) = direct();
    host.deliver(RelayInput::Join);
    step(&mut pads, &mut relay)?;
    fake.press(10, 1 << SDL_GAMEPAD_BUTTON_SOUTH.0);
    let ask = step(&mut pads, &mut relay)?.context("no raw lane asked for")?;
    assert_eq!(ask, root.path().join("dev/hidraw5"));
    assert!(host.take().iter().all(|e| !arrival(e)));
    Ok((root, fake, pads, relay, host, ask))
}
fn host_raw() -> HostRaw {
    // Closed channels: nothing from a game.
    HostRaw::new(
        tokio::sync::mpsc::channel(1).1,
        tokio::sync::mpsc::channel(1).1,
    )
}

#[tokio::test]
async fn a_failed_open_never_holds_the_tick_and_the_pad_joins_typed() -> Result<()> {
    let (_root, _fake, mut pads, mut relay, host, ask) = asking()?;
    let mut raw = host_raw();
    let ask = Some(ask);
    // The open runs on a task: the tick that starts it returns with nothing decided.
    raw.tick(&mut pads, ask, &mut relay).await?;
    assert!(raw.opening.is_some() && host.take().iter().all(|e| !arrival(e)));
    let typed = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let ask = step(&mut pads, &mut relay)?;
            raw.tick(&mut pads, ask, &mut relay).await?;
            if let Some(RelayEvent::Arrived(arrivals)) = host.take().into_iter().find(arrival) {
                return anyhow::Ok(arrivals);
            }
            tokio::task::yield_now().await;
        }
    })
    .await??;
    assert!(typed[0].raw.is_none() && !pads.raw_held());
    raw.stop().await;
    Ok(())
}
#[tokio::test]
async fn an_open_in_flight_is_never_the_answer_for_the_pad_that_asked_next() -> Result<()> {
    let (_root, _fake, mut pads, mut relay, host, ask) = asking()?;
    let mut raw = host_raw();
    // An open for a pad that left is still running when this pad asks.
    raw.opening = Some(tokio::spawn(std::future::pending()));
    raw.tick(&mut pads, Some(ask.clone()), &mut relay).await?;
    assert_eq!(raw.asked, Some(ask), "no second guard beside the first");
    // It fails: that says nothing about this pad, which still waits for its own open.
    raw.opening.take().context("open replaced")?.abort();
    raw.opened(&mut pads, Err(anyhow::anyhow!("the old pad is gone")));
    step(&mut pads, &mut relay)?;
    assert!(host.take().iter().all(|e| !arrival(e)));
    assert!(raw.asked.is_some() && raw.native.is_none());
    raw.stop().await;
    Ok(())
}
fn arrival(event: &RelayEvent) -> bool {
    matches!(event, RelayEvent::Arrived(_))
}
