//! Remap the existing X11 window without hiding it or resetting fullscreen.
use iced::window::{
    Window,
    raw_window_handle::{RawDisplayHandle, RawWindowHandle},
};
use std::ffi::{c_char, c_int, c_ulong, c_void};

pub(super) fn map_raised(window: &dyn Window) {
    let (Ok(display), Ok(handle)) = (window.display_handle(), window.window_handle()) else {
        return;
    };
    let (RawDisplayHandle::Xlib(display), RawWindowHandle::Xlib(handle)) =
        (display.as_raw(), handle.as_raw())
    else {
        return;
    };
    let Some(display) = display.display else {
        return;
    };

    // Use only the Xlib already loaded by winit. Keep Wayland-only installs
    // independent of libX11 and never open another display connection.
    const RTLD_LAZY: c_int = 1;
    const RTLD_NOLOAD: c_int = 4;
    unsafe extern "C" {
        fn dlopen(name: *const c_char, flags: c_int) -> *mut c_void;
        fn dlsym(lib: *mut c_void, name: *const c_char) -> *mut c_void;
        fn dlclose(lib: *mut c_void) -> c_int;
    }
    type MapRaised = unsafe extern "C" fn(*mut c_void, c_ulong) -> c_int;
    type Flush = unsafe extern "C" fn(*mut c_void) -> c_int;

    // SAFETY: The Xlib display and XID are borrowed from the same live window
    // on iced's event thread. Both symbols have the Xlib ABI above and are
    // used only while the library and the window handles are held.
    unsafe {
        let lib = dlopen(c"libX11.so.6".as_ptr(), RTLD_LAZY | RTLD_NOLOAD);
        if !lib.is_null() {
            let map = dlsym(lib, c"XMapRaised".as_ptr());
            let flush = dlsym(lib, c"XFlush".as_ptr());
            if !map.is_null() && !flush.is_null() {
                let map = std::mem::transmute::<*mut c_void, MapRaised>(map);
                let flush = std::mem::transmute::<*mut c_void, Flush>(flush);
                map(display.as_ptr(), handle.window);
                flush(display.as_ptr());
                dlclose(lib);
                return;
            }
            dlclose(lib);
        }
    }
    mygs_library::log::line(
        "native",
        "X11 remap unavailable, requesting activation only",
    );
}
