// Adapted from Xalia Win32, Copyright (c) 2022 Esme Povirk. MIT, see ../../../LICENSE-Xalia.
use super::*;
use windows::Win32::{Graphics::Gdi::*, UI::HiDpi::*};
pub(super) use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, POINT, RECT, WPARAM},
        UI::{Controls::*, WindowsAndMessaging::*},
    },
    core::HSTRING,
};

pub(super) fn send(h: HWND, m: u32, w: usize, l: isize) -> Option<usize> {
    let mut result = 0;
    unsafe {
        (SendMessageTimeoutW(
            h,
            m,
            WPARAM(w),
            LPARAM(l),
            SMTO_ABORTIFHUNG | SMTO_BLOCK,
            125,
            Some(&mut result),
        )
        .0 != 0)
            .then_some(result)
    }
}
pub(super) fn query(h: HWND, m: u32) -> Option<i32> {
    send(h, m, 0, 0).map(|n| n as i32)
}
pub(super) fn register(name: &str) -> Option<u32> {
    let id = unsafe { RegisterWindowMessageW(&HSTRING::from(name)) };
    (id != 0).then_some(id)
}
pub(super) fn text(h: HWND) -> Option<String> {
    let mut buf = [0u16; 1024];
    let n = send(h, WM_GETTEXT, buf.len(), buf.as_mut_ptr() as isize)?;
    Some(String::from_utf16_lossy(buf.get(..n)?))
}
pub(in crate::native) fn client(h: HWND) -> Option<Rect> {
    let mut origin = POINT::default();
    let mut r = RECT::default();
    unsafe {
        GetClientRect(h, &mut r).ok()?;
        ClientToScreen(h, &mut origin).as_bool().then_some(Rect {
            x: origin.x,
            y: origin.y,
            width: r.right,
            height: r.bottom,
        })
    }
}
// DPI exports are optional in Wine. Resolve them once and keep shcore
// loaded while the cached function pointer may still be called.
type MonitorDpi = unsafe extern "system" fn(
    HMONITOR,
    MONITOR_DPI_TYPE,
    *mut u32,
    *mut u32,
) -> windows::core::HRESULT;
type WindowDpi = unsafe extern "system" fn(HWND) -> u32;
pub(super) fn dpi(h: HWND) -> (u32, f64) {
    use std::sync::OnceLock;
    use windows::{
        Win32::System::LibraryLoader::*,
        core::{s, w},
    };
    static API: OnceLock<Option<(MonitorDpi, WindowDpi)>> = OnceLock::new();
    // SAFETY: these signatures match the named exports. User32 is a
    // direct import of this executable and cannot be unloaded.
    let Some((monitor_dpi, window_dpi)) = API.get_or_init(|| unsafe {
        let user = GetModuleHandleW(w!("user32.dll")).ok()?;
        let window = GetProcAddress(user, s!("GetDpiForWindow"))?;
        let shcore = LoadLibraryExW(w!("shcore.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32).ok()?;
        let monitor = GetProcAddress(shcore, s!("GetDpiForMonitor"))?;
        Some((
            std::mem::transmute::<unsafe extern "system" fn() -> isize, MonitorDpi>(monitor),
            std::mem::transmute::<unsafe extern "system" fn() -> isize, WindowDpi>(window),
        ))
    }) else {
        return (96, 1.);
    };
    unsafe {
        let monitor = MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST);
        let (mut x, mut y) = (96, 96);
        if monitor.is_invalid()
            || monitor_dpi(monitor, MDT_EFFECTIVE_DPI, &mut x, &mut y).is_err()
            || x == 0
        {
            return (96, 1.);
        }
        let input = window_dpi(h);
        (
            x,
            if input == 0 {
                1.
            } else {
                x as f64 / input as f64
            },
        )
    }
}
pub(super) fn pid(h: HWND) -> u32 {
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
    pid
}
pub(super) fn class(h: HWND, real: bool) -> String {
    let mut buf = [0; 256];
    let n = unsafe {
        if real {
            RealGetWindowClassW(h, &mut buf)
        } else {
            GetClassNameW(h, &mut buf) as u32
        }
    };
    String::from_utf16_lossy(&buf[..n as usize])
}
pub(super) fn style(h: HWND) -> u32 {
    unsafe { GetWindowLongW(h, GWL_STYLE) as u32 }
}
pub(super) fn combo_list(h: HWND) -> Option<HWND> {
    let mut info = COMBOBOXINFO {
        cbSize: size_of::<COMBOBOXINFO>() as u32,
        ..Default::default()
    };
    unsafe { GetComboBoxInfo(h, &mut info).ok()? };
    (!info.hwndList.is_invalid()).then_some(info.hwndList)
}
