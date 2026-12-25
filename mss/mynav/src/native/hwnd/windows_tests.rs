// Adapted from Xalia Win32, Copyright (c) 2022 Esme Povirk. MIT, see ../../../LICENSE-Xalia.
//! Only hidden controls owned by the test thread. Never enumerate the desktop or inject input.
use super::{
    remote_process_memory::{Layout, Remote},
    win32::*,
    *,
};
use windows::core::{PCWSTR, PWSTR, w};
struct Hidden(HWND);
impl Hidden {
    fn new(class: PCWSTR, style: u32) -> Self {
        unsafe {
            Self(
                CreateWindowExW(
                    WINDOW_EX_STYLE::default(),
                    class,
                    w!("fixture"),
                    WINDOW_STYLE(style),
                    0,
                    0,
                    240,
                    120,
                    None,
                    None,
                    None,
                    None,
                )
                .unwrap(),
            )
        }
    }
}
impl Drop for Hidden {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.0);
        }
    }
}

#[test]
fn button_state_text_and_class() {
    let h = Hidden::new(w!("BUTTON"), BS_AUTOCHECKBOX as u32);
    assert_eq!(route(&class(h.0, true), || 0), Button);
    assert_eq!(text(h.0).as_deref(), Some("fixture"));
    assert_eq!(style(h.0) & 15, 3);
    assert!(client(h.0).unwrap().width > 0);
    send(h.0, BM_SETCHECK, 1, 0).unwrap();
    assert_eq!(query(h.0, BM_GETSTATE).unwrap() & 3, 1);
    send(h.0, BM_CLICK, 0, 0).unwrap();
    assert_eq!(query(h.0, BM_GETSTATE).unwrap() & 3, 0)
}
#[test]
fn tab_roundtrip_through_process_buffer() {
    let classes = INITCOMMONCONTROLSEX {
        dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
        dwICC: ICC_TAB_CLASSES,
    };
    assert!(unsafe { InitCommonControlsEx(&classes) }.as_bool());
    let h = Hidden::new(w!("SysTabControl32"), 0);
    let mut title: Vec<_> = "Vidéø\0".encode_utf16().collect();
    let item = TCITEMW {
        mask: TCIF_TEXT,
        pszText: PWSTR(title.as_mut_ptr()),
        ..Default::default()
    };
    assert_eq!(
        send(h.0, TCM_INSERTITEMW, 0, (&raw const item) as isize),
        Some(0)
    );
    assert_eq!(query(h.0, TCM_GETITEMCOUNT), Some(1));
    let mut mem = Remote::open(h.0).unwrap();
    assert_eq!(mem.read_item(Layout::Tab, 0).unwrap().0, "Vidéø");
    assert!(mem.bounds(TCM_GETITEMRECT, 0, 0).unwrap().width > 0);
    assert!(mem.bounds(TCM_GETITEMRECT, 1, 0).is_none());
    let mut dom = Dom::default();
    let tab = dom.add(0, &Default::default());
    let worker = std::rc::Rc::new(command_thread::Worker::new().unwrap());
    let mut windows = provider::Windows::new(h.0, worker, Default::default());
    use crate::native::providers::Handles;
    windows.discover(
        &mut dom,
        &[
            Handles::default(),
            Handles {
                hwnd: Some(h.0),
                ..Default::default()
            },
        ],
    );
    windows.expand(
        &mut dom,
        &mss_mynav::gudl::parse("child {recurse:true;}").unwrap(),
    );
    let item = dom.children(tab)[0];
    assert!(dom.get(item, "is_hwnd_tab_item").truth());
    assert_eq!(dom.get(item, "select"), Undefined);
}
#[test]
fn layouts_agree_with_native_headers() {
    for (layout, size) in [
        (Layout::Tab, size_of::<TCITEMW>()),
        (Layout::List, size_of::<LVITEMW>()),
        (Layout::Header, size_of::<HDITEMW>()),
        (Layout::Tree, size_of::<TVITEMEXW>()),
    ] {
        assert_eq!(
            remote_process_memory::item(layout, cfg!(target_pointer_width = "64"), 0, 0).len(),
            size + 512
        );
    }
}

#[test]
fn provider_resolves_gui_globals_methods_and_recursion() {
    use provider::{Control, Defaults};
    use std::rc::Rc;
    let h = Hidden::new(w!("BUTTON"), 0);
    let mut d = Dom::default();
    let i = d.add(0, &Default::default());
    let c = Control {
        hwnd: h.0,
        kind: ListView,
        style: 1,
        client: Rect {
            x: 25,
            ..Default::default()
        },
        scale: 1.5,
        dpi: 144,
        count: 0,
        view: 1,
        extended: 0,
        pid: pid(h.0),
    };
    d.set(0, "win32_gui_hwndfocus", int(23));
    d.attach(Rc::new(Defaults([(i, c)].into())));
    let rules=mss_mynav::gudl::parse("if (not is_root) { recurse: true; screen: client_x_to_screen(10); perform: send_message(245); }").unwrap();
    d.evaluate(&rules, None);
    assert_eq!(d.get(i, "screen"), int(40));
    assert_eq!(d.get(i, "perform"), Run(Routine::Message(i, 245, 0, 0)));
    assert_eq!(d.get(i, "win32_gui_hwndfocus"), int(23));
    assert_eq!(
        d.get(i, "recurse_method"),
        Text("win32_list_visible".into())
    );
    d.assign(i, "recurse_full".into(), Bool(true));
    assert_eq!(d.get(i, "recurse_method"), Text("win32_list".into()));
}

#[test]
fn hidden_window_gui_focus_and_clipchildren() {
    use crate::native::providers::Handles;
    use windows::Win32::UI::Input::KeyboardAndMouse::{SetActiveWindow, SetFocus};
    let h = Hidden::new(w!("STATIC"), WS_CLIPCHILDREN.0);
    unsafe {
        let _ = SetActiveWindow(h.0);
        let _ = SetFocus(Some(h.0));
    }
    let mut d = Dom::default();
    let i = d.add(0, &Default::default());
    let worker = std::rc::Rc::new(command_thread::Worker::new().unwrap());
    let mut windows = provider::Windows::new(h.0, worker, Default::default());
    windows.discover(
        &mut d,
        &[
            Handles::default(),
            Handles {
                hwnd: Some(h.0),
                ..Default::default()
            },
        ],
    );
    assert_eq!(d.get(i, "clipchildren"), Bool(true));
    assert!(matches!(d.get(i,"class_name"),Text(name) if name.eq_ignore_ascii_case("static")));
    assert_eq!(d.get(i, "win32_gui_active"), Bool(true));
    assert_eq!(d.get(i, "win32_gui_focus"), Bool(true));
}
