//! Compact text for an in-player overlay, using SDL's built-in bitmap glyphs.
use anyhow::{Context, Result, ensure};
use sdl3::sys::{pixels, render::*, surface::*};
use std::ffi::CString;

#[derive(Default)]
pub(super) struct Overlay {
    lines: Vec<CString>,
    width: u32,
}

impl Overlay {
    pub(super) fn new(text: &str) -> Self {
        let mut result = Self::default();
        // Leave room for stream diagnostics and all 16 controller rows.
        for line in text.lines().take(28) {
            let ascii = line
                .chars()
                .take(70)
                .map(|c| {
                    if c.is_ascii_graphic() || c == ' ' {
                        c
                    } else {
                        '?'
                    }
                })
                .collect::<String>();
            result.width = result.width.max(ascii.len() as u32 * 8 + 12);
            result.lines.push(CString::new(ascii).unwrap());
        }
        result
    }

    pub(super) fn size(&self) -> (u32, u32) {
        (self.width, self.lines.len() as u32 * 10 + 10)
    }

    /// Caller owns a live main-thread SDL renderer and a fitting viewport.
    pub(super) unsafe fn draw(&self, renderer: *mut SDL_Renderer, x: f32, y: f32) -> Result<()> {
        // SAFETY: the renderer is live, and the C strings are owned by self.
        unsafe {
            ensure!(
                SDL_SetRenderDrawColor(renderer, 255, 255, 255, 255),
                "set stats text color"
            );
            for (i, line) in self.lines.iter().enumerate() {
                ensure!(
                    SDL_RenderDebugText(renderer, x + 6., y + 5. + i as f32 * 10., line.as_ptr()),
                    "draw stats text"
                );
            }
        }
        Ok(())
    }

    pub(super) fn bitmap(&self) -> Result<Vec<u8>> {
        let (w, h) = self.size();
        let mut bytes = vec![0; (w * h * 4) as usize];
        // SAFETY: the software surface borrows the allocation through render
        // completion. Its owning renderer and surface are destroyed before return.
        unsafe {
            let surface = SDL_CreateSurfaceFrom(
                w as i32,
                h as i32,
                pixels::SDL_PIXELFORMAT_RGBA32,
                bytes.as_mut_ptr().cast(),
                (w * 4) as i32,
            );
            let surface = std::ptr::NonNull::new(surface).context("create stats bitmap")?;
            let renderer = SDL_CreateSoftwareRenderer(surface.as_ptr());
            let result = if renderer.is_null() {
                Err(anyhow::anyhow!(
                    "create stats bitmap renderer: {}",
                    sdl3::get_error()
                ))
            } else {
                let result = self.draw(renderer, 0., 0.).and_then(|()| {
                    ensure!(SDL_RenderPresent(renderer), "rasterize stats text");
                    Ok(())
                });
                SDL_DestroyRenderer(renderer);
                result
            };
            SDL_DestroySurface(surface.as_ptr());
            result?;
        }
        Ok(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn input_latency_rows_fit_after_stream_statistics() {
        let stream = "Stream statistics\n".repeat(11);
        let pads: Vec<_> = (1..=16)
            .map(|pad| format!("Input pad {pad}  p50 0.10  p95 0.20  max 1.00 ms"))
            .collect();
        let overlay = Overlay::new(&(stream + &pads.join("\n")));
        assert_eq!(overlay.lines.len(), 27);
        assert_eq!(overlay.lines[26].to_str().unwrap(), pads[15]);
    }

    #[test]
    fn software_text_bitmap_has_glyphs_and_bounded_dimensions() -> Result<()> {
        let overlay = Overlay::new("MyGS stats\n20.0 Mbps");
        let (w, h) = overlay.size();
        assert_eq!((w, h), (92, 30));
        let bytes = overlay.bitmap()?;
        assert_eq!(bytes.len(), (w * h * 4) as usize);
        assert!(
            bytes
                .as_chunks::<4>()
                .0
                .iter()
                .any(|pixel| pixel[..3] == [255; 3])
        );
        assert!(
            bytes
                .as_chunks::<4>()
                .0
                .iter()
                .any(|pixel| pixel[..3] == [0; 3])
        );
        Ok(())
    }
}
