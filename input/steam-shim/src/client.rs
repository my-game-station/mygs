//! The `ISteamClient` wrapper: our own object whose slots jump to the real
//! object's same slot with the real `this`, except the three that hand out
//! Steam Input. Valve's object and its vtable are never written to.
use crate::abi::{self, TABLE_SLOTS};
use crate::input::process;
use std::ffi::{CStr, c_char, c_void};
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;

/// Our object. The thunks read `real` at offset 8, so the layout is fixed.
#[repr(C)]
struct Client {
    vtable: *const usize,
    real: *mut c_void,
    generic: usize,
    controller: usize,
    input: usize,
    table: [usize; TABLE_SLOTS],
}

/// (real object, version, wrapper) for every object wrapped so far.
static WRAPPED: Mutex<Vec<(usize, u32, usize)>> = Mutex::new(Vec::new());
static UNKNOWN_VERSION: AtomicBool = AtomicBool::new(false);

/// Wraps `object` when `name` is an `ISteamClient` version we declare; every
/// other interface comes back unchanged.
pub(crate) fn wrap(name: &CStr, object: *mut c_void) -> *mut c_void {
    let Some(version) = number_after(name.to_bytes(), b"SteamClient") else {
        return object;
    };
    let Some(layout) = abi::layout(version) else {
        let message = format!("{} passed through unwrapped", name.to_string_lossy());
        crate::log_once(&UNKNOWN_VERSION, &message);
        return object;
    };
    let mut wrapped = WRAPPED.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(&(_, _, client)) = wrapped
        .iter()
        .find(|(real, v, _)| *real == object as usize && *v == version)
    {
        return client as *mut c_void;
    }
    let client = Box::leak(Box::new(Client {
        vtable: std::ptr::null(),
        real: object,
        generic: abi::GENERIC,
        controller: layout.controller,
        input: layout.input.unwrap_or(usize::MAX),
        table: THUNKS.map(|t| t as usize),
    }));
    let replace: [(Option<usize>, Wrapped); 3] = [
        (Some(abi::GENERIC), get_generic),
        (Some(layout.controller), get_controller),
        (layout.input, get_input),
    ];
    for (slot, f) in replace {
        if let Some(entry) = slot.and_then(|s| client.table.get_mut(s)) {
            *entry = f as usize;
        }
    }
    client.vtable = client.table.as_ptr();
    let client = client as *mut Client as *mut c_void;
    wrapped.push((object as usize, version, client as usize));
    client
}

/// `SteamInput006` with prefix `SteamInput` is 6; None when the prefix differs.
/// A name with the prefix but no number gives 0.
fn number_after(name: &[u8], prefix: &[u8]) -> Option<u32> {
    let rest = name.strip_prefix(prefix)?;
    Some(
        std::str::from_utf8(rest)
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(0),
    )
}

/// Our answer for `name`, or None when Valve's library answers it: another interface, or a
/// Steam Input version we do not declare (null from `process`).
fn input_answer(name: *const c_char) -> Option<*mut c_void> {
    if name.is_null() {
        return None;
    }
    let name = unsafe { CStr::from_ptr(name) }.to_bytes();
    let answer = if let Some(v) = number_after(name, b"SteamInput") {
        process().steam_input(v)
    } else {
        process().steam_controller(number_after(name, b"SteamController")?)
    };
    (!answer.is_null()).then_some(answer)
}

type Wrapped = unsafe extern "C" fn(*mut Client, i32, i32, *const c_char) -> *mut c_void;
type GetFn = unsafe extern "C" fn(*mut c_void, i32, i32, *const c_char) -> *mut c_void;

/// Calls the real object's `slot`.
unsafe fn real_get(
    this: *mut Client,
    slot: usize,
    user: i32,
    pipe: i32,
    name: *const c_char,
) -> *mut c_void {
    unsafe {
        let real = (*this).real;
        let vtable = *real.cast::<*const GetFn>();
        (*vtable.add(slot))(real, user, pipe, name)
    }
}

unsafe extern "C" fn get_generic(
    this: *mut Client,
    user: i32,
    pipe: i32,
    name: *const c_char,
) -> *mut c_void {
    match input_answer(name) {
        Some(answer) => answer,
        None => unsafe { real_get(this, (*this).generic, user, pipe, name) },
    }
}

unsafe extern "C" fn get_controller(
    this: *mut Client,
    user: i32,
    pipe: i32,
    name: *const c_char,
) -> *mut c_void {
    let answer = process().steam_controller(version_of(name, b"SteamController"));
    match answer.is_null() {
        false => answer,
        true => unsafe { real_get(this, (*this).controller, user, pipe, name) },
    }
}

unsafe extern "C" fn get_input(
    this: *mut Client,
    user: i32,
    pipe: i32,
    name: *const c_char,
) -> *mut c_void {
    let answer = process().steam_input(version_of(name, b"SteamInput"));
    match answer.is_null() {
        false => answer,
        true => unsafe { real_get(this, (*this).input, user, pipe, name) },
    }
}

fn version_of(name: *const c_char, prefix: &[u8]) -> u32 {
    if name.is_null() {
        return 0;
    }
    number_after(unsafe { CStr::from_ptr(name) }.to_bytes(), prefix).unwrap_or(0)
}

// Each thunk replaces `this` with the real object and jumps to the real
// vtable's same slot, leaving every other register and the stack untouched,
// so it forwards any signature (no ISteamClient method returns a struct in
// memory, which would move `this` to rsi).
macro_rules! thunks {
    ($($n:literal)*) => {
        const THUNKS: [unsafe extern "C" fn(); TABLE_SLOTS] = [$({
            #[unsafe(naked)]
            unsafe extern "C" fn thunk() {
                core::arch::naked_asm!(
                    "mov rdi, [rdi + 8]",
                    "mov r11, [rdi]",
                    "jmp qword ptr [r11 + {offset}]",
                    offset = const $n * 8,
                )
            }
            thunk
        }),*];
    };
}

thunks!(
    0 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20 21 22 23
    24 25 26 27 28 29 30 31 32 33 34 35 36 37 38 39 40 41 42 43 44 45 46 47
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_give_versions() {
        assert_eq!(number_after(b"SteamInput006", b"SteamInput"), Some(6));
        assert_eq!(number_after(b"SteamController008", b"SteamInput"), None);
        assert_eq!(number_after(b"SteamInputX", b"SteamInput"), Some(0));
        assert_eq!(number_after(b"SteamUser023", b"SteamController"), None);
    }

    #[test]
    fn real_offset_matches_the_thunks() {
        assert_eq!(std::mem::offset_of!(Client, real), 8);
    }
}
