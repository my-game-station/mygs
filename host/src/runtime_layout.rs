//! Merge screen input and mapped seats at the game compositor boundary.
use super::*;

impl RunningGame {
    /// The screen's (pad-mouse filtered) state to the desktop and its pads.
    pub(super) fn screen_state(
        &mut self,
        state: &InputState,
        arrived: Option<Instant>,
    ) -> Result<()> {
        let applied = self.controller.screen_input(state, arrived).and_then(|()| {
            self.screen_desktop = InputState {
                keyboard_keys: state.keyboard_keys.clone(),
                mouse_buttons: state.mouse_buttons,
                mouse_delta: state.mouse_delta,
                mouse_scroll: state.mouse_scroll,
                scroll_hi_res: state.scroll_hi_res,
                pointer: state.pointer,
                touches: state.touches.clone(),
                ..Default::default()
            };
            self.send_desktop()
        });
        if let Err(error) = applied {
            let _ = self.controller.release_screen();
            self.screen_desktop = InputState::default();
            let _ = self.send_desktop();
            return Err(error);
        }
        Ok(())
    }

    /// Screen input and all seats share the game's one isolated keyboard and pointer.
    pub(super) fn send_desktop(&mut self) -> Result<()> {
        let merged = self.controller.layout_desktop(&self.screen_desktop);
        self.screen_desktop.mouse_delta = [0; 2];
        self.screen_desktop.mouse_scroll = [0; 2];
        self.screen_desktop.scroll_hi_res = None;
        if merged != self.sent_desktop
            && let Some(input) = &mut self.isolated_input
        {
            input.apply(&merged)?;
            self.sent_desktop = InputState {
                mouse_delta: [0; 2],
                mouse_scroll: [0; 2],
                scroll_hi_res: None,
                ..merged
            };
        }
        Ok(())
    }

    pub fn set_controller_layouts(
        &mut self,
        layouts: crate::controller_layouts::Active,
    ) -> Result<()> {
        let applied = self.controller.set_layouts(layouts, Instant::now());
        let desktop = self.send_desktop();
        applied.and(desktop)
    }
}
