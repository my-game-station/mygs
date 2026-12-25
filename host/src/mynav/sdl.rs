//! Resolve only the read side of SDL3. The guardian starts in the game's
//! loader environment, where SDL may be missing or incompatible.
use super::pads::{BUTTONS, State};
use crate::controller_relay::pads::PadReading;
use libloading::Library;
use sdl3::sys::everything::*;
use std::ffi::{c_char, c_void};

type Pad = *mut SDL_Gamepad;
pub(super) struct Pads {
    handles: Vec<(SDL_JoystickID, Pad)>,
    pump: unsafe extern "C" fn(),
    update: unsafe extern "C" fn(),
    list: unsafe extern "C" fn(*mut i32) -> *mut SDL_JoystickID,
    free: unsafe extern "C" fn(*mut c_void),
    open: unsafe extern "C" fn(SDL_JoystickID) -> Pad,
    close: unsafe extern "C" fn(Pad),
    connected: unsafe extern "C" fn(Pad) -> bool,
    button: unsafe extern "C" fn(Pad, SDL_GamepadButton) -> bool,
    axis: unsafe extern "C" fn(Pad, SDL_GamepadAxis) -> i16,
    quit: unsafe extern "C" fn(SDL_InitFlags),
    _library: Library,
}

impl Pads {
    pub fn open() -> anyhow::Result<Self> {
        // SAFETY: SDL3 ABI from sdl3-sys. Keep the library alive through
        // teardown and resolve all entry points before initialization.
        unsafe {
            let lib = Library::new("libSDL3.so.0")?;
            let hint: unsafe extern "C" fn(*const c_char, *const c_char) -> bool =
                *lib.get(b"SDL_SetHint")?;
            let init: unsafe extern "C" fn(SDL_InitFlags) -> bool =
                *lib.get(b"SDL_InitSubSystem")?;
            let game_events: unsafe extern "C" fn(bool) =
                *lib.get(b"SDL_SetGamepadEventsEnabled")?;
            let joy_events: unsafe extern "C" fn(bool) =
                *lib.get(b"SDL_SetJoystickEventsEnabled")?;
            let pads = Self {
                handles: Vec::new(),
                pump: *lib.get(b"SDL_PumpEvents")?,
                update: *lib.get(b"SDL_UpdateGamepads")?,
                list: *lib.get(b"SDL_GetGamepads")?,
                free: *lib.get(b"SDL_free")?,
                open: *lib.get(b"SDL_OpenGamepad")?,
                close: *lib.get(b"SDL_CloseGamepad")?,
                connected: *lib.get(b"SDL_GamepadConnected")?,
                button: *lib.get(b"SDL_GetGamepadButton")?,
                axis: *lib.get(b"SDL_GetGamepadAxis")?,
                quit: *lib.get(b"SDL_QuitSubSystem")?,
                _library: lib,
            };
            hint(SDL_HINT_JOYSTICK_HIDAPI, c"0".as_ptr());
            hint(SDL_HINT_JOYSTICK_HIDAPI_COMBINE_JOY_CONS, c"1".as_ptr());
            hint(SDL_HINT_JOYSTICK_HIDAPI_VERTICAL_JOY_CONS, c"0".as_ptr());
            anyhow::ensure!(init(SDL_INIT_GAMEPAD), "SDL gamepad initialization failed");
            game_events(false);
            joy_events(false);
            Ok(pads)
        }
    }

    pub fn sample(&mut self, scan: bool) -> Option<State> {
        // SAFETY: all calls stay on the opening thread. SDL owns the
        // handles until close and returns a counted, caller-freed id list.
        unsafe {
            if scan {
                (self.pump)();
                let mut count = 0;
                let ids = (self.list)(&mut count);
                if !ids.is_null() {
                    for i in 0..count {
                        let id = *ids.add(i as usize);
                        if !self.handles.iter().any(|p| p.0 == id) {
                            let pad = (self.open)(id);
                            if !pad.is_null() {
                                self.handles.push((id, pad));
                            }
                        }
                    }
                    (self.free)(ids.cast());
                }
            }
            (self.update)();
            let mut state = State::default();
            self.handles.retain(|&(_, pad)| {
                if !(self.connected)(pad) {
                    (self.close)(pad);
                    return false;
                }
                let axis = |i| f32::from((self.axis)(pad, SDL_GamepadAxis(i))) / 32767.;
                let mut buttons = 0;
                for i in 0..BUTTONS.len() {
                    if (self.button)(pad, SDL_GamepadButton(i as i32)) {
                        buttons |= 1 << i;
                    }
                }
                state.combine(PadReading {
                    buttons,
                    sticks: [axis(0), axis(1), axis(2), axis(3)],
                    triggers: [axis(4), axis(5)],
                    ..Default::default()
                });
                true
            });
            (!self.handles.is_empty()).then_some(state)
        }
    }
}
impl Drop for Pads {
    fn drop(&mut self) {
        // SAFETY: each open handle is closed once before unloading SDL.
        unsafe {
            for (_, pad) in self.handles.drain(..) {
                (self.close)(pad);
            }
            (self.quit)(SDL_INIT_GAMEPAD);
        }
    }
}
