//! Main-thread playback surface and window-scoped desktop input. No raw device reads.
mod dmabuf;
mod hdr;
mod input;
mod keys;
mod presenter;
mod remote_cursor;
use anyhow::{Context, Result, ensure};
pub use dmabuf::{DmabufNv12, DmabufPlane};
pub use hdr::HdrPresenter;
pub use input::{InputConfig, LocalInput, Shortcut, Snapshot, Touch, WindowEvent};
pub use keys::scancode_to_evdev;
pub use presenter::{AspectMode, MAX_RGBA_BYTES, Nv12, Presenter};
pub use remote_cursor::{CursorFrame, RemoteCursor};
use sdl3::{
    event::{Event, WindowEvent as SdlWindowEvent},
    mouse::{MouseButton, MouseWheelDirection},
};
/// When the playback window takes the keyboard from the desktop, so Alt+Tab and Super
/// reach the game (Wayland shortcuts inhibit or an X11 grab, both done by SDL).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SystemKeys {
    #[default]
    Off,
    Fullscreen,
    Always,
}
impl SystemKeys {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "off" => Some(Self::Off),
            "fullscreen" => Some(Self::Fullscreen),
            "always" => Some(Self::Always),
            _ => None,
        }
    }
}
/// Receiver choices for the playback window. The defaults are the behaviour before
/// these settings existed.
#[derive(Clone, Copy, Debug, Default)]
pub struct WindowOptions {
    pub input: InputConfig,
    pub system_keys: SystemKeys,
    /// 1-based screen number; `None` lets the desktop place the window.
    pub monitor: Option<u32>,
}
impl WindowOptions {
    /// Read `--quit-shortcut`, `--release-shortcut`, `--system-keys off|fullscreen|always`
    /// and `--monitor auto|1..16`; other arguments are ignored.
    pub fn parse(args: &[String]) -> Result<Self> {
        let value = |flag: &str| -> Result<Option<&str>> {
            let mut found = args.iter().enumerate().filter(|(_, arg)| *arg == flag);
            let Some((index, _)) = found.next() else {
                return Ok(None);
            };
            ensure!(found.next().is_none(), "duplicate {flag}");
            args.get(index + 1)
                .map(|value| Some(value.as_str()))
                .with_context(|| format!("{flag} requires a value"))
        };
        let mut options = Self::default();
        for (flag, target) in [
            ("--quit-shortcut", &mut options.input.quit),
            ("--release-shortcut", &mut options.input.release_capture),
        ] {
            if let Some(text) = value(flag)? {
                *target = Shortcut::parse(text)
                    .with_context(|| format!("{flag} must be like ctrl+alt+shift+q"))?;
            }
        }
        ensure!(
            options.input.quit != options.input.release_capture,
            "--quit-shortcut and --release-shortcut must differ"
        );
        if let Some(text) = value("--system-keys")? {
            options.system_keys = SystemKeys::parse(text)
                .context("--system-keys must be off, fullscreen or always")?;
        }
        options.monitor = match value("--monitor")? {
            None | Some("auto") => None,
            Some(text) => Some(
                text.parse()
                    .ok()
                    .filter(|n| (1..=16).contains(n))
                    .context("--monitor must be auto or 1..16")?,
            ),
        };
        Ok(options)
    }
}
/// SDL keeps reading controllers while no window of this
/// process has focus. Off by default; the caller still decides what an unfocused pad sends.
pub fn allow_background_pads() {
    sdl3::hint::set("SDL_JOYSTICK_ALLOW_BACKGROUND_EVENTS", "1");
}
static OPTIONS: std::sync::Mutex<Option<WindowOptions>> = std::sync::Mutex::new(None);
/// Options for playback windows this process creates from now on.
pub fn set_options(options: WindowOptions) {
    *OPTIONS.lock().unwrap_or_else(|e| e.into_inner()) = Some(options);
}
fn options() -> WindowOptions {
    OPTIONS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .unwrap_or_default()
}
/// Current native display size and available fullscreen mode sizes for a standalone player:
/// on screen `monitor` (1-based) when it exists, else the one at `origin`, else the primary.
pub fn desktop_modes(
    origin: Option<[i32; 2]>,
    monitor: Option<u32>,
) -> Option<([u32; 2], Vec<[u32; 2]>)> {
    let sdl = sdl3::init().ok()?;
    let video = sdl.video().ok()?;
    let display = monitor
        .and_then(|n| {
            video
                .displays()
                .ok()?
                .into_iter()
                .nth(n.checked_sub(1)? as usize)
        })
        .or_else(|| {
            origin.and_then(|[x, y]| {
                video.displays().ok()?.into_iter().find(|display| {
                    display
                        .get_bounds()
                        .is_ok_and(|bounds| bounds.contains_point((x, y)))
                })
            })
        })
        .or_else(|| video.get_primary_display().ok())?;
    // SDL's Wayland modes report logical dimensions and the buffer pixel density.
    let dimensions = |mode: sdl3::video::DisplayMode| {
        [mode.w, mode.h].map(|n| (n as f32 * mode.pixel_density).round() as u32)
    };
    let current = dimensions(display.get_mode().ok()?);
    let mut modes: Vec<_> = display
        .get_fullscreen_modes()
        .unwrap_or_default()
        .into_iter()
        .map(dimensions)
        .collect();
    modes.push(current);
    Some((current, modes))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Backend {
    X11,
    Wayland,
}
/// Cloneable main-thread lease. Retaining it keeps the SDL surface/display context
/// alive; the player must stop its pipeline before dropping the final lease.
/// ```compile_fail
/// fn require_send<T:Send>(){}
/// require_send::<mss_window::SurfaceLease>();
/// ```
#[derive(Clone)]
pub struct SurfaceLease {
    window: sdl3::video::Window,
    backend: Backend,
}
impl SurfaceLease {
    /// Verify the current Wayland output accepts a PQ ten-bit swapchain.
    pub fn probe_hdr10(&self) -> Result<()> {
        self.create_hdr_presenter(false).map(drop)
    }

    pub fn create_hdr_presenter(&self, vsync: bool) -> Result<HdrPresenter> {
        ensure!(
            self.backend == Backend::Wayland,
            "HDR playback requires Wayland"
        );
        HdrPresenter::new(self.window.clone(), vsync)
    }

    /// The refresh rate of the display the window is on, in millihertz, if SDL knows it.
    pub fn refresh_millihz(&self) -> Option<u32> {
        let mode = self.window.get_display().ok()?.get_mode().ok()?;
        (mode.refresh_rate > 0.0).then(|| (mode.refresh_rate * 1000.0).round() as u32)
    }

    pub fn create_presenter(&self) -> Result<Presenter> {
        Presenter::new(self.window.clone(), false)
    }
    /// A presenter on a GL renderer when there is one: the kind that can show a
    /// decoder's dmabuf frames without copying them.
    pub fn create_gl_presenter(&self) -> Result<Presenter> {
        Presenter::new(self.window.clone(), true)
    }

    pub fn backend(&self) -> Backend {
        self.backend
    }

    /// Fails early when SDL has no native surface and display for this window.
    fn check_native_surface(&self) -> Result<()> {
        // SAFETY: this lease owns a live SDL Window Rc and is !Send; all calls remain
        // on its creating thread. Read-only native properties do not transfer ownership.
        unsafe {
            let properties = sdl3::sys::video::SDL_GetWindowProperties(self.window.raw());
            let (display, surface) = match self.backend {
                Backend::Wayland => (
                    sdl3::sys::properties::SDL_GetPointerProperty(
                        properties,
                        c"SDL.window.wayland.display".as_ptr(),
                        std::ptr::null_mut(),
                    ) as usize,
                    sdl3::sys::properties::SDL_GetPointerProperty(
                        properties,
                        c"SDL.window.wayland.surface".as_ptr(),
                        std::ptr::null_mut(),
                    ) as usize,
                ),
                Backend::X11 => (
                    sdl3::sys::properties::SDL_GetPointerProperty(
                        properties,
                        c"SDL.window.x11.display".as_ptr(),
                        std::ptr::null_mut(),
                    ) as usize,
                    usize::try_from(sdl3::sys::properties::SDL_GetNumberProperty(
                        properties,
                        c"SDL.window.x11.window".as_ptr(),
                        0,
                    ))?,
                ),
            };
            ensure!(
                display != 0 && surface != 0,
                "SDL native surface/display unavailable"
            );
            Ok(())
        }
    }
}
pub struct Window {
    _sdl: sdl3::Sdl,
    video: sdl3::VideoSubsystem,
    window: sdl3::video::Window,
    pump: sdl3::EventPump,
    input: input::InputState,
    pending: Vec<WindowEvent>,
    motion_remainder: [f32; 2],
    wheel_remainder: [f32; 2],
    system_keys: SystemKeys,
    keyboard_grabbed: bool,
    /// Scroll under 1/120 notch, carried to the next wheel event.
    wheel_fine_remainder: [f32; 2],
    /// The picture size and how it fills the window, for absolute positions.
    picture: Option<(u32, u32)>,
    aspect: AspectMode,
}
impl Window {
    pub fn new(title: &str, width: u32, height: u32) -> Result<Self> {
        Self::with_config(title, width, height, InputConfig::default())
    }
    /// Create the playback surface in desktop fullscreen without changing display mode.
    /// Fullscreen captures desktop input when this window gains focus; windowed mode
    /// waits for an activating click. Releasing capture lasts until a click or refocus.
    /// Uses the options from `set_options`.
    pub fn with_fullscreen(title: &str, width: u32, height: u32, fullscreen: bool) -> Result<Self> {
        Self::build(title, width, height, options(), fullscreen)
    }
    pub fn with_config(title: &str, width: u32, height: u32, config: InputConfig) -> Result<Self> {
        let options = WindowOptions {
            input: config,
            ..Default::default()
        };
        Self::build(title, width, height, options, false)
    }
    fn build(
        title: &str,
        width: u32,
        height: u32,
        options: WindowOptions,
        fullscreen: bool,
    ) -> Result<Self> {
        ensure!(
            !title.is_empty()
                && title.len() <= 128
                && (64..=16384).contains(&width)
                && (64..=16384).contains(&height),
            "invalid playback window dimensions/title"
        );
        sdl3::hint::set("SDL_MOUSE_TOUCH_EVENTS", "0");
        sdl3::hint::set("SDL_TOUCH_MOUSE_EVENTS", "0");
        if options.system_keys != SystemKeys::Off {
            // Alt+Tab goes to the game instead of minimizing the grabbed window.
            sdl3::hint::set("SDL_ALLOW_ALT_TAB_WHILE_GRABBED", "0");
        }
        let sdl = sdl3::init().map_err(anyhow::Error::msg)?;
        let video = sdl.video().map_err(anyhow::Error::msg)?;
        let mut builder = video.window(title, width, height);
        builder.resizable().high_pixel_density();
        // Centred on the chosen screen; fullscreen then fills that screen. A screen that is
        // gone leaves placement to the desktop.
        if let Some(bounds) = options.monitor.and_then(|n| {
            video
                .displays()
                .ok()?
                .into_iter()
                .nth(n.checked_sub(1)? as usize)?
                .get_bounds()
                .ok()
        }) {
            builder.position(
                bounds.x() + (bounds.width() as i32 - width as i32).max(0) / 2,
                bounds.y() + (bounds.height() as i32 - height as i32).max(0) / 2,
            );
        }
        if fullscreen {
            builder.fullscreen();
        }
        let window = builder.build()?;
        let pump = sdl.event_pump().map_err(anyhow::Error::msg)?;
        let focused = window.has_input_focus();
        let mut window = Self {
            _sdl: sdl,
            video,
            window,
            pump,
            input: input::InputState::new(options.input, fullscreen),
            pending: vec![],
            motion_remainder: [0.; 2],
            wheel_remainder: [0.; 2],
            system_keys: options.system_keys,
            keyboard_grabbed: false,
            wheel_fine_remainder: [0.; 2],
            picture: None,
            aspect: AspectMode::Fit,
        };
        // Focus may already be ready at creation or arrive in a later SDL event.
        // Both paths use apply so logical capture and SDL relative mode stay in sync.
        let events = window.apply(LocalInput::Focus(focused))?;
        window.pending.extend(events);
        Ok(window)
    }
    /// Also available on SDL's dummy driver for hardware-free presentation tests.
    pub fn create_presenter(&self) -> Result<Presenter> {
        Presenter::new(self.window.clone(), false)
    }
    pub fn id(&self) -> u32 {
        self.window.id()
    }
    pub fn is_focused(&self) -> bool {
        self.input.is_focused()
    }
    pub fn is_captured(&self) -> bool {
        self.input.is_captured()
    }
    /// The local clipboard text, if there is any.
    pub fn clipboard_text(&self) -> Option<String> {
        let clipboard = self.video.clipboard();
        clipboard
            .has_clipboard_text()
            .then(|| clipboard.clipboard_text().ok())
            .flatten()
    }
    pub fn surface_lease(&self) -> Result<SurfaceLease> {
        let backend = match self.video.current_video_driver() {
            "x11" => Backend::X11,
            "wayland" => Backend::Wayland,
            _ => anyhow::bail!("native playback embedding requires X11 or Wayland"),
        };
        let lease = SurfaceLease {
            window: self.window.clone(),
            backend,
        };
        lease.check_native_surface()?;
        Ok(lease)
    }
    /// The host takes an absolute pointer (it lists `input-v2`): Ctrl+Alt+Shift+A toggles
    /// absolute mode. `picture` and `aspect` place the pointer on the picture as presented.
    pub fn allow_absolute(&mut self, picture: Option<(u32, u32)>, aspect: AspectMode) {
        self.input.set_absolute_allowed(true);
        self.picture = picture.filter(|&(w, h)| w > 0 && h > 0);
        self.aspect = aspect;
    }
    pub fn is_absolute(&self) -> bool {
        self.input.is_absolute()
    }
    /// A touch, 0..1 over the window, as a position on the picture.
    fn touch_position(&self, x: f32, y: f32) -> [f32; 2] {
        let size = self.window.size();
        let point = (x * size.0 as f32, y * size.1 as f32);
        absolute_position(point, size, self.picture, self.aspect)
    }
    fn apply(&mut self, input: LocalInput) -> Result<Vec<WindowEvent>> {
        let mut events = self.input.feed(input);
        let mut capture_failed = false;
        for event in &events {
            match event {
                WindowEvent::CaptureChanged(_)
                | WindowEvent::PointerLock(_)
                | WindowEvent::AbsoluteChanged(_) => {
                    self.motion_remainder = [0.; 2];
                    self.wheel_remainder = [0.; 2];
                    self.wheel_fine_remainder = [0.; 2];
                    // Absolute mode leaves the system pointer free to leave the window.
                    let relative = self.input.is_captured()
                        && self.input.is_pointer_locked()
                        && !self.input.is_absolute();
                    // SAFETY: live main-thread SDL Window. Relative mode is scoped to this
                    // window; no physical keyboard or global evdev device is grabbed.
                    let success = unsafe {
                        sdl3::sys::mouse::SDL_SetWindowRelativeMouseMode(
                            self.window.raw(),
                            relative,
                        )
                    };
                    if relative && !success {
                        capture_failed = true;
                    }
                }
                WindowEvent::ToggleFullscreen => {
                    let fullscreen =
                        self.window.fullscreen_state() == sdl3::video::FullscreenType::Off;
                    if let Err(cause) = self.window.set_fullscreen(fullscreen) {
                        eprintln!("fullscreen toggle failed: {cause}");
                    }
                }
                WindowEvent::Minimize => {
                    // Focus loss follows from SDL and releases capture.
                    self.window.minimize();
                }
                _ => {}
            }
        }
        if capture_failed {
            // SAFETY: best-effort rollback on the same live main-thread window.
            let _ = unsafe {
                sdl3::sys::mouse::SDL_SetWindowRelativeMouseMode(self.window.raw(), false)
            };
            events.extend(self.input.feed(LocalInput::Capture(false)));
            anyhow::bail!("relative mouse capture unavailable: {}", sdl3::get_error());
        }
        self.sync_keyboard_grab();
        Ok(events)
    }
    /// Fullscreen changes land asynchronously, so this also runs after every poll.
    fn sync_keyboard_grab(&mut self) {
        let wanted = self.input.is_captured()
            && match self.system_keys {
                SystemKeys::Off => false,
                SystemKeys::Always => true,
                SystemKeys::Fullscreen => {
                    self.window.fullscreen_state() != sdl3::video::FullscreenType::Off
                }
            };
        if wanted != self.keyboard_grabbed {
            self.window.set_keyboard_grab(wanted);
            self.keyboard_grabbed = wanted;
        }
    }
    pub fn capture_input(&mut self) -> Result<()> {
        ensure!(
            self.is_focused(),
            "cannot capture an unfocused playback window"
        );
        let events = self.apply(LocalInput::Capture(true))?;
        self.pending.extend(events);
        Ok(())
    }
    pub fn release_input(&mut self) -> Result<()> {
        let events = self.apply(LocalInput::Capture(false))?;
        self.pending.extend(events);
        Ok(())
    }
    fn sync_modifiers(&mut self, modifiers: sdl3::keyboard::Mod) {
        use sdl3::keyboard::Mod;
        self.input.sync_local_modifiers(
            modifiers.intersects(Mod::LCTRLMOD | Mod::RCTRLMOD),
            modifiers.intersects(Mod::LALTMOD | Mod::RALTMOD),
            modifiers.intersects(Mod::LSHIFTMOD | Mod::RSHIFTMOD),
        );
    }
    pub fn poll(&mut self) -> Result<Vec<WindowEvent>> {
        let mut output = std::mem::take(&mut self.pending);
        let own = self.window.id();
        let events: Vec<_> = self.pump.poll_iter().take(4096).collect();
        for event in events {
            let local = match event {
                Event::Quit { .. } => {
                    output.extend(self.apply(LocalInput::Focus(false))?);
                    output.push(WindowEvent::Quit);
                    None
                }
                Event::Window {
                    window_id,
                    win_event,
                    ..
                } if window_id == own => match win_event {
                    SdlWindowEvent::FocusGained => Some(LocalInput::Focus(true)),
                    SdlWindowEvent::FocusLost
                    | SdlWindowEvent::Hidden
                    | SdlWindowEvent::Minimized => Some(LocalInput::Focus(false)),
                    SdlWindowEvent::CloseRequested => {
                        output.extend(self.apply(LocalInput::Focus(false))?);
                        output.push(WindowEvent::Quit);
                        None
                    }
                    SdlWindowEvent::Resized(_, _) | SdlWindowEvent::PixelSizeChanged(_, _) => {
                        let (width, height) = self.window.size();
                        let (pixel_width, pixel_height) = self.window.size_in_pixels();
                        output.push(WindowEvent::Resize {
                            width,
                            height,
                            pixel_width,
                            pixel_height,
                        });
                        None
                    }
                    _ => None,
                },
                Event::KeyDown {
                    window_id,
                    scancode: Some(scan),
                    repeat,
                    keymod,
                    ..
                } if window_id == own => {
                    self.sync_modifiers(keymod);
                    Some(LocalInput::Key {
                        scancode: scan as u32,
                        down: true,
                        repeat,
                    })
                }
                Event::KeyUp {
                    window_id,
                    scancode: Some(scan),
                    keymod,
                    ..
                } if window_id == own => {
                    self.sync_modifiers(keymod);
                    Some(LocalInput::Key {
                        scancode: scan as u32,
                        down: false,
                        repeat: false,
                    })
                }
                Event::MouseMotion {
                    window_id, x, y, ..
                } if window_id == own
                    && self.is_focused()
                    && self.is_captured()
                    && self.is_absolute() =>
                {
                    let [x, y] =
                        absolute_position((x, y), self.window.size(), self.picture, self.aspect);
                    Some(LocalInput::Pointer { x, y })
                }
                Event::MouseMotion {
                    window_id,
                    xrel,
                    yrel,
                    ..
                } if window_id == own && self.is_focused() && self.is_captured() => {
                    let values = [xrel, yrel];
                    let mut delta = [0; 2];
                    for i in 0..2 {
                        if values[i].is_finite() {
                            self.motion_remainder[i] =
                                (self.motion_remainder[i] + values[i]).clamp(-32767., 32767.);
                            delta[i] = self.motion_remainder[i].trunc() as i32;
                            self.motion_remainder[i] -= delta[i] as f32;
                        }
                    }
                    Some(LocalInput::Motion {
                        dx: delta[0],
                        dy: delta[1],
                    })
                }
                Event::MouseButtonDown {
                    window_id,
                    mouse_btn,
                    ..
                } if window_id == own => {
                    mouse_button(mouse_btn).map(|button| LocalInput::Button { button, down: true })
                }
                Event::MouseButtonUp {
                    window_id,
                    mouse_btn,
                    ..
                } if window_id == own => mouse_button(mouse_btn).map(|button| LocalInput::Button {
                    button,
                    down: false,
                }),
                Event::MouseWheel {
                    window_id,
                    x,
                    y,
                    direction,
                    ..
                } if window_id == own && self.is_focused() && self.is_captured() => {
                    let sign = if direction == MouseWheelDirection::Flipped {
                        -1.
                    } else {
                        1.
                    };
                    let mut delta = [0; 2];
                    let mut fine = [0; 2];
                    for (i, value) in [x, y].into_iter().enumerate() {
                        if value.is_finite() {
                            self.wheel_remainder[i] =
                                (self.wheel_remainder[i] + value * sign).clamp(-32767., 32767.);
                            delta[i] = self.wheel_remainder[i].trunc() as i32;
                            self.wheel_remainder[i] -= delta[i] as f32;
                            fine[i] = hi_res_step(&mut self.wheel_fine_remainder[i], value * sign);
                        }
                    }
                    Some(LocalInput::Scroll {
                        x: delta[0],
                        y: delta[1],
                        fine,
                    })
                }
                Event::FingerDown {
                    window_id,
                    touch_id,
                    finger_id,
                    x,
                    y,
                    pressure,
                    ..
                } if window_id == own => {
                    let [x, y] = self.touch_position(x, y);
                    Some(LocalInput::Finger {
                        device: touch_id,
                        id: finger_id,
                        x,
                        y,
                        pressure,
                        begin: true,
                        up: false,
                    })
                }
                Event::FingerMotion {
                    window_id,
                    touch_id,
                    finger_id,
                    x,
                    y,
                    pressure,
                    ..
                } if window_id == own => {
                    let [x, y] = self.touch_position(x, y);
                    Some(LocalInput::Finger {
                        device: touch_id,
                        id: finger_id,
                        x,
                        y,
                        pressure,
                        begin: false,
                        up: false,
                    })
                }
                Event::FingerUp {
                    window_id,
                    touch_id,
                    finger_id,
                    x,
                    y,
                    pressure,
                    ..
                }
                | Event::FingerCanceled {
                    window_id,
                    touch_id,
                    finger_id,
                    x,
                    y,
                    pressure,
                    ..
                } if window_id == own => {
                    let [x, y] = self.touch_position(x, y);
                    Some(LocalInput::Finger {
                        device: touch_id,
                        id: finger_id,
                        x,
                        y,
                        pressure,
                        begin: false,
                        up: true,
                    })
                }
                _ => None,
            };
            if let Some(local) = local {
                output.extend(self.apply(local)?);
            }
        }
        self.sync_keyboard_grab();
        output.push(WindowEvent::Snapshot(self.input.take_snapshot()));
        Ok(output)
    }
}
impl Drop for Window {
    fn drop(&mut self) {
        let _ = self.release_input();
    }
}
/// Whole 1/120 notch units of `notches`, the rest carried in `remainder`.
fn hi_res_step(remainder: &mut f32, notches: f32) -> i32 {
    *remainder = (*remainder + notches * 120.).clamp(-32767. * 120., 32767. * 120.);
    let whole = remainder.trunc();
    *remainder -= whole;
    whole as i32
}
/// A window point as a 0..1 position on the picture as `aspect` presents it; the whole
/// window without a picture size. Points outside the picture clamp to its edge.
pub fn absolute_position(
    point: (f32, f32),
    window: (u32, u32),
    picture: Option<(u32, u32)>,
    aspect: AspectMode,
) -> [f32; 2] {
    let window = (window.0.max(1), window.1.max(1));
    let (src, dst) = match picture {
        Some(picture) => presenter::aspect_rects(picture, window, aspect),
        None => presenter::aspect_rects(window, window, AspectMode::Stretch),
    };
    let size = picture.unwrap_or(window);
    let axis = |p: f32, d0: f32, dw: f32, s0: f32, sw: f32, total: u32| {
        let on_source = s0 + (p - d0) / dw.max(f32::EPSILON) * sw;
        let v = on_source / total as f32;
        if v.is_finite() { v.clamp(0., 1.) } else { 0. }
    };
    [
        axis(point.0, dst.x, dst.w, src.x, src.w, size.0),
        axis(point.1, dst.y, dst.h, src.y, src.h, size.1),
    ]
}
fn mouse_button(button: MouseButton) -> Option<u8> {
    match button {
        MouseButton::Left => Some(0),
        MouseButton::Right => Some(1),
        MouseButton::Middle => Some(2),
        MouseButton::X1 => Some(3),
        MouseButton::X2 => Some(4),
        _ => None,
    }
}

#[cfg(test)]
mod pointer_tests {
    use super::*;
    #[test]
    fn absolute_positions_follow_the_presented_picture() {
        let close =
            |a: [f32; 2], b: [f32; 2]| (a[0] - b[0]).abs() < 1e-4 && (a[1] - b[1]).abs() < 1e-4;
        // 16:9 picture fit into a 4:3 window: bars above and below.
        let fit = |p| absolute_position(p, (800, 600), Some((1920, 1080)), AspectMode::Fit);
        assert!(close(fit((400., 300.)), [0.5, 0.5]));
        assert!(close(fit((0., 75.)), [0., 0.]));
        assert!(close(fit((800., 525.)), [1., 1.]));
        // In the bar the pointer stays on the picture's edge.
        assert!(close(fit((200., 10.)), [0.25, 0.]));
        // Fill crops the sides: the window's left edge is past the picture's left edge.
        let fill = absolute_position((0., 300.), (800, 600), Some((1920, 1080)), AspectMode::Fill);
        assert!(close(fill, [0.125, 0.5]), "{fill:?}");
        // Stretch and an unknown picture use the whole window.
        let stretch = absolute_position(
            (200., 450.),
            (800, 600),
            Some((1920, 1080)),
            AspectMode::Stretch,
        );
        assert!(close(stretch, [0.25, 0.75]));
        assert!(close(
            absolute_position((200., 450.), (800, 600), None, AspectMode::Fit),
            [0.25, 0.75]
        ));
    }
    #[test]
    fn hi_res_steps_carry_the_part_under_a_unit() {
        let mut rest = 0.;
        let steps: Vec<i32> = [0.004, 0.004, 0.5, -1.]
            .into_iter()
            .map(|n| hi_res_step(&mut rest, n))
            .collect();
        // 0.48 and 0.48 units, then 60.96, then -120: nothing lost.
        assert_eq!(steps, vec![0, 0, 60, -119]);
    }
}

#[cfg(test)]
mod window_mode_tests {
    use super::*;
    use sdl3::keyboard::{Mod, Scancode};

    fn focus_event(window_id: u32, focused: bool) -> Event {
        Event::Window {
            timestamp: 0,
            window_id,
            win_event: if focused {
                SdlWindowEvent::FocusGained
            } else {
                SdlWindowEvent::FocusLost
            },
        }
    }

    fn key_event(window_id: u32, scancode: Scancode, keymod: Mod) -> Event {
        Event::KeyDown {
            timestamp: 0,
            window_id,
            keycode: Some(sdl3::keyboard::Keycode::A),
            scancode: Some(scancode),
            keymod,
            repeat: false,
            which: 0,
            raw: 0,
        }
    }

    fn left_click_event(window_id: u32) -> Event {
        Event::MouseButtonDown {
            timestamp: 0,
            window_id,
            which: 0,
            mouse_btn: MouseButton::Left,
            clicks: 1,
            x: 10.,
            y: 10.,
        }
    }

    fn snapshot(events: &[WindowEvent]) -> &Snapshot {
        events
            .iter()
            .rev()
            .find_map(|event| match event {
                WindowEvent::Snapshot(snapshot) => Some(snapshot),
                _ => None,
            })
            .unwrap()
    }

    #[test]
    fn fullscreen_and_windowed_surfaces_on_dummy_driver() -> Result<()> {
        if std::env::var_os("MYGS_WINDOW_MODE_TEST_CHILD").is_none() {
            let output = std::process::Command::new(std::env::current_exe()?)
                .args([
                    "--exact",
                    "window_mode_tests::fullscreen_and_windowed_surfaces_on_dummy_driver",
                    "--nocapture",
                ])
                .env("MYGS_WINDOW_MODE_TEST_CHILD", "1")
                .env("SDL_VIDEODRIVER", "dummy")
                .output()?;
            ensure!(
                output.status.success(),
                "dummy window test failed: {}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            return Ok(());
        }
        ensure!(
            std::env::var("SDL_VIDEODRIVER").as_deref() == Ok("dummy"),
            "fixture requires dummy video"
        );
        set_options(WindowOptions {
            system_keys: SystemKeys::Fullscreen,
            monitor: Some(1),
            ..Default::default()
        });
        for fullscreen in [true, false] {
            let mut window =
                Window::with_fullscreen("Playback mode fixture", 320, 180, fullscreen)?;
            assert_eq!(
                window.window.fullscreen_state() != sdl3::video::FullscreenType::Off,
                fullscreen
            );
            let mut presenter = window.create_presenter()?;
            presenter.present_rgba(&vec![255; 32 * 16 * 4], 32, 16, 32 * 4)?;
            let queue = window._sdl.event().map_err(anyhow::Error::msg)?;
            let id = window.id();
            window.poll()?;
            queue.push_event(focus_event(id, false))?;
            queue.push_event(focus_event(id + 1, true))?;
            window.poll()?;
            assert!(!window.is_captured(), "foreign-window focus captured input");
            queue.push_event(focus_event(id, true))?;
            window.poll()?;
            assert_eq!(
                window.is_captured(),
                fullscreen,
                "fullscreen input must capture once its window gains focus"
            );
            if !fullscreen {
                queue.push_event(key_event(id, Scancode::A, Mod::empty()))?;
                assert_eq!(snapshot(&window.poll()?), &Snapshot::default());
                queue.push_event(left_click_event(id))?;
                assert_eq!(snapshot(&window.poll()?), &Snapshot::default());
                assert!(window.is_captured());
            }
            // The capture state must also reach SDL's actual relative mouse mode.
            assert!(unsafe {
                sdl3::sys::mouse::SDL_GetWindowRelativeMouseMode(window.window.raw())
            });
            queue.push_event(key_event(id, Scancode::A, Mod::empty()))?;
            queue.push_event(key_event(id + 1, Scancode::B, Mod::empty()))?;
            queue.push_event(left_click_event(id))?;
            queue.push_event(Event::MouseMotion {
                timestamp: 0,
                window_id: id,
                which: 0,
                mousestate: sdl3::mouse::MouseState::from_sdl_state(0),
                x: 10.,
                y: 10.,
                xrel: 7.,
                yrel: -4.,
            })?;
            let events = window.poll()?;
            assert_eq!(snapshot(&events).keyboard_keys, vec![30]);
            assert_eq!(snapshot(&events).mouse_delta, [7, -4]);
            assert_eq!(snapshot(&events).mouse_buttons, 1);
            // A touch lands on the picture, not on the window: a square one has side bars.
            window.allow_absolute(Some((160, 160)), AspectMode::Fit);
            let (width, height) = window.window.size();
            // SAFETY: a zeroed SDL event is plain data; its type and fields are set here.
            let pushed = unsafe {
                let mut touch: sdl3::sys::events::SDL_Event = std::mem::zeroed();
                touch.tfinger.r#type = sdl3::sys::events::SDL_EVENT_FINGER_DOWN;
                touch.tfinger.touchID = sdl3::sys::touch::SDL_TouchID(1);
                touch.tfinger.fingerID = sdl3::sys::touch::SDL_FingerID(1);
                touch.tfinger.windowID = sdl3::sys::video::SDL_WindowID(id);
                (touch.tfinger.x, touch.tfinger.y) = (0.4, 0.25);
                sdl3::sys::events::SDL_PushEvent(&mut touch)
            };
            assert!(pushed);
            let events = window.poll()?;
            let touches = &snapshot(&events).touches;
            let (width, height) = (width as f32, height as f32);
            let expected = (0.4 * width - (width - height) / 2.) / height;
            assert!((touches[0].x - expected).abs() < 1e-3, "{touches:?}");
            assert!((touches[0].y - 0.25).abs() < 1e-3, "{touches:?}");
            window.allow_absolute(None, AspectMode::Fit);

            queue.push_event(key_event(
                id,
                Scancode::Z,
                Mod::LCTRLMOD | Mod::LALTMOD | Mod::LSHIFTMOD,
            ))?;
            assert_eq!(snapshot(&window.poll()?), &Snapshot::default());
            assert!(!window.is_captured());
            assert!(!unsafe {
                sdl3::sys::mouse::SDL_GetWindowRelativeMouseMode(window.window.raw())
            });
            // Neither polling nor duplicate focus notifications may undo an explicit release.
            window.poll()?;
            queue.push_event(focus_event(id, true))?;
            queue.push_event(key_event(id, Scancode::B, Mod::empty()))?;
            assert_eq!(snapshot(&window.poll()?), &Snapshot::default());
            assert!(!window.is_captured());
            queue.push_event(left_click_event(id))?;
            assert_eq!(snapshot(&window.poll()?), &Snapshot::default());
            assert!(window.is_captured());

            queue.push_event(key_event(id, Scancode::A, Mod::empty()))?;
            queue.push_event(focus_event(id, false))?;
            queue.push_event(key_event(id, Scancode::B, Mod::empty()))?;
            let events = window.poll()?;
            assert!(events.contains(&WindowEvent::FocusLost));
            assert_eq!(snapshot(&events), &Snapshot::default());
            assert!(!window.is_captured());
            queue.push_event(focus_event(id, true))?;
            window.poll()?;
            assert_eq!(window.is_captured(), fullscreen);
            assert_eq!(window.window.keyboard_grab(), fullscreen);
            let chord = |scancode| -> Result<()> {
                let mods = Mod::LCTRLMOD | Mod::LALTMOD | Mod::LSHIFTMOD;
                queue.push_event(key_event(id, scancode, mods))?;
                queue.push_event(Event::KeyUp {
                    timestamp: 0,
                    window_id: id,
                    keycode: Some(sdl3::keyboard::Keycode::A),
                    scancode: Some(scancode),
                    keymod: mods,
                    repeat: false,
                    which: 0,
                    raw: 0,
                })?;
                Ok(())
            };
            let relative = |window: &Window| unsafe {
                sdl3::sys::mouse::SDL_GetWindowRelativeMouseMode(window.window.raw())
            };
            if fullscreen {
                chord(Scancode::C)?;
                assert_eq!(snapshot(&window.poll()?), &Snapshot::default());
                assert!(window.is_captured() && !relative(&window));
                chord(Scancode::C)?;
                window.poll()?;
                assert!(window.is_captured() && relative(&window));
            }
            chord(Scancode::F)?;
            window.poll()?;
            assert_eq!(
                window.window.fullscreen_state() != sdl3::video::FullscreenType::Off,
                !fullscreen,
                "the chord toggles fullscreen"
            );
            assert!(
                !window.window.keyboard_grab(),
                "grab needs capture and fullscreen"
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod window_options_tests {
    use super::*;
    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }
    #[test]
    fn no_flags_keep_todays_window() {
        let options = WindowOptions::parse(&args(&["--play", "--windowed"])).unwrap();
        assert_eq!(options.system_keys, SystemKeys::Off);
        assert_eq!(options.monitor, None);
        assert_eq!(options.input.quit, InputConfig::default().quit);
        assert_eq!(
            options.input.release_capture,
            InputConfig::default().release_capture
        );
    }
    #[test]
    fn flags_are_read_and_validated() {
        let options = WindowOptions::parse(&args(&[
            "--quit-shortcut",
            "ctrl+alt+shift+w",
            "--release-shortcut",
            "ctrl+alt+shift+escape",
            "--system-keys",
            "always",
            "--monitor",
            "2",
        ]))
        .unwrap();
        assert_eq!(options.input.quit.scancode, 26);
        assert_eq!(options.input.release_capture.scancode, 41);
        assert_eq!(options.system_keys, SystemKeys::Always);
        assert_eq!(options.monitor, Some(2));
        assert_eq!(
            WindowOptions::parse(&args(&["--monitor", "auto"]))
                .unwrap()
                .monitor,
            None
        );
        for bad in [
            &["--system-keys", "on"][..],
            &["--monitor", "0"],
            &["--monitor", "17"],
            &["--monitor"],
            &["--quit-shortcut", "ctrl+alt+shift+"],
            &["--quit-shortcut", "ctrl+alt+shift+z"],
            &["--monitor", "1", "--monitor", "2"],
        ] {
            assert!(WindowOptions::parse(&args(bad)).is_err(), "{bad:?}");
        }
    }
}

mod hdr_overlay;
mod overlay;
