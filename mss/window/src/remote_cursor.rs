//! The host's cursor drawn as this window's system cursor (`cursor-apart-v1`). Only while the
//! pointer is absolute and captured: then the local pointer is where the game's cursor is, so
//! the host's image follows the hand with no video delay. Otherwise the system cursor is
//! restored and the host keeps its cursor in the picture.
use anyhow::{Result, ensure};
use sdl3::sys::{mouse, pixels, surface};

#[derive(Default)]
pub struct RemoteCursor {
    /// The newest image's id and SDL cursor.
    image: Option<(u64, *mut mouse::SDL_Cursor)>,
    /// The host's state: the image shown, or `None` while the game hides the cursor.
    shown: Option<u64>,
    drawing: bool,
}

impl RemoteCursor {
    /// A new image from the host, straight-alpha RGBA rows.
    pub fn set_image(
        &mut self,
        id: u64,
        size: (u16, u16),
        hot: (u16, u16),
        rgba: &[u8],
    ) -> Result<()> {
        let (width, height) = (size.0 as i32, size.1 as i32);
        ensure!(
            rgba.len() == width as usize * height as usize * 4,
            "cursor image length mismatch"
        );
        // SAFETY: the surface borrows `rgba` only until it is destroyed below; SDL copies the
        // pixels into the cursor.
        let cursor = unsafe {
            let image = surface::SDL_CreateSurfaceFrom(
                width,
                height,
                pixels::SDL_PIXELFORMAT_RGBA32,
                rgba.as_ptr() as *mut _,
                width * 4,
            );
            ensure!(!image.is_null(), "cursor surface: {}", sdl3::get_error());
            let cursor = mouse::SDL_CreateColorCursor(image, hot.0 as i32, hot.1 as i32);
            surface::SDL_DestroySurface(image);
            cursor
        };
        ensure!(!cursor.is_null(), "cursor: {}", sdl3::get_error());
        if let Some((_, old)) = self.image.replace((id, cursor)) {
            self.apply();
            // SAFETY: no longer the current cursor once apply() ran.
            unsafe { mouse::SDL_DestroyCursor(old) };
        } else {
            self.apply();
        }
        Ok(())
    }

    /// The host's state: the image `id` shows, or the game hides the cursor.
    pub fn set_shown(&mut self, shown: Option<u64>) {
        self.shown = shown;
        self.apply();
    }

    /// Whether this window draws the host's cursor (absolute and captured).
    pub fn set_drawing(&mut self, drawing: bool) {
        self.drawing = drawing;
        self.apply();
    }

    fn apply(&self) {
        // SAFETY: main-thread SDL calls on cursors this struct owns or SDL's default one.
        unsafe {
            if !self.drawing {
                mouse::SDL_SetCursor(mouse::SDL_GetDefaultCursor());
                mouse::SDL_ShowCursor();
                return;
            }
            match (self.image, self.shown) {
                (Some((id, cursor)), Some(shown)) if id == shown => {
                    mouse::SDL_SetCursor(cursor);
                    mouse::SDL_ShowCursor();
                }
                // Hidden by the game, or the image is still on its way.
                _ => {
                    mouse::SDL_HideCursor();
                }
            }
        }
    }
}

impl Drop for RemoteCursor {
    fn drop(&mut self) {
        self.drawing = false;
        self.apply();
        if let Some((_, cursor)) = self.image.take() {
            // SAFETY: the default cursor is current again.
            unsafe { mouse::SDL_DestroyCursor(cursor) };
        }
    }
}

/// A joined screen draws the hotspot at the host's position inside its fitted picture.
pub struct CursorFrame<'a> {
    pub id: u64,
    pub size: (u16, u16),
    pub hot: (u16, u16),
    pub rgba: &'a [u8],
    pub position: (i32, i32),
    pub picture: (u32, u32),
}

/// A cached cursor image's id and size: a capture switch restarts the compositor's ids.
pub(crate) type CursorKey = (u64, (u16, u16));

#[derive(Clone, Copy)]
pub(crate) struct CursorPlacement {
    size: (u16, u16),
    hot: (u16, u16),
    position: (i32, i32),
    picture: (u32, u32),
}

impl CursorFrame<'_> {
    pub(crate) fn placement(&self) -> CursorPlacement {
        CursorPlacement {
            size: self.size,
            hot: self.hot,
            position: self.position,
            picture: self.picture,
        }
    }
}

impl CursorPlacement {
    pub(crate) fn rects(
        self,
        video: (u32, u32),
        output: (u32, u32),
        aspect: crate::AspectMode,
    ) -> Option<(sdl3::sys::rect::SDL_FRect, sdl3::rect::Rect)> {
        use sdl3::sys::rect::SDL_FRect;
        if self.picture.0 == 0 || self.picture.1 == 0 {
            return None;
        }
        let (source, dest) = crate::presenter::aspect_rects(video, output, aspect);
        let scale_x = dest.w / source.w * video.0 as f32 / self.picture.0 as f32;
        let scale_y = dest.h / source.h * video.1 as f32 / self.picture.1 as f32;
        // The pointer stays proportionate on stretch, just like the baked cursor.
        let rect = SDL_FRect {
            x: dest.x - source.x * dest.w / source.w
                + (self.position.0 as f32 - f32::from(self.hot.0)) * scale_x,
            y: dest.y - source.y * dest.h / source.h
                + (self.position.1 as f32 - f32::from(self.hot.1)) * scale_y,
            w: f32::from(self.size.0) * scale_x,
            h: f32::from(self.size.1) * scale_y,
        };
        if rect.x + rect.w <= dest.x
            || rect.x >= dest.x + dest.w
            || rect.y + rect.h <= dest.y
            || rect.y >= dest.y + dest.h
        {
            return None;
        }
        let (left, top) = (dest.x.round() as i32, dest.y.round() as i32);
        let (right, bottom) = (
            (dest.x + dest.w).round() as i32,
            (dest.y + dest.h).round() as i32,
        );
        Some((
            rect,
            sdl3::rect::Rect::new(left, top, (right - left) as u32, (bottom - top) as u32),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn joined_cursor_uses_the_picture_hotspot_and_fit_bars() {
        let mut cursor = CursorPlacement {
            size: (32, 32),
            hot: (8, 4),
            position: (960, 540),
            picture: (1920, 1080),
        };
        let (rect, clip) = cursor
            .rects((1920, 1080), (1280, 960), crate::AspectMode::Fit)
            .unwrap();
        assert!((rect.x - (640. - 8. * 2. / 3.)).abs() < 0.01);
        assert!((rect.y - (480. - 4. * 2. / 3.)).abs() < 0.01);
        assert_eq!(clip, sdl3::rect::Rect::new(0, 120, 1280, 720));
        cursor.position.1 = -100;
        assert!(
            cursor
                .rects((1920, 1080), (1280, 960), crate::AspectMode::Fit)
                .is_none()
        );
    }
}
