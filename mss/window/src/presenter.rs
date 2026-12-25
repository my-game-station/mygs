//! SDL owns both rendering and input. Raw texture ownership avoids self-referential
//! Rust texture lifetimes; every native handle stays on the creating main thread.
use crate::dmabuf::{DmabufNv12, Importer};
use crate::remote_cursor::{CursorFrame, CursorPlacement};
use anyhow::{Result, ensure};
use sdl3::sys::{pixels, rect::SDL_FRect, render};
use std::ptr::NonNull;
/// How a decoded frame occupies the receiver surface. Texture pixels are unchanged.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AspectMode {
    #[default]
    Fit,
    Fill,
    Stretch,
}
impl AspectMode {
    pub fn parse(value: &str) -> Result<Self> {
        match value {
            "fit" => Ok(Self::Fit),
            "fill" => Ok(Self::Fill),
            "stretch" => Ok(Self::Stretch),
            _ => anyhow::bail!("aspect must be fit, fill or stretch"),
        }
    }
}
pub const MAX_RGBA_BYTES: usize = 64 * 1024 * 1024;
/// SDL renderer and texture owner, restricted to the creating main thread.
/// ```compile_fail
/// fn require_send<T:Send>(){}
/// require_send::<mss_window::Presenter>();
/// ```
pub struct Presenter {
    renderer: NonNull<render::SDL_Renderer>,
    texture: Option<NonNull<render::SDL_Texture>>,
    dimensions: Option<(u32, u32)>,
    aspect: AspectMode,
    nv12: Option<(u32, u32, u32)>,
    /// GL entry points for dmabuf import, or why this renderer has none.
    importer: Option<Result<Importer, String>>,
    /// The GL textures the current SDL texture wraps, and its size and colorspace.
    dmabuf: Option<([u32; 2], (u32, u32, u32))>,
    overlay: crate::overlay::Overlay,
    cursor_texture: Option<(
        crate::remote_cursor::CursorKey,
        NonNull<render::SDL_Texture>,
    )>,
    cursor: Option<CursorPlacement>,
    // Window retains SDL video/context and makes the presenter !Send and !Sync.
    _window: sdl3::video::Window,
}
/// One mapped NV12 frame (plane slices borrowed from the decoder buffer).
pub struct Nv12<'a> {
    pub y: &'a [u8],
    pub y_stride: usize,
    pub uv: &'a [u8],
    pub uv_stride: usize,
    pub width: u32,
    pub height: u32,
    pub colorspace: u32,
}
fn checked_layout(bytes: usize, width: u32, height: u32, stride: usize) -> Result<()> {
    ensure!(
        (1..=8192).contains(&width) && (1..=8192).contains(&height),
        "RGBA dimensions outside1..8192"
    );
    let row = width as usize * 4;
    ensure!(
        stride >= row && stride <= i32::MAX as usize,
        "invalid RGBA row stride"
    );
    let needed = stride
        .checked_mul(height as usize - 1)
        .and_then(|prefix| prefix.checked_add(row))
        .ok_or_else(|| anyhow::anyhow!("RGBA buffer size overflow"))?;
    ensure!(
        needed <= MAX_RGBA_BYTES && bytes >= needed && bytes <= MAX_RGBA_BYTES,
        "RGBA payload incomplete or exceeds64MiB"
    );
    Ok(())
}
fn aspect_fit(source: (u32, u32), output: (u32, u32)) -> SDL_FRect {
    let scale = (output.0 as f32 / source.0 as f32).min(output.1 as f32 / source.1 as f32);
    let w = source.0 as f32 * scale;
    let h = source.1 as f32 * scale;
    SDL_FRect {
        x: (output.0 as f32 - w) / 2.,
        y: (output.1 as f32 - h) / 2.,
        w,
        h,
    }
}
pub(super) fn aspect_rects(
    source: (u32, u32),
    output: (u32, u32),
    mode: AspectMode,
) -> (SDL_FRect, SDL_FRect) {
    let whole_source = SDL_FRect {
        x: 0.,
        y: 0.,
        w: source.0 as f32,
        h: source.1 as f32,
    };
    let whole_output = SDL_FRect {
        x: 0.,
        y: 0.,
        w: output.0 as f32,
        h: output.1 as f32,
    };
    match mode {
        AspectMode::Fit => (whole_source, aspect_fit(source, output)),
        AspectMode::Stretch => (whole_source, whole_output),
        AspectMode::Fill => {
            let scale = (output.0 as f64 / source.0 as f64).max(output.1 as f64 / source.1 as f64);
            let w = (output.0 as f64 / scale) as f32;
            let h = (output.1 as f64 / scale) as f32;
            (
                SDL_FRect {
                    x: (source.0 as f32 - w) / 2.,
                    y: (source.1 as f32 - h) / 2.,
                    w,
                    h,
                },
                whole_output,
            )
        }
    }
}

impl Presenter {
    /// Persists across texture replacement, resize and temporary frame loss.
    pub fn set_aspect_mode(&mut self, mode: AspectMode) {
        self.aspect = mode;
    }

    /// `prefer_gl` asks for a GL renderer first (the one that can import dmabufs) and
    /// takes SDL's own choice when there is none.
    pub(super) fn new(window: sdl3::video::Window, prefer_gl: bool) -> Result<Self> {
        // SAFETY: cloned live SDL Window/context remains owned through renderer
        // destruction; caller and the !Send wrapper keep all SDL calls main-thread.
        let create = |name: *const std::ffi::c_char| {
            NonNull::new(unsafe { render::SDL_CreateRenderer(window.raw(), name) })
        };
        let renderer = prefer_gl
            .then(|| create(c"opengl,opengles2".as_ptr()))
            .flatten()
            .or_else(|| create(std::ptr::null()))
            .ok_or_else(|| {
                anyhow::anyhow!("SDL renderer creation failed: {}", sdl3::get_error())
            })?;
        let mut result = Self {
            renderer,
            texture: None,
            dimensions: None,
            aspect: AspectMode::Fit,
            nv12: None,
            importer: None,
            dmabuf: None,
            overlay: Default::default(),
            cursor_texture: None,
            cursor: None,
            _window: window,
        };
        result.clear()?;
        Ok(result)
    }
    pub fn set_stats_overlay(&mut self, text: &str, redraw: bool) -> Result<()> {
        self.overlay = crate::overlay::Overlay::new(text);
        if redraw {
            self.redraw()?;
        }
        Ok(())
    }

    /// Store the cursor; `redraw` presents it now, otherwise the next present shows it.
    pub fn set_cursor(&mut self, frame: Option<CursorFrame<'_>>, redraw: bool) -> Result<()> {
        if frame.is_none()
            && let Some((_, texture)) = self.cursor_texture.take()
        {
            // SAFETY: the texture belongs to the live renderer and is destroyed once.
            unsafe { render::SDL_DestroyTexture(texture.as_ptr()) };
        }
        if let Some(frame) = &frame
            && self
                .cursor_texture
                .is_none_or(|(key, _)| key != (frame.id, frame.size))
        {
            let (width, height) = (i32::from(frame.size.0), i32::from(frame.size.1));
            ensure!(
                frame.rgba.len() == width as usize * height as usize * 4,
                "invalid cursor bitmap"
            );
            let renderer = self.renderer.as_ptr();
            // SAFETY: live renderer, and the checked pixel buffer stays borrowed for the upload.
            unsafe {
                let texture = NonNull::new(render::SDL_CreateTexture(
                    renderer,
                    pixels::SDL_PIXELFORMAT_RGBA32,
                    render::SDL_TEXTUREACCESS_STATIC,
                    width,
                    height,
                ))
                .ok_or_else(|| anyhow::anyhow!("create cursor texture: {}", sdl3::get_error()))?;
                if !render::SDL_UpdateTexture(
                    texture.as_ptr(),
                    std::ptr::null(),
                    frame.rgba.as_ptr().cast(),
                    width * 4,
                ) || !render::SDL_SetTextureBlendMode(
                    texture.as_ptr(),
                    sdl3::sys::blendmode::SDL_BLENDMODE_BLEND,
                ) {
                    render::SDL_DestroyTexture(texture.as_ptr());
                    anyhow::bail!("upload cursor texture: {}", sdl3::get_error());
                }
                if let Some((_, old)) = self
                    .cursor_texture
                    .replace(((frame.id, frame.size), texture))
                {
                    render::SDL_DestroyTexture(old.as_ptr());
                }
            }
        }
        if self.cursor.is_none() && frame.is_none() {
            return Ok(());
        }
        self.cursor = frame.map(|frame| frame.placement());
        if redraw { self.redraw() } else { Ok(()) }
    }

    pub fn present_rgba(
        &mut self,
        rgba: &[u8],
        width: u32,
        height: u32,
        stride: usize,
    ) -> Result<()> {
        checked_layout(rgba.len(), width, height, stride)?;
        // SAFETY: renderer is live and exclusively owned. Texture belongs to that
        // renderer, is destroyed exactly once before it, and is never exposed.
        // Checked row bounds guarantee SDL_UpdateTexture can read each complete row.
        unsafe {
            if self.dimensions != Some((width, height))
                || self.nv12.is_some()
                || self.dmabuf.is_some()
            {
                self.drop_texture();
                let texture = NonNull::new(render::SDL_CreateTexture(
                    self.renderer.as_ptr(),
                    pixels::SDL_PIXELFORMAT_RGBA32,
                    render::SDL_TEXTUREACCESS_STREAMING,
                    width as i32,
                    height as i32,
                ))
                .ok_or_else(|| {
                    anyhow::anyhow!("SDL RGBA texture creation failed: {}", sdl3::get_error())
                })?;
                self.texture = Some(texture);
                self.dimensions = Some((width, height));
            }
            ensure!(
                render::SDL_UpdateTexture(
                    self.texture.unwrap().as_ptr(),
                    std::ptr::null(),
                    rgba.as_ptr().cast(),
                    stride as i32
                ),
                "SDL texture upload failed: {}",
                sdl3::get_error()
            );
        }
        self.redraw()
    }
    /// Enable (1), adaptive (-1) or disable (0) presentation vsync.
    pub fn set_vsync(&mut self, vsync: i32) -> Result<()> {
        // SAFETY: live exclusively owned renderer on its creating thread.
        ensure!(
            unsafe { render::SDL_SetRenderVSync(self.renderer.as_ptr(), vsync) },
            "SDL vsync {vsync} unavailable: {}",
            sdl3::get_error()
        );
        Ok(())
    }
    /// On a variable refresh display: present each frame as it arrives and let the
    /// compositor or driver run the screen at the frame rate. SDL's adaptive vsync (-1)
    /// is that request; a renderer without it presents with no wait, which a Wayland
    /// compositor with adaptive sync enabled shows at arrival too.
    pub fn request_adaptive_sync(&mut self) -> Result<()> {
        self.set_vsync(-1).or_else(|adaptive| {
            self.set_vsync(0)?;
            eprintln!("MyGS video: {adaptive}; presenting without vsync");
            Ok(())
        })
    }
    /// Upload a decoder's NV12 planes directly; the GPU performs YUV->RGB with
    /// the stream's own matrix/range (`colorspace` is an SDL_Colorspace value).
    pub fn present_nv12(&mut self, frame: Nv12<'_>) -> Result<()> {
        let Nv12 {
            y,
            y_stride,
            uv,
            uv_stride,
            width,
            height,
            colorspace,
        } = frame;
        ensure!(
            (2..=8192).contains(&width) && (2..=8192).contains(&height),
            "NV12 dimensions outside2..8192"
        );
        let rows = height as usize;
        ensure!(
            y_stride >= width as usize
                && uv_stride >= (width as usize).div_ceil(2) * 2
                && y_stride <= i32::MAX as usize
                && uv_stride <= i32::MAX as usize
                && y.len() >= y_stride * (rows - 1) + width as usize
                && uv.len() >= uv_stride * (rows.div_ceil(2) - 1) + width as usize,
            "NV12 planes incomplete"
        );
        let key = (width, height, colorspace);
        // SAFETY: as present_rgba; plane bounds were checked above.
        unsafe {
            if self.nv12 != Some(key) {
                self.drop_texture();
                let props = sdl3::sys::properties::SDL_CreateProperties();
                ensure!(props.0 != 0, "SDL properties unavailable");
                use sdl3::sys::properties::SDL_SetNumberProperty as set;
                set(
                    props,
                    render::SDL_PROP_TEXTURE_CREATE_FORMAT_NUMBER,
                    pixels::SDL_PIXELFORMAT_NV12.0 as i64,
                );
                set(
                    props,
                    render::SDL_PROP_TEXTURE_CREATE_ACCESS_NUMBER,
                    render::SDL_TEXTUREACCESS_STREAMING.0 as i64,
                );
                set(
                    props,
                    render::SDL_PROP_TEXTURE_CREATE_WIDTH_NUMBER,
                    i64::from(width),
                );
                set(
                    props,
                    render::SDL_PROP_TEXTURE_CREATE_HEIGHT_NUMBER,
                    i64::from(height),
                );
                set(
                    props,
                    render::SDL_PROP_TEXTURE_CREATE_COLORSPACE_NUMBER,
                    i64::from(colorspace),
                );
                let texture =
                    render::SDL_CreateTextureWithProperties(self.renderer.as_ptr(), props);
                sdl3::sys::properties::SDL_DestroyProperties(props);
                let texture = NonNull::new(texture).ok_or_else(|| {
                    anyhow::anyhow!("SDL NV12 texture creation failed: {}", sdl3::get_error())
                })?;
                self.texture = Some(texture);
                self.dimensions = Some((width, height));
                self.nv12 = Some(key);
            }
            ensure!(
                render::SDL_UpdateNVTexture(
                    self.texture.unwrap().as_ptr(),
                    std::ptr::null(),
                    y.as_ptr(),
                    y_stride as i32,
                    uv.as_ptr(),
                    uv_stride as i32
                ),
                "SDL NV12 upload failed: {}",
                sdl3::get_error()
            );
        }
        self.redraw()
    }
    fn importer(&mut self) -> Result<Importer> {
        let renderer = self.renderer.as_ptr();
        self.importer
            // SAFETY: live renderer on its creating thread.
            .get_or_insert_with(|| unsafe { Importer::new(renderer) }.map_err(|e| format!("{e:#}")))
            .clone()
            .map_err(anyhow::Error::msg)
    }
    /// Whether this renderer can show dmabuf frames, and why not when it cannot.
    pub fn dmabuf_import(&mut self) -> Result<()> {
        self.importer().map(drop)
    }
    /// Show a decoder's NV12 dmabuf without copying it. The caller keeps the buffer alive
    /// until it presents the next frame. After an error the presenter still takes
    /// `present_nv12`, which is the fallback.
    pub fn present_dmabuf_nv12(&mut self, frame: DmabufNv12) -> Result<()> {
        let importer = self.importer()?;
        let key = (frame.width, frame.height, frame.colorspace);
        // SAFETY: as present_nv12. The SDL texture wraps two GL textures this value owns
        // and deletes only after the SDL texture (drop_texture).
        unsafe {
            if self.dmabuf.map(|(_, k)| k) != Some(key) {
                self.drop_texture();
                let props = sdl3::sys::properties::SDL_CreateProperties();
                ensure!(props.0 != 0, "SDL properties unavailable");
                let textures = importer.create_textures();
                self.dmabuf = Some((textures, key));
                use sdl3::sys::properties::SDL_SetNumberProperty as set;
                for (name, value) in [
                    (
                        render::SDL_PROP_TEXTURE_CREATE_FORMAT_NUMBER,
                        pixels::SDL_PIXELFORMAT_NV12.0 as i64,
                    ),
                    (
                        render::SDL_PROP_TEXTURE_CREATE_ACCESS_NUMBER,
                        render::SDL_TEXTUREACCESS_STATIC.0 as i64,
                    ),
                    (
                        render::SDL_PROP_TEXTURE_CREATE_WIDTH_NUMBER,
                        i64::from(frame.width),
                    ),
                    (
                        render::SDL_PROP_TEXTURE_CREATE_HEIGHT_NUMBER,
                        i64::from(frame.height),
                    ),
                    (
                        render::SDL_PROP_TEXTURE_CREATE_COLORSPACE_NUMBER,
                        i64::from(frame.colorspace),
                    ),
                    // Each renderer reads only its own pair.
                    (
                        render::SDL_PROP_TEXTURE_CREATE_OPENGL_TEXTURE_NUMBER,
                        i64::from(textures[0]),
                    ),
                    (
                        render::SDL_PROP_TEXTURE_CREATE_OPENGL_TEXTURE_UV_NUMBER,
                        i64::from(textures[1]),
                    ),
                    (
                        render::SDL_PROP_TEXTURE_CREATE_OPENGLES2_TEXTURE_NUMBER,
                        i64::from(textures[0]),
                    ),
                    (
                        render::SDL_PROP_TEXTURE_CREATE_OPENGLES2_TEXTURE_UV_NUMBER,
                        i64::from(textures[1]),
                    ),
                ] {
                    set(props, name, value);
                }
                let texture =
                    render::SDL_CreateTextureWithProperties(self.renderer.as_ptr(), props);
                sdl3::sys::properties::SDL_DestroyProperties(props);
                let Some(texture) = NonNull::new(texture) else {
                    self.drop_texture();
                    anyhow::bail!("SDL dmabuf texture creation failed: {}", sdl3::get_error());
                };
                self.texture = Some(texture);
                self.dimensions = Some((frame.width, frame.height));
            }
            let (textures, _) = self.dmabuf.expect("set above");
            if let Err(error) = importer.attach(textures, &frame) {
                // Never draw a half-attached texture again.
                self.drop_texture();
                return Err(error);
            }
        }
        self.redraw()
    }
    /// Destroy the current texture of any kind, and the GL textures it wrapped.
    fn drop_texture(&mut self) {
        // SAFETY: uniquely owned handles on the creating thread; the SDL texture goes
        // before the GL textures it wraps.
        unsafe {
            if let Some(texture) = self.texture.take() {
                render::SDL_DestroyTexture(texture.as_ptr());
            }
            if let (Some((textures, _)), Some(Ok(importer))) = (self.dmabuf.take(), &self.importer)
            {
                importer.delete_textures(textures);
            }
        }
        self.dimensions = None;
        self.nv12 = None;
    }
    pub fn clear(&mut self) -> Result<()> {
        // SAFETY: live exclusively owned renderer on its creating thread.
        unsafe {
            ensure!(
                render::SDL_SetRenderDrawColor(self.renderer.as_ptr(), 0, 0, 0, 255)
                    && render::SDL_RenderClear(self.renderer.as_ptr())
                    && render::SDL_RenderPresent(self.renderer.as_ptr()),
                "SDL background present failed: {}",
                sdl3::get_error()
            );
        }
        Ok(())
    }
    pub fn resize(&mut self, width: u32, height: u32) -> Result<()> {
        ensure!(
            width <= 32768 && height <= 32768,
            "SDL output dimensions exceed limit"
        );
        self.redraw()
    }
    fn redraw(&mut self) -> Result<()> {
        // SAFETY: live renderer/texture owned by this !Send value; output integers
        // are initialized by SDL and the destination rectangle is finite/bounded.
        unsafe {
            let mut w = 0;
            let mut h = 0;
            ensure!(
                render::SDL_GetRenderOutputSize(self.renderer.as_ptr(), &mut w, &mut h),
                "SDL output size unavailable: {}",
                sdl3::get_error()
            );
            if w <= 0 || h <= 0 {
                return Ok(());
            }
            ensure!(w <= 32768 && h <= 32768, "SDL output too large");
            ensure!(
                render::SDL_SetRenderDrawColor(self.renderer.as_ptr(), 0, 0, 0, 255)
                    && render::SDL_RenderClear(self.renderer.as_ptr()),
                "SDL clear failed: {}",
                sdl3::get_error()
            );
            if let (Some(texture), Some(dimensions)) = (self.texture, self.dimensions) {
                let (source, dest) = aspect_rects(dimensions, (w as u32, h as u32), self.aspect);
                ensure!(
                    render::SDL_RenderTexture(
                        self.renderer.as_ptr(),
                        texture.as_ptr(),
                        &source,
                        &dest
                    ),
                    "SDL texture rendering failed: {}",
                    sdl3::get_error()
                );
            }
            if let Some(cursor) = self.cursor
                && let Some((_, texture)) = self.cursor_texture
                && let Some(video) = self.dimensions
                && let Some((dest, clip)) = cursor.rects(video, (w as u32, h as u32), self.aspect)
            {
                let renderer = self.renderer.as_ptr();
                ensure!(
                    render::SDL_SetRenderClipRect(renderer, clip.raw()),
                    "clip cursor to picture"
                );
                let drawn =
                    render::SDL_RenderTexture(renderer, texture.as_ptr(), std::ptr::null(), &dest);
                let reset = render::SDL_SetRenderClipRect(renderer, std::ptr::null());
                ensure!(drawn && reset, "draw cursor overlay: {}", sdl3::get_error());
            }
            let (width, height) = self.overlay.size();
            if width != 0 {
                let scale = (w as f32 / (width + 20) as f32)
                    .min(h as f32 / (height + 20) as f32)
                    .min(if h >= 720 { 2. } else { 1. });
                let renderer = self.renderer.as_ptr();
                let area = SDL_FRect {
                    x: 12. / scale,
                    y: 12. / scale,
                    w: width as f32,
                    h: height as f32,
                };
                ensure!(
                    render::SDL_SetRenderScale(renderer, scale, scale),
                    "scale stats overlay"
                );
                let drawn = (|| {
                    ensure!(
                        render::SDL_SetRenderDrawColor(renderer, 20, 20, 20, 255)
                            && render::SDL_RenderFillRect(renderer, &area),
                        "draw stats background"
                    );
                    self.overlay.draw(renderer, area.x, area.y)
                })();
                let reset = render::SDL_SetRenderScale(renderer, 1., 1.);
                drawn?;
                ensure!(reset, "reset stats overlay scale");
            }
            ensure!(
                render::SDL_RenderPresent(self.renderer.as_ptr()),
                "SDL frame present failed: {}",
                sdl3::get_error()
            );
        }
        Ok(())
    }
}
impl Drop for Presenter {
    fn drop(&mut self) {
        // SAFETY: uniquely owned handles; texture must die before its renderer,
        // and _window/context remains alive until after this Drop body.
        self.drop_texture();
        unsafe {
            if let Some((_, texture)) = self.cursor_texture.take() {
                render::SDL_DestroyTexture(texture.as_ptr());
            }
            render::SDL_DestroyRenderer(self.renderer.as_ptr());
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn layout_rejects_truncation_overflow_and_unbounded_rows() {
        assert!(checked_layout(16, 2, 2, 8).is_ok());
        for (bytes, w, h, stride) in [
            (15, 2, 2, 8),
            (16, 2, 2, 7),
            (16, 0, 2, 8),
            (16, 2, 8193, 8),
            (16, 2, 2, usize::MAX),
            (MAX_RGBA_BYTES + 1, 2, 2, 8),
        ] {
            assert!(checked_layout(bytes, w, h, stride).is_err());
        }
    }
    #[test]
    fn aspect_fit_preserves_ratio_with_centered_black_borders() {
        let rect = aspect_fit((1920, 1080), (800, 600));
        assert_eq!((rect.x, rect.y, rect.w, rect.h), (0., 75., 800., 450.));
        let rect = aspect_fit((600, 800), (1920, 1080));
        assert_eq!((rect.x, rect.y, rect.w, rect.h), (555., 0., 810., 1080.));
    }
    #[test]
    fn fill_crops_centered_source_for_landscape_and_portrait_outputs() {
        let (source, dest) = aspect_rects((1920, 1080), (800, 600), AspectMode::Fill);
        assert_eq!(
            (source.x, source.y, source.w, source.h),
            (240., 0., 1440., 1080.)
        );
        assert_eq!((dest.x, dest.y, dest.w, dest.h), (0., 0., 800., 600.));
        let (source, dest) = aspect_rects((600, 800), (1920, 1080), AspectMode::Fill);
        assert_eq!(
            (source.x, source.y, source.w, source.h),
            (0., 231.25, 600., 337.5)
        );
        assert_eq!((dest.x, dest.y, dest.w, dest.h), (0., 0., 1920., 1080.));
    }

    #[test]
    fn stretch_uses_whole_frame_and_modes_preserve_matching_native_geometry() {
        let (source, dest) = aspect_rects((1920, 1080), (800, 600), AspectMode::Stretch);
        assert_eq!(
            (source.x, source.y, source.w, source.h),
            (0., 0., 1920., 1080.)
        );
        assert_eq!((dest.x, dest.y, dest.w, dest.h), (0., 0., 800., 600.));
        for mode in [AspectMode::Fit, AspectMode::Fill, AspectMode::Stretch] {
            let (source, dest) = aspect_rects((1920, 1080), (1920, 1080), mode);
            assert_eq!(
                (source.x, source.y, source.w, source.h),
                (0., 0., 1920., 1080.)
            );
            assert_eq!((dest.x, dest.y, dest.w, dest.h), (0., 0., 1920., 1080.));
        }
    }

    #[test]
    fn selection_survives_clear_resize_and_replacement_frames() -> Result<()> {
        if std::env::var_os("MYGS_ASPECT_TEST_CHILD").is_none() {
            let output = std::process::Command::new(std::env::current_exe()?)
                .args([
                    "--exact",
                    "presenter::tests::selection_survives_clear_resize_and_replacement_frames",
                    "--nocapture",
                ])
                .env("MYGS_ASPECT_TEST_CHILD", "1")
                .env("SDL_VIDEODRIVER", "dummy")
                .output()?;
            ensure!(
                output.status.success(),
                "dummy aspect test failed: {} {}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            return Ok(());
        }
        let window = crate::Window::with_fullscreen("Aspect fixture", 320, 180, false)?;
        // Asking for GL where there is none (the dummy driver) still gives a renderer,
        // one that refuses dmabuf frames and keeps presenting uploaded ones.
        let mut presenter = Presenter::new(window.window.clone(), true)?;
        assert!(presenter.dmabuf_import().is_err());
        let plane = crate::DmabufPlane {
            fd: 0,
            offset: 0,
            stride: 32,
        };
        assert!(
            presenter
                .present_dmabuf_nv12(DmabufNv12 {
                    planes: [plane; 2],
                    modifier: None,
                    width: 32,
                    height: 16,
                    colorspace: 0,
                })
                .is_err()
        );
        assert_eq!(presenter.aspect, AspectMode::Fit);
        for mode in [AspectMode::Fit, AspectMode::Fill, AspectMode::Stretch] {
            presenter.set_aspect_mode(mode);
            presenter.present_rgba(&vec![255; 32 * 16 * 4], 32, 16, 32 * 4)?;
            presenter.clear()?;
            presenter.resize(180, 320)?;
            assert_eq!(presenter.aspect, mode);
            presenter.present_rgba(&vec![255; 16 * 32 * 4], 16, 32, 16 * 4)?;
            assert_eq!(presenter.aspect, mode);
        }
        Ok(())
    }
}
