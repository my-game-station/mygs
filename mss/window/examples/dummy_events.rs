//! Synthetic SDL events only; run with SDL_VIDEODRIVER=dummy, never a desktop driver.
use mss_window::{Snapshot, Window, WindowEvent};
use sdl3::{
    event::{Event, WindowEvent as SdlWindowEvent},
    keyboard::{Keycode, Mod, Scancode},
    mouse::{MouseButton, MouseState},
};
fn key(id: u32, scan: Scancode) -> Event {
    Event::KeyDown {
        timestamp: 0,
        window_id: id,
        keycode: Some(Keycode::Z),
        scancode: Some(scan),
        keymod: if matches!(scan, Scancode::Q | Scancode::Z) {
            Mod::LCTRLMOD | Mod::LALTMOD | Mod::LSHIFTMOD
        } else {
            Mod::empty()
        },
        repeat: false,
        which: 0,
        raw: 0,
    }
}
fn snapshot(events: &[WindowEvent]) -> Snapshot {
    events
        .iter()
        .rev()
        .find_map(|event| {
            if let WindowEvent::Snapshot(snapshot) = event {
                Some(snapshot.clone())
            } else {
                None
            }
        })
        .unwrap()
}
fn main() -> anyhow::Result<()> {
    anyhow::ensure!(
        std::env::var("SDL_VIDEODRIVER").as_deref() == Ok("dummy"),
        "fixture refuses non-dummy video drivers"
    );
    let mut window = Window::new("Synthetic private input fixture", 320, 180)?;
    let mut presenter = window.create_presenter()?;
    presenter.present_rgba(&vec![255; 32 * 16 * 4], 32, 16, 32 * 4)?;
    presenter.present_rgba(&vec![30; 32 * 16 * 4], 32, 16, 32 * 4)?;
    presenter.resize(320, 180)?;
    presenter.present_rgba(&vec![0; 16 * 32 * 4], 16, 32, 16 * 4)?;
    assert!(presenter.present_rgba(&[0; 4], 32, 16, 32 * 4).is_err());
    presenter.clear()?;
    let id = window.id();
    window.poll()?;
    let context = sdl3::init().map_err(anyhow::Error::msg)?;
    let queue = context.event().map_err(anyhow::Error::msg)?;
    queue.push_event(Event::Window {
        timestamp: 0,
        window_id: id,
        win_event: SdlWindowEvent::FocusGained,
    })?;
    window.poll()?;
    assert!(window.is_focused());
    queue.push_event(Event::MouseButtonDown {
        timestamp: 0,
        window_id: id,
        which: 0,
        mouse_btn: MouseButton::Left,
        clicks: 1,
        x: 10.,
        y: 10.,
    })?;
    let captured = window.poll()?;
    assert!(window.is_captured());
    assert_eq!(
        snapshot(&captured).mouse_buttons,
        0,
        "activation click escaped capture boundary"
    );
    queue.push_event(key(id, Scancode::A))?;
    queue.push_event(key(id + 1000, Scancode::B))?;
    queue.push_event(Event::MouseMotion {
        timestamp: 0,
        window_id: id,
        which: 0,
        mousestate: MouseState::from_sdl_state(0),
        x: 10.,
        y: 10.,
        xrel: 7.,
        yrel: -4.,
    })?;
    let events = window.poll()?;
    assert_eq!(snapshot(&events).keyboard_keys, vec![30]);
    assert_eq!(snapshot(&events).mouse_delta, [7, -4]);
    assert_eq!(snapshot(&window.poll()?).mouse_delta, [0, 0]);
    queue.push_event(Event::Window {
        timestamp: 0,
        window_id: id,
        win_event: SdlWindowEvent::FocusLost,
    })?;
    queue.push_event(key(id, Scancode::C))?;
    let lost = window.poll()?;
    assert!(lost.contains(&WindowEvent::FocusLost));
    assert_eq!(snapshot(&lost), Snapshot::default());
    assert!(!window.is_captured());
    queue.push_event(Event::Window {
        timestamp: 0,
        window_id: id,
        win_event: SdlWindowEvent::FocusGained,
    })?;
    queue.push_event(key(id, Scancode::D))?;
    assert_eq!(
        snapshot(&window.poll()?),
        Snapshot::default(),
        "focus gain automatically recaptured input"
    );
    window.capture_input()?;
    window.poll()?;
    for scan in [
        Scancode::LCtrl,
        Scancode::LAlt,
        Scancode::LShift,
        Scancode::Z,
    ] {
        queue.push_event(key(id, scan))?;
    }
    assert_eq!(snapshot(&window.poll()?), Snapshot::default());
    assert!(!window.is_captured());
    for scan in [
        Scancode::LCtrl,
        Scancode::LAlt,
        Scancode::LShift,
        Scancode::Q,
    ] {
        queue.push_event(key(id, scan))?;
    }
    assert!(window.poll()?.contains(&WindowEvent::Quit));
    assert!(
        window.surface_lease().is_err(),
        "dummy driver fabricated native handles"
    );
    drop(window);
    presenter.present_rgba(&vec![80; 16 * 16 * 4], 16, 16, 16 * 4)?;
    presenter.clear()?;
    println!(
        "PASS: own-window SDL events, physical scancodes, focus neutralization, activation suppression, release/quit shortcuts"
    );
    Ok(())
}
