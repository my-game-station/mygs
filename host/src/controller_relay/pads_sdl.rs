//! SDL3's gamepad subsystem behind `PadSource`: the only SDL calls of `pads`. No rules here.
use super::{
    OpenedPad, PadIdInfo, PadReading, PadSource, controller_type, dpad, guid_bus,
    joycon_pair_serial,
};
use anyhow::{Result, ensure};
use myinput::{ArrivalCapabilities, ControllerBattery, TouchContact};
use sdl3::sys::everything::*;
use std::ffi::CStr;

/// SDL3's gamepad subsystem as a `PadSource`. Main thread only.
pub struct SdlSource {
    handles: std::collections::HashMap<u32, *mut SDL_Gamepad>,
    _gamepad: sdl3::GamepadSubsystem,
    _sdl: sdl3::Sdl,
}
impl SdlSource {
    pub fn open() -> Result<Self> {
        Self::open_with(true)
    }
    /// Without SDL's HIDAPI drivers: pads are read through evdev only, so opening one sends
    /// it no output report (lights, player number) and no hidraw node is opened.
    pub fn open_evdev() -> Result<Self> {
        Self::open_with(false)
    }
    fn open_with(hidapi: bool) -> Result<Self> {
        // SAFETY: before SDL starts; all strings are NUL-terminated constants.
        unsafe {
            if !hidapi {
                SDL_SetHint(SDL_HINT_JOYSTICK_HIDAPI, c"0".as_ptr());
            }
            // A connected left and right Joy-Con play as one pad; a single
            // one is a small sideways pad of its own. SDL's defaults, pinned.
            // shortcut: any connected left and right pair is combined; two players holding one
            // Joy-Con each set SDL_JOYSTICK_HIDAPI_COMBINE_JOY_CONS=0 until MyGS offers a choice.
            SDL_SetHint(SDL_HINT_JOYSTICK_HIDAPI_COMBINE_JOY_CONS, c"1".as_ptr());
            SDL_SetHint(SDL_HINT_JOYSTICK_HIDAPI_VERTICAL_JOY_CONS, c"0".as_ptr());
        }
        let sdl = sdl3::init().map_err(anyhow::Error::msg)?;
        let gamepad = sdl.gamepad().map_err(anyhow::Error::msg)?;
        // No events: `poll` updates the pads itself, so nothing piles up without a window.
        // SAFETY: main thread, subsystem initialised above.
        unsafe {
            SDL_SetGamepadEventsEnabled(false);
            SDL_SetJoystickEventsEnabled(false);
        }
        Ok(Self {
            handles: Default::default(),
            _gamepad: gamepad,
            _sdl: sdl,
        })
    }
    fn handle(&self, id: u32) -> *mut SDL_Gamepad {
        self.handles
            .get(&id)
            .copied()
            .unwrap_or(std::ptr::null_mut())
    }
}
impl PadSource for SdlSource {
    fn update(&mut self) {
        // SAFETY: main thread; with events off SDL asks for this call.
        unsafe { SDL_UpdateGamepads() };
    }
    fn list(&mut self) -> Vec<(u32, PadIdInfo)> {
        // SDL3 notices hotplugged pads only while pumping events; a relay without a window
        // (the host's, a controllers-only join) would otherwise never see a late pad.
        // SAFETY: called on the thread that initialised SDL (and its window, if any).
        unsafe { SDL_PumpEvents() };
        let mut count = 0;
        // SAFETY: SDL returns an owned array of `count` ids, freed below.
        let ids = unsafe { SDL_GetGamepads(&mut count) };
        if ids.is_null() {
            return vec![];
        }
        // SAFETY: `count` ids at `ids`, then freed once.
        let found: Vec<_> = (0..count.max(0) as usize)
            .map(|i| unsafe { *ids.add(i) })
            .collect();
        unsafe { SDL_free(ids.cast()) };
        found
            .into_iter()
            .map(|id| {
                // SAFETY: an id SDL just listed; none of these open the device.
                let info = unsafe {
                    PadIdInfo {
                        vendor: SDL_GetGamepadVendorForID(id),
                        product: SDL_GetGamepadProductForID(id),
                        bus: guid_bus(&SDL_GetGamepadGUIDForID(id)),
                        path: text(SDL_GetGamepadPathForID(id)),
                    }
                };
                (id.0, info)
            })
            .collect()
    }
    fn open(&mut self, id: u32) -> Result<OpenedPad> {
        // SAFETY: an id SDL just listed; the handle is kept until `close` or drop.
        let handle = unsafe { SDL_OpenGamepad(SDL_JoystickID(id)) };
        ensure!(!handle.is_null(), "{}", sdl3::get_error());
        self.handles.insert(id, handle);
        // SAFETY: an open handle.
        let (vendor, product, kind, mut serial, pair) = unsafe {
            let product = SDL_GetGamepadProduct(handle);
            let sdl_type = SDL_GetRealGamepadType(handle);
            (
                SDL_GetGamepadVendor(handle),
                product,
                controller_type(sdl_type, product),
                text(SDL_GetGamepadSerial(handle)).filter(|s| !s.is_empty()),
                sdl_type == SDL_GAMEPAD_TYPE_NINTENDO_SWITCH_JOYCON_PAIR,
            )
        };
        if pair && serial.is_none() {
            serial = joycon_pair_serial(&joycon_halves());
        }
        Ok(OpenedPad {
            vendor,
            product,
            kind,
            serial,
            capabilities: capabilities(handle),
        })
    }
    fn connected(&self, id: u32) -> bool {
        let handle = self.handle(id);
        // SAFETY: an open handle.
        !handle.is_null() && unsafe { SDL_GamepadConnected(handle) }
    }
    fn close(&mut self, id: u32) {
        if let Some(handle) = self.handles.remove(&id) {
            // SAFETY: an open handle, closed once (removed above).
            unsafe { SDL_CloseGamepad(handle) };
        }
    }
    fn read(&mut self, id: u32, timestamp_ns: u64) -> PadReading {
        read(self.handle(id), timestamp_ns)
    }
    fn set_motion(&mut self, id: u32, on: bool) {
        let handle = self.handle(id);
        for sensor in [SDL_SENSOR_GYRO, SDL_SENSOR_ACCEL] {
            // SAFETY: an open handle.
            unsafe {
                if SDL_GamepadHasSensor(handle, sensor) {
                    SDL_SetGamepadSensorEnabled(handle, sensor, on);
                }
            }
        }
    }
    fn rumble(&mut self, id: u32, strong: u16, weak: u16, ms: u32) -> bool {
        // SAFETY: an open handle, main thread.
        unsafe { SDL_RumbleGamepad(self.handle(id), strong, weak, ms) }
    }
    fn trigger_rumble(&mut self, id: u32, left: u16, right: u16, ms: u32) -> bool {
        // SAFETY: an open handle, main thread.
        unsafe { SDL_RumbleGamepadTriggers(self.handle(id), left, right, ms) }
    }
    fn light(&mut self, id: u32, rgb: [u8; 3]) -> bool {
        // SAFETY: an open handle, main thread.
        unsafe { SDL_SetGamepadLED(self.handle(id), rgb[0], rgb[1], rgb[2]) }
    }
    fn player(&mut self, id: u32, index: i32) -> bool {
        // SAFETY: an open handle, main thread.
        unsafe { SDL_SetGamepadPlayerIndex(self.handle(id), index) }
    }
    fn effect(&mut self, id: u32, packet: &[u8]) -> bool {
        // SAFETY: an open handle, main thread; SDL copies the packet.
        unsafe {
            SDL_SendGamepadEffect(self.handle(id), packet.as_ptr().cast(), packet.len() as i32)
        }
    }
    fn error(&self) -> String {
        sdl3::get_error().to_string()
    }
}
impl Drop for SdlSource {
    fn drop(&mut self) {
        for (_, handle) in self.handles.drain() {
            // SAFETY: open handles, closed once, before the subsystem quits.
            unsafe { SDL_CloseGamepad(handle) };
        }
    }
}

/// The connected single Joy-Cons' HID serials (Bluetooth addresses) as `(product, serial)`.
fn joycon_halves() -> Vec<(u16, String)> {
    let mut halves = vec![];
    // SAFETY: SDL's own enumeration, walked read-only and freed once.
    unsafe {
        let list = SDL_hid_enumerate(0x057e, 0);
        let mut next = list;
        while let Some(info) = next.as_ref() {
            let mut serial = String::new();
            let mut c = info.serial_number;
            while !c.is_null() && *c != 0 {
                serial.extend(char::from_u32(*c));
                c = c.add(1);
            }
            halves.push((info.product_id, serial));
            next = info.next;
        }
        SDL_hid_free_enumeration(list);
    }
    halves
}
fn text(p: *const std::ffi::c_char) -> Option<String> {
    // SAFETY: SDL returns null or a NUL-terminated string it owns.
    (!p.is_null()).then(|| unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned())
}
const PADDLES: [SDL_GamepadButton; 4] = [
    SDL_GAMEPAD_BUTTON_RIGHT_PADDLE1,
    SDL_GAMEPAD_BUTTON_LEFT_PADDLE1,
    SDL_GAMEPAD_BUTTON_RIGHT_PADDLE2,
    SDL_GAMEPAD_BUTTON_LEFT_PADDLE2,
];
fn capabilities(handle: *mut SDL_Gamepad) -> ArrivalCapabilities {
    // SAFETY: an open handle; property names are SDL's constants.
    unsafe {
        let props = SDL_GetGamepadProperties(handle);
        let cap = |name| SDL_GetBooleanProperty(props, name, false);
        let power = SDL_GetGamepadPowerInfo(handle, std::ptr::null_mut());
        ArrivalCapabilities {
            motion: SDL_GamepadHasSensor(handle, SDL_SENSOR_GYRO),
            touchpad: SDL_GetNumGamepadTouchpads(handle) == 1,
            trackpads: if SDL_GetNumGamepadTouchpads(handle) == 2 {
                2
            } else {
                0
            },
            rumble: cap(SDL_PROP_GAMEPAD_CAP_RUMBLE_BOOLEAN),
            trigger_rumble: cap(SDL_PROP_GAMEPAD_CAP_TRIGGER_RUMBLE_BOOLEAN),
            lights: cap(SDL_PROP_GAMEPAD_CAP_RGB_LED_BOOLEAN),
            battery: !matches!(
                power,
                SDL_POWERSTATE_ERROR | SDL_POWERSTATE_UNKNOWN | SDL_POWERSTATE_NO_BATTERY
            ),
            paddles: PADDLES
                .iter()
                .filter(|&&b| SDL_GamepadHasButton(handle, b))
                .count() as u8,
        }
    }
}
/// Level and charging from SDL's power info; None without a battery or a known level.
fn battery(handle: *mut SDL_Gamepad) -> Option<ControllerBattery> {
    let mut percent = -1;
    // SAFETY: an open handle; SDL writes one int.
    let state = unsafe { SDL_GetGamepadPowerInfo(handle, &mut percent) };
    let charging = match state {
        SDL_POWERSTATE_ON_BATTERY => false,
        SDL_POWERSTATE_CHARGING | SDL_POWERSTATE_CHARGED => true,
        _ => return None,
    };
    if state == SDL_POWERSTATE_CHARGED && percent < 0 {
        percent = 100;
    }
    Some(ControllerBattery {
        percent: u8::try_from(percent).ok()?.min(100),
        charging,
    })
}
/// SDL's view of one pad. Sticks are i16 with +Y down, triggers 0..32767, gyro rad/s and
/// accelerometer m/s^2 in SDL's sensor frame, which for a DualSense is the report's frame.
fn read(handle: *mut SDL_Gamepad, timestamp_ns: u64) -> PadReading {
    // SAFETY: an open handle; output pointers are to locals of the sizes SDL writes.
    unsafe {
        let mut buttons = 0u32;
        for b in 0..SDL_GAMEPAD_BUTTON_COUNT.0 {
            if SDL_GetGamepadButton(handle, SDL_GamepadButton(b)) {
                buttons |= 1 << b;
            }
        }
        let axis = |a| f32::from(SDL_GetGamepadAxis(handle, a)) / 32767.;
        let sensor = |kind| {
            let mut v = [0f32; 3];
            (SDL_GamepadSensorEnabled(handle, kind)
                && SDL_GetGamepadSensorData(handle, kind, v.as_mut_ptr(), 3))
            .then_some(v)
        };
        let finger = |touchpad, finger, id| {
            let (mut down, mut x, mut y, mut pressure) = (false, 0., 0., 0.);
            (SDL_GetGamepadTouchpadFinger(
                handle,
                touchpad,
                finger,
                &mut down,
                &mut x,
                &mut y,
                &mut pressure,
            ) && down)
                .then_some(TouchContact { id, x, y, pressure })
        };
        let (mut touches, mut trackpads) = (vec![], vec![]);
        match SDL_GetNumGamepadTouchpads(handle) {
            // Steam Deck and the newer Steam Controller: one finger on each, left then right.
            // SDL 3.4 gives the original Steam Controller no touchpads.
            2 => trackpads.extend((0..2).filter_map(|pad| finger(pad, 0, pad as u8))),
            0 => {}
            _ => touches.extend(
                (0..SDL_GetNumGamepadTouchpadFingers(handle, 0).clamp(0, 2))
                    .filter_map(|f| finger(0, f, f as u8)),
            ),
        }
        PadReading {
            buttons,
            // shortcut: report stick contact once the supported SDL bindings expose it.
            right_stick_touched: false,
            sticks: [
                axis(SDL_GAMEPAD_AXIS_LEFTX),
                axis(SDL_GAMEPAD_AXIS_LEFTY),
                axis(SDL_GAMEPAD_AXIS_RIGHTX),
                axis(SDL_GAMEPAD_AXIS_RIGHTY),
            ],
            triggers: [
                axis(SDL_GAMEPAD_AXIS_LEFT_TRIGGER),
                axis(SDL_GAMEPAD_AXIS_RIGHT_TRIGGER),
            ],
            dpad: dpad(buttons),
            gyro: sensor(SDL_SENSOR_GYRO),
            accel: sensor(SDL_SENSOR_ACCEL),
            touches,
            trackpads,
            timestamp_ns,
            battery: battery(handle),
        }
    }
}
