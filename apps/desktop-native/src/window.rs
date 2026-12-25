//! The window's identity: its app id (the desktop entry, so Wayland finds the icon), size,
//! minimum size and icon, per instance (`mygs_bridge::instance`).
use iced::Size;
use iced::window::{self, Icon, settings::PlatformSpecific};

/// The Tauri window's size and minimum (`tauri.conf.json`).
pub const SIZE: Size = Size::new(1280.0, 820.0);
const MIN_SIZE: Size = Size::new(800.0, 560.0);
/// A 1024 px icon would put 4 MB in the X11 `_NET_WM_ICON` property.
const ICON_SIZE: u32 = 256;

pub fn settings(instance: &mygs_bridge::Instance) -> window::Settings {
    window::Settings {
        size: SIZE,
        min_size: Some(MIN_SIZE),
        icon: icon(),
        // Closing the window stops nothing; the tray brings it back.
        exit_on_close_request: false,
        // The app draws its own title bar and window buttons (shell/chrome.rs).
        decorations: false,
        platform_specific: PlatformSpecific {
            application_id: instance.app_id.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

fn icon() -> Option<Icon> {
    let png = include_bytes!("../../../assets/brand/png/app-icon-color.png");
    let rgba = image::load_from_memory_with_format(png, image::ImageFormat::Png)
        .ok()?
        .resize_exact(ICON_SIZE, ICON_SIZE, image::imageops::FilterType::Triangle)
        .into_rgba8()
        .into_raw();
    window::icon::from_rgba(rgba, ICON_SIZE, ICON_SIZE).ok()
}

use crate::app::Message;
use crate::state::game_page::Display;
use iced::{Point, Task};

fn display(position: Option<Point>, size: Option<Size>, scale: f32) -> Option<Display> {
    // Shortcut: iced exposes no monitor origin. On Wayland position can be absent,
    // leaving the receiver's default or streaming.monitor to select the screen.
    let p = position?;
    let size = size?;
    Some((
        [(p.x * scale).round() as i32, (p.y * scale).round() as i32],
        [
            (size.width * scale).round() as u32,
            (size.height * scale).round() as u32,
        ],
    ))
}

pub fn refresh(id: window::Id) -> Task<Message> {
    window::position(id).then(move |position| {
        window::monitor_size(id).then(move |size| {
            window::scale_factor(id)
                .map(move |scale| Message::Display(display(position, size, scale), scale))
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_selects_the_second_physical_monitor_on_scaled_x11() {
        let size = Some(Size::new(1280., 720.));
        assert_eq!(
            display(Some(Point::new(-1200., 24.)), size, 1.5),
            Some(([-1800, 36], [1920, 1080]))
        );
        let (point, bounds) =
            display(Some(Point::new(1100., 0.)), Some(Size::new(960., 540.)), 2.).unwrap();
        assert_eq!(point, [2200, 0]);
        assert_eq!(point[0] / bounds[0] as i32, 1);
        assert_eq!(display(None, size, 1.), None);
        assert_eq!(display(Some(Point::ORIGIN), None, 1.), None);
    }

    #[test]
    fn the_window_follows_the_instance() {
        let normal = settings(&mygs_bridge::instance_for(None).unwrap());
        assert_eq!(normal.platform_specific.application_id, "app.mygs.desktop");
        assert_eq!(normal.size, Size::new(1280.0, 820.0));
        assert_eq!(normal.min_size, Some(Size::new(800.0, 560.0)));
        assert!(normal.icon.is_some());
        assert!(!normal.decorations && !normal.exit_on_close_request);
        let standalone = settings(
            &mygs_bridge::instance_for(Some(std::ffi::OsStr::new("steam-standalone"))).unwrap(),
        );
        assert_eq!(
            standalone.platform_specific.application_id,
            "app.mygs.steam-standalone"
        );
    }

    #[test]
    fn the_icon_decodes_at_256() {
        let (_, size) = icon().expect("the icon decodes").into_raw();
        assert_eq!(size, Size::new(256, 256));
    }
}
