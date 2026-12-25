// Adapted from Xalia UiMain, Copyright (c) 2022 Esme Povirk. MIT, see ../../LICENSE-Xalia.
use super::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;

fn key(name: &str) {
    key_state(name, None)
}
fn key_state(name: &str, down: Option<bool>) {
    let vk = match name {
        "left" => VK_LEFT,
        "right" => VK_RIGHT,
        "up" => VK_UP,
        "down" => VK_DOWN,
        "enter" => VK_RETURN,
        "esc" | "escape" => VK_ESCAPE,
        "alt" => VK_MENU,
        "left_control" => VK_LCONTROL,
        _ => match name.parse::<u16>() {
            Ok(code) => VIRTUAL_KEY(code),
            Err(_) => return,
        },
    };
    // As Xalia's SendKey: scan code from the layout, extended flag from its prefix.
    let mut scan = unsafe { MapVirtualKeyW(vk.0 as u32, MAPVK_VK_TO_VSC_EX) } as u16;
    if scan & 0x1800 != 0 {
        scan = 0;
    }
    let extended = scan & 0xe000 == 0xe000;
    scan &= 0xff;
    let pair = [false, true].map(|up| {
        let mut flags = KEYBD_EVENT_FLAGS::default();
        if up {
            flags |= KEYEVENTF_KEYUP
        }
        if scan != 0 {
            flags |= KEYEVENTF_SCANCODE
        }
        if extended {
            flags |= KEYEVENTF_EXTENDEDKEY
        }
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    wScan: scan,
                    dwFlags: flags,
                    ..Default::default()
                },
            },
        }
    });
    unsafe {
        SendInput(
            match down {
                Some(true) => &pair[..1],
                Some(false) => &pair[1..],
                None => &pair,
            },
            size_of::<INPUT>() as i32,
        );
    }
}
fn click(hwnd: HWND, pt: POINT, right: bool) -> bool {
    let flags = if right {
        [MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP]
    } else {
        [MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP]
    };
    let pair = flags.map(|dw| INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dwFlags: dw,
                ..Default::default()
            },
        },
    });
    unsafe {
        send_click(
            || SetCursorPos(pt.x, pt.y).is_ok(),
            || GetForegroundWindow() == hwnd,
            || SendInput(&pair, size_of::<INPUT>() as i32),
        )
    }
}
fn send_click(
    moved: impl FnOnce() -> bool,
    foreground: impl Fn() -> bool,
    send: impl FnOnce() -> u32,
) -> bool {
    foreground() && moved() && foreground() && send() == 2
}
#[test]
fn skipped_or_partial_click_is_not_success() {
    assert!(!send_click(
        || panic!("moved pointer"),
        || false,
        || panic!()
    ));
    assert!(!send_click(|| false, || true, || panic!()));
    let active = std::cell::Cell::new(true);
    assert!(!send_click(
        || {
            active.set(false);
            true
        },
        || active.get(),
        || panic!()
    ));
    assert!(!send_click(|| true, || false, || panic!()));
    assert!(!send_click(|| true, || true, || 1));
    assert!(send_click(|| true, || true, || 2));
}
pub(super) struct Native(pub HWND, pub Vec<providers::Handles>);
impl mss_mynav::provider::Provider for Native {
    fn apply(&self, i: usize, key: &str, args: &[Value]) -> Value {
        if key == "set_value"
            && let [v] = args
        {
            let s = match v {
                Value::Text(s) => s.clone(),
                Value::Int(n) => n.to_string(),
                Value::Num(n) if n.is_finite() => n.to_string(),
                _ => return Value::Undefined,
            };
            return Value::Run(Routine::SetValue(i, s));
        }
        Value::Undefined
    }
    fn clickable_point(&self, i: usize) -> Option<(i32, i32)> {
        let h = self.1.get(i)?;
        h.uia
            .as_ref()
            .and_then(|u| u.point())
            .or_else(|| h.msaa.as_ref()?.point())
    }
    fn scroll_to(&self, i: usize) -> bool {
        (unsafe { GetForegroundWindow() == self.0 })
            && self
                .1
                .get(i)
                .and_then(|h| h.uia.as_ref())
                .is_some_and(|u| u.scroll_to())
    }
    fn perform(&self, dom: &Dom, r: &Routine) -> bool {
        let Self(hwnd, h) = self;
        let hwnd = *hwnd;
        use Routine::*;
        if unsafe { GetForegroundWindow() } != hwnd
            && !matches!(r, Enable(_, true) | KeyState(_, false))
        {
            return false;
        }
        match r {
            Keyboard => return toggle_keyboard(),
            Key(k) | MapKey(k) => key(k),
            KeyState(k, down) => key_state(k, Some(*down)),
            SetValue(i, s) => {
                return h.get(*i).is_some_and(|h| {
                    h.uia.as_ref().is_some_and(|u| u.set(s))
                        || h.msaa.as_ref().is_some_and(|m| m.set(s))
                });
            }
            ScrollPixels(i, x, y) => {
                if h.get(*i)
                    .and_then(|h| h.uia.as_ref())
                    .is_some_and(|u| u.scroll(*x, *y))
                {
                    return true;
                }
                return self.perform(dom, &Wheel(*i, *x, *y));
            }
            Wheel(i, x, y) => {
                let Some((px, py)) = dom.clickable_point(*i) else {
                    return false;
                };
                unsafe {
                    let pt = POINT { x: px, y: py };
                    let hit = WindowFromPoint(pt);
                    if !(hit == hwnd || IsChild(hwnd, hit).as_bool())
                        || SetCursorPos(pt.x, pt.y).is_err()
                    {
                        return false;
                    }
                    for (dw, delta) in [(MOUSEEVENTF_HWHEEL, *x), (MOUSEEVENTF_WHEEL, -*y)] {
                        if delta != 0 {
                            SendInput(
                                &[INPUT {
                                    r#type: INPUT_MOUSE,
                                    Anonymous: INPUT_0 {
                                        mi: MOUSEINPUT {
                                            dwFlags: dw,
                                            mouseData: delta as u32,
                                            ..Default::default()
                                        },
                                    },
                                }],
                                size_of::<INPUT>() as i32,
                            );
                        }
                    }
                }
            }
            Perform(i, a) => {
                if let Some(handle) = h.get(*i) {
                    return handle.perform(*a);
                }
            }
            Click(i, right) => {
                let Some((x, y)) = dom.clickable_point(*i) else {
                    return false;
                };
                return click(hwnd, POINT { x, y }, *right);
            }
            Adjust(i, n) => {
                if h.get(*i)
                    .and_then(|h| h.uia.as_ref())
                    .is_some_and(|u| u.adjust(*n))
                {
                    return true;
                }
                if let Some(handle) = h.get(*i)
                    && handle.perform(mss_mynav::Action::Focus)
                    && unsafe { GetForegroundWindow() } == hwnd
                {
                    key(if *n > 0. { "right" } else { "left" })
                }
            }
            _ => return false,
        }
        true
    }
}

// ITipInvocation is absent from the generated Win32 metadata. Its only
// method after IUnknown is Toggle(HWND), as in Xalia Interop/Win32.cs.
fn toggle_keyboard() -> bool {
    use windows::core::{GUID, HRESULT, IUnknown, IUnknown_Vtbl, Interface};
    #[repr(transparent)]
    #[derive(Clone)]
    struct Tip(IUnknown);
    #[repr(C)]
    struct Table {
        base: IUnknown_Vtbl,
        toggle: unsafe extern "system" fn(*mut std::ffi::c_void, HWND) -> HRESULT,
    }
    // SAFETY: repr(transparent) keeps the COM pointer and its reference counting.
    unsafe impl Interface for Tip {
        type Vtable = Table;
        const IID: GUID = GUID::from_u128(0x37c994e7_432b_4834_a2f7_dce1f13b834b);
    }
    let class = GUID::from_u128(0x4ce576fa_83dc_4f88_951c_9d0782b4e376);
    // SAFETY: the caller owns the initialized COM apartment and the interface
    // remains live for the duration of Toggle.
    unsafe {
        let Ok(tip) = CoCreateInstance::<_, Tip>(&class, None, CLSCTX_ALL) else {
            return false;
        };
        (tip.vtable().toggle)(tip.as_raw(), GetDesktopWindow()).is_ok()
    }
}
