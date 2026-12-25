//! Session-scoped desktop input via the owned compositor's libei socket.
//! No global keyboard/mouse/touch devices or desktop fallback are used.
use crate::*;
use std::{
    ffi::{CString, c_char, c_int, c_uint, c_void},
    os::unix::{ffi::OsStrExt, fs::FileTypeExt},
    path::Path,
    ptr::NonNull,
    time::Duration,
};
unsafe extern "C" {
    fn mygs_ei_open(path: *const c_char) -> *mut c_void;
    fn mygs_ei_pump(context: *mut c_void) -> c_int;
    fn mygs_ei_capabilities(context: *mut c_void) -> c_uint;
    fn mygs_ei_event(context: *mut c_void, kind: c_uint, code: c_uint, value: c_int) -> c_int;
    fn mygs_ei_touch(context: *mut c_void, id: c_uint, action: c_int, x: f64, y: f64) -> c_int;
    fn mygs_ei_pointer_absolute(context: *mut c_void, x: f64, y: f64) -> c_int;
    fn mygs_ei_frame(context: *mut c_void);
    fn mygs_ei_close(context: *mut c_void);
}
/// Sole owner of one libei context. All operations use exclusive &mut access.
/// libei has no external callback threads; our bridge never shares the context.
pub struct IsolatedInput {
    context: NonNull<c_void>,
    planner: EventPlanner,
    previous: InputState,
}
// SAFETY: context owns all references and is only used through exclusive &mut self;
// moving between executor threads does not permit simultaneous libei calls.
unsafe impl Send for IsolatedInput {}
impl IsolatedInput {
    pub async fn connect(socket: &Path) -> Result<Self> {
        let metadata = std::fs::symlink_metadata(socket)?;
        ensure!(
            metadata.file_type().is_socket(),
            "isolated input endpoint is not a Unix socket"
        );
        let path = CString::new(socket.as_os_str().as_bytes())?;
        // SAFETY: NUL-terminated path remains alive for the synchronous connect call.
        let context = NonNull::new(unsafe { mygs_ei_open(path.as_ptr()) }).ok_or_else(|| {
            anyhow::anyhow!("cannot connect to owned game compositor input endpoint")
        })?;
        let mut result = Self {
            context,
            planner: EventPlanner::default(),
            previous: InputState::default(),
        };
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                result.pump()?;
                if result.capabilities() != 0 {
                    return Ok::<(), anyhow::Error>(());
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .map_err(|_| anyhow::anyhow!("compositor input negotiation timed out"))??;
        Ok(result)
    }
    pub fn pump(&mut self) -> Result<()> {
        // SAFETY: bridge context is live and exclusively borrowed.
        ensure!(
            unsafe { mygs_ei_pump(self.context.as_ptr()) } == 0,
            "compositor input connection lost"
        );
        Ok(())
    }
    /// Bits: relative pointer, buttons, scroll, keyboard, touch, absolute pointer.
    /// Negotiated per session.
    pub fn capabilities(&self) -> u32 {
        // SAFETY: no mutable bridge call occurs during this shared borrow.
        unsafe { mygs_ei_capabilities(self.context.as_ptr()) }
    }
    pub fn apply(&mut self, state: &InputState) -> Result<()> {
        state.validate()?;
        self.pump()?;
        let caps = self.capabilities();
        let current = &self.previous;
        ensure!(
            (state.keyboard_keys.is_empty() && current.keyboard_keys.is_empty()) || caps & 8 != 0,
            "compositor does not provide isolated keyboard input"
        );
        ensure!(
            (state.mouse_delta == [0, 0]) || caps & 1 != 0,
            "compositor does not provide isolated relative pointer input"
        );
        ensure!(
            (state.mouse_buttons == 0 && current.mouse_buttons == 0) || caps & 2 != 0,
            "compositor does not provide isolated mouse buttons"
        );
        ensure!(
            (state.mouse_scroll == [0, 0] && state.scroll_hi_res.is_none_or(|s| s == [0, 0]))
                || caps & 4 != 0,
            "compositor does not provide isolated scrolling"
        );
        ensure!(
            (state.touches.is_empty() && current.touches.is_empty()) || caps & 16 != 0,
            "compositor does not provide isolated touch input"
        );
        let mut next = self.planner.clone();
        let events = next.plan(state)?;
        // The position goes first so a click in the same packet lands where it points.
        // Without an absolute device (`input_capabilities.absolute_pointer` false) the position is
        // dropped, not the packet, so keys and clicks still reach the game.
        if let Some([x, y]) = state
            .pointer
            .filter(|_| caps & 32 != 0 && state.pointer != current.pointer)
        {
            // SAFETY: coordinates are validated normalized finite values.
            ensure!(
                unsafe {
                    mygs_ei_pointer_absolute(self.context.as_ptr(), f64::from(x), f64::from(y))
                } == 0,
                "isolated absolute pointer rejected"
            );
        }
        for event in events.keyboard.iter().chain(&events.mouse) {
            self.event(event.event_type().0, event.code(), event.value())?;
        }
        for old in &current.touches {
            if !state.touches.iter().any(|c| c.id == old.id) {
                // SAFETY: validated contact IDs are strictly below ten.
                ensure!(
                    unsafe { mygs_ei_touch(self.context.as_ptr(), u32::from(old.id), 0, 0., 0.) }
                        == 0,
                    "isolated touch release rejected"
                );
            }
        }
        for c in &state.touches {
            // SAFETY: coordinates are validated normalized finite values.
            ensure!(
                unsafe {
                    mygs_ei_touch(
                        self.context.as_ptr(),
                        u32::from(c.id),
                        1,
                        f64::from(c.x),
                        f64::from(c.y),
                    )
                } == 0,
                "isolated touch rejected"
            );
        }
        // SAFETY: completes the batch on the live exclusively-owned context.
        unsafe { mygs_ei_frame(self.context.as_ptr()) };
        self.planner = next;
        self.previous = state.clone();
        Ok(())
    }
    pub fn release(&mut self) -> Result<()> {
        self.apply(&InputState::default())
    }
    /// Types each key (from [`text_key`]) as a press and a release, Shift around it when set.
    pub fn type_keys(&mut self, keys: &[(u16, bool)]) -> Result<()> {
        if keys.is_empty() {
            return Ok(());
        }
        self.pump()?;
        ensure!(
            self.capabilities() & 8 != 0,
            "compositor does not provide isolated keyboard input"
        );
        for &(key, shift) in keys {
            for value in [1, 0] {
                if shift && value == 1 {
                    self.event(1, KEY_LEFTSHIFT, 1)?;
                }
                self.event(1, key, value)?;
                if shift && value == 0 {
                    self.event(1, KEY_LEFTSHIFT, 0)?;
                }
                // SAFETY: completes the batch on the live exclusively-owned context.
                unsafe { mygs_ei_frame(self.context.as_ptr()) };
            }
        }
        Ok(())
    }
    fn event(&self, kind: u16, code: u16, value: i32) -> Result<()> {
        // SAFETY: callers pass validated planner events or text table keys.
        ensure!(
            unsafe {
                mygs_ei_event(
                    self.context.as_ptr(),
                    u32::from(kind),
                    u32::from(code),
                    value,
                )
            } == 0,
            "isolated desktop event rejected"
        );
        Ok(())
    }
}
impl Drop for IsolatedInput {
    fn drop(&mut self) {
        let _ = self.release();
        // SAFETY: this is the sole owning reference; no future calls can occur.
        unsafe { mygs_ei_close(self.context.as_ptr()) };
    }
}
