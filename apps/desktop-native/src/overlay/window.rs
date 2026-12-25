//! The tray owns one renderer. The pipe also closes on an unexpected tray exit.
use super::*;
use iced::window::raw_window_handle::RawWindowHandle;
use std::process::Stdio;
use tokio::process::{Child, Command};
use x11rb::{
    connection::Connection,
    protocol::{randr::ConnectionExt as _, xproto::*},
};

#[derive(Default)]
pub struct Owner(Option<(Child, tokio::process::ChildStdin)>);
impl Owner {
    pub async fn reap(&mut self) {
        if let Some((child, _)) = self.0.as_mut() {
            if !child.wait().await.is_ok_and(|s| s.success()) {
                line("tray", "overlay exited abnormally");
            }
            self.0 = None;
        } else {
            std::future::pending().await
        }
    }
    pub async fn close(&mut self) {
        if let Some((mut child, pipe)) = self.0.take() {
            drop(pipe);
            if tokio::time::timeout(Duration::from_secs(1), child.wait())
                .await
                .is_err()
            {
                let _ = child.kill().await;
            }
        }
    }
    pub async fn toggle(&mut self) {
        if self
            .0
            .as_mut()
            .is_some_and(|(c, _)| !matches!(c.try_wait(), Ok(Some(_))))
        {
            self.close().await;
            return;
        }
        match std::env::current_exe() {
            Ok(exe) => self.spawn(Command::new(exe).arg(CHILD)),
            Err(e) => line("tray", &format!("overlay executable missing: {e}")),
        }
    }
    fn spawn(&mut self, command: &mut Command) {
        match command
            .kill_on_drop(true)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            Ok(mut c) => {
                // Child::wait closes stdin on first poll. Keep the writer with the owner.
                let pipe = c.stdin.take().expect("piped overlay stdin");
                self.0 = Some((c, pipe));
            }
            Err(e) => line("tray", &format!("overlay spawn failed: {e}")),
        }
    }
}

pub const SIZE: iced::Size = iced::Size::new(480., 520.);
pub fn settings() -> iced::window::Settings {
    iced::window::Settings {
        size: SIZE,
        resizable: false,
        decorations: false,
        minimizable: false,
        exit_on_close_request: false,
        visible: false,
        level: iced::window::Level::AlwaysOnTop,
        platform_specific: iced::window::settings::PlatformSpecific {
            application_id: mygs_bridge::instance()
                .map_or_else(|_| "app.mygs.desktop".into(), |i| i.app_id.into()),
            ..Default::default()
        },
        ..Default::default()
    }
}

type Rect = (i32, i32, i32, i32);
fn centre(active: Rect, monitors: impl Iterator<Item = Rect>, size: Rect) -> Option<(i32, i32)> {
    let (x, y, w, h) = active;
    let (a, b, c, d) = monitors.max_by_key(|&(a, b, c, d)| {
        let overlap =
            |x: i32, w: i32, a: i32, c: i32| i64::from(((x + w).min(a + c) - x.max(a)).max(0));
        overlap(x, w, a, c) * overlap(y, h, b, d)
    })?;
    Some((a + (c - size.2).max(0) / 2, b + (d - size.3).max(0) / 2))
}

// Before mapping, set the EWMH initial state without replacing winit's ABOVE.
// Use the active window as the game monitor proxy, falling back to the pointer.
fn prepare(xid: u32) -> anyhow::Result<()> {
    let (c, screen) = x11rb::connect(None)?;
    let root = c.setup().roots[screen].root;
    let atom =
        |name: &[u8]| -> anyhow::Result<u32> { Ok(c.intern_atom(false, name)?.reply()?.atom) };
    x11rb::wrapper::ConnectionExt::change_property32(
        &c,
        PropMode::APPEND,
        xid,
        atom(b"_NET_WM_STATE")?,
        AtomEnum::ATOM,
        &[
            atom(b"_NET_WM_STATE_SKIP_TASKBAR")?,
            atom(b"_NET_WM_STATE_ABOVE")?,
        ],
    )?
    .check()?;
    let active = c
        .get_property(
            false,
            root,
            atom(b"_NET_ACTIVE_WINDOW")?,
            AtomEnum::WINDOW,
            0,
            1,
        )?
        .reply()?
        .value32()
        .and_then(|mut i| i.next())
        .filter(|w| *w != 0);
    let bounds = |w| -> anyhow::Result<Rect> {
        let g = c.get_geometry(w)?.reply()?;
        let t = c.translate_coordinates(w, root, 0, 0)?.reply()?;
        Ok((
            t.dst_x.into(),
            t.dst_y.into(),
            g.width.into(),
            g.height.into(),
        ))
    };
    let target = if let Some(r) = active.and_then(|w| bounds(w).ok()) {
        r
    } else {
        let p = c.query_pointer(root)?.reply()?;
        (p.root_x.into(), p.root_y.into(), 1, 1)
    };
    let monitors = c.randr_get_monitors(root, true)?.reply()?.monitors;
    if let Some((x, y)) = centre(
        target,
        monitors
            .iter()
            .map(|m| (m.x.into(), m.y.into(), m.width.into(), m.height.into())),
        bounds(xid)?,
    ) {
        use x11rb::properties::{WmSizeHints, WmSizeHintsSpecification};
        let mut hints = WmSizeHints::get_normal_hints(&c, xid)?
            .reply()?
            .unwrap_or_default();
        hints.position = Some((WmSizeHintsSpecification::ProgramSpecified, x, y));
        hints.set_normal_hints(&c, xid)?.check()?;
        c.configure_window(xid, &ConfigureWindowAux::new().x(x).y(y))?
            .check()?;
    }
    Ok(())
}
pub fn show(id: iced::window::Id) -> Task<Msg> {
    use iced::window as w;
    w::run(id, |win| {
        if let Ok(h) = win.window_handle() {
            let xid = match h.as_raw() {
                RawWindowHandle::Xlib(x) => Some(x.window as u32),
                RawWindowHandle::Xcb(x) => Some(x.window.get()),
                _ => None,
            };
            if let Some(x) = xid
                && let Err(e) = prepare(x)
            {
                line("overlay", &format!("X11 window hints failed: {e}"));
            }
        }
    })
    .then(move |_| {
        w::set_mode(id, w::Mode::Windowed)
            .chain(w::gain_focus(id))
            .chain(w::monitor_size(id).then(move |size| {
                w::scale_factor(id).map(move |scale| {
                    Msg::Screen(size.map(|s| {
                        format!(
                            "{}x{}",
                            (s.width * scale).round() as u32,
                            (s.height * scale).round() as u32
                        )
                    }))
                })
            }))
    })
}
#[test]
fn centres_on_the_greatest_intersection_in_physical_pixels() {
    assert_eq!(
        centre(
            (-1600, 0, 1800, 900),
            [(0, 0, 1920, 1080), (-1600, 0, 1600, 900)].into_iter(),
            (0, 0, 480, 520)
        ),
        Some((-1040, 190))
    );
}

#[tokio::test]
async fn polling_does_not_close_the_renderer_and_the_next_press_reaps_it() {
    let mut owner = Owner::default();
    owner.spawn(&mut Command::new("/usr/bin/cat"));
    assert!(
        tokio::time::timeout(Duration::from_millis(100), owner.reap())
            .await
            .is_err()
    );
    owner.toggle().await;
    assert!(owner.0.is_none());
    owner.spawn(&mut Command::new("/usr/bin/false"));
    tokio::time::timeout(Duration::from_secs(3), owner.reap())
        .await
        .unwrap();
    assert!(owner.0.is_none());
}
