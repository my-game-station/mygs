//! Zero-copy NV12: a decoder's dmabuf planes become the two GL textures an SDL NV12
//! texture wraps, through EGL_EXT_image_dma_buf_import. Written from the Khronos
//! extension specifications. Any failure is an error the caller answers by going back
//! to the system-memory upload.
use anyhow::{Context, Result, bail, ensure};
use sdl3::sys::{render, video};
use std::ffi::{CStr, c_char, c_void};

/// One plane of a dmabuf frame. The file descriptor stays owned by the caller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DmabufPlane {
    pub fd: i32,
    pub offset: u32,
    pub stride: u32,
}
/// One NV12 frame in dmabuf memory. The caller keeps the buffer alive until the next
/// frame is presented: the texture shows the buffer itself, not a copy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DmabufNv12 {
    pub planes: [DmabufPlane; 2],
    /// DRM format modifier of the buffer; none when the decoder did not state one.
    pub modifier: Option<u64>,
    pub width: u32,
    pub height: u32,
    pub colorspace: u32,
}

const EGL_NONE: i32 = 0x3038;
const EGL_HEIGHT: i32 = 0x3056;
const EGL_WIDTH: i32 = 0x3057;
const EGL_EXTENSIONS: i32 = 0x3055;
const EGL_LINUX_DMA_BUF_EXT: u32 = 0x3270;
const EGL_LINUX_DRM_FOURCC_EXT: i32 = 0x3271;
const EGL_DMA_BUF_PLANE0_FD_EXT: i32 = 0x3272;
const EGL_DMA_BUF_PLANE0_OFFSET_EXT: i32 = 0x3273;
const EGL_DMA_BUF_PLANE0_PITCH_EXT: i32 = 0x3274;
const EGL_DMA_BUF_PLANE0_MODIFIER_LO_EXT: i32 = 0x3443;
const EGL_DMA_BUF_PLANE0_MODIFIER_HI_EXT: i32 = 0x3444;
const GL_TEXTURE_2D: u32 = 0x0DE1;
const GL_TEXTURE_BINDING_2D: u32 = 0x8069;
const GL_ACTIVE_TEXTURE: u32 = 0x84E0;
const GL_TEXTURE0: u32 = 0x84C0;

const fn fourcc(code: &[u8; 4]) -> i32 {
    i32::from_le_bytes(*code)
}
/// The Y plane is imported as one 8-bit channel, the interleaved CbCr plane as two.
const PLANE_FORMATS: [i32; 2] = [fourcc(b"R8  "), fourcc(b"GR88")];

/// The attribute list for one plane of the frame as its own single-plane EGL image.
fn plane_attributes(frame: &DmabufNv12, plane: usize) -> Result<Vec<i32>> {
    ensure!(
        (2..=8192).contains(&frame.width)
            && (2..=8192).contains(&frame.height)
            && frame.width.is_multiple_of(2)
            && frame.height.is_multiple_of(2),
        "dmabuf NV12 dimensions must be even and within 2..8192"
    );
    let p = frame.planes[plane];
    let (width, height) = if plane == 0 {
        (frame.width, frame.height)
    } else {
        (frame.width / 2, frame.height / 2)
    };
    let bytes_per_texel = plane as u32 + 1;
    ensure!(
        p.fd >= 0 && p.stride >= width * bytes_per_texel && p.stride <= i32::MAX as u32,
        "invalid dmabuf plane"
    );
    let offset = i32::try_from(p.offset).context("dmabuf plane offset too large")?;
    let mut attributes = vec![
        EGL_WIDTH,
        width as i32,
        EGL_HEIGHT,
        height as i32,
        EGL_LINUX_DRM_FOURCC_EXT,
        PLANE_FORMATS[plane],
        EGL_DMA_BUF_PLANE0_FD_EXT,
        p.fd,
        EGL_DMA_BUF_PLANE0_OFFSET_EXT,
        offset,
        EGL_DMA_BUF_PLANE0_PITCH_EXT,
        p.stride as i32,
    ];
    if let Some(modifier) = frame.modifier {
        attributes.extend([
            EGL_DMA_BUF_PLANE0_MODIFIER_LO_EXT,
            modifier as u32 as i32,
            EGL_DMA_BUF_PLANE0_MODIFIER_HI_EXT,
            (modifier >> 32) as u32 as i32,
        ]);
    }
    attributes.push(EGL_NONE);
    Ok(attributes)
}

fn has_extension(list: &str, name: &str) -> bool {
    list.split_ascii_whitespace().any(|entry| entry == name)
}

/// The EGL and GL entry points of the renderer's context.
#[derive(Clone, Copy)]
pub(crate) struct Importer {
    display: *mut c_void,
    modifiers: bool,
    create_image:
        unsafe extern "C" fn(*mut c_void, *mut c_void, u32, *mut c_void, *const i32) -> *mut c_void,
    destroy_image: unsafe extern "C" fn(*mut c_void, *mut c_void) -> u32,
    image_target: unsafe extern "C" fn(u32, *mut c_void),
    gen_textures: unsafe extern "C" fn(i32, *mut u32),
    delete_textures: unsafe extern "C" fn(i32, *const u32),
    bind_texture: unsafe extern "C" fn(u32, u32),
    active_texture: unsafe extern "C" fn(u32),
    get_integer: unsafe extern "C" fn(u32, *mut i32),
    get_error: unsafe extern "C" fn() -> u32,
}

type Lookup = unsafe extern "C" fn(*const c_char) -> sdl3::sys::stdinc::SDL_FunctionPointer;
/// SAFETY: `T` must be the C function pointer type of the symbol `name`.
unsafe fn symbol<T: Copy>(lookup: Lookup, name: &CStr) -> Result<T> {
    let pointer = unsafe { lookup(name.as_ptr()) }
        .with_context(|| format!("{} unavailable", name.to_string_lossy()))?;
    assert_eq!(size_of::<T>(), size_of_val(&pointer));
    Ok(unsafe { std::mem::transmute_copy(&pointer) })
}

impl Importer {
    /// Why this renderer cannot import dmabufs, or the entry points when it can.
    /// SAFETY: call on the renderer's thread with a live renderer.
    pub(crate) unsafe fn new(renderer: *mut render::SDL_Renderer) -> Result<Self> {
        unsafe {
            let name = render::SDL_GetRendererName(renderer);
            ensure!(!name.is_null(), "renderer has no name");
            let name = CStr::from_ptr(name).to_string_lossy().into_owned();
            // SDL's NV12 shader reads CbCr as two channels only with these extensions;
            // without them it would read the second one as alpha.
            let two_channel = match name.as_str() {
                "opengl" => c"GL_ARB_texture_rg",
                "opengles2" => c"GL_EXT_texture_rg",
                _ => bail!("the {name} renderer cannot import dmabufs"),
            };
            ensure!(
                !video::SDL_GL_GetCurrentContext().is_null(),
                "no current GL context"
            );
            let display = video::SDL_EGL_GetCurrentDisplay();
            ensure!(!display.is_null(), "the GL context is not on EGL");
            for extension in [c"GL_OES_EGL_image", two_channel] {
                ensure!(
                    video::SDL_GL_ExtensionSupported(extension.as_ptr()),
                    "{} missing",
                    extension.to_string_lossy()
                );
            }
            let egl: Lookup = video::SDL_EGL_GetProcAddress;
            let gl: Lookup = video::SDL_GL_GetProcAddress;
            let query: unsafe extern "C" fn(*mut c_void, i32) -> *const c_char =
                symbol(egl, c"eglQueryString")?;
            let extensions = query(display, EGL_EXTENSIONS);
            ensure!(!extensions.is_null(), "EGL extensions unavailable");
            let extensions = CStr::from_ptr(extensions).to_string_lossy();
            for extension in ["EGL_KHR_image_base", "EGL_EXT_image_dma_buf_import"] {
                ensure!(has_extension(&extensions, extension), "{extension} missing");
            }
            Ok(Self {
                display,
                modifiers: has_extension(&extensions, "EGL_EXT_image_dma_buf_import_modifiers"),
                create_image: symbol(egl, c"eglCreateImageKHR")?,
                destroy_image: symbol(egl, c"eglDestroyImageKHR")?,
                image_target: symbol(gl, c"glEGLImageTargetTexture2DOES")?,
                gen_textures: symbol(gl, c"glGenTextures")?,
                delete_textures: symbol(gl, c"glDeleteTextures")?,
                bind_texture: symbol(gl, c"glBindTexture")?,
                active_texture: symbol(gl, c"glActiveTexture")?,
                get_integer: symbol(gl, c"glGetIntegerv")?,
                get_error: symbol(gl, c"glGetError")?,
            })
        }
    }
    /// SAFETY: renderer thread, its GL context current.
    pub(crate) unsafe fn create_textures(&self) -> [u32; 2] {
        let mut textures = [0; 2];
        unsafe { (self.gen_textures)(2, textures.as_mut_ptr()) };
        textures
    }
    /// SAFETY: as `create_textures`; no SDL texture may still wrap them.
    pub(crate) unsafe fn delete_textures(&self, textures: [u32; 2]) {
        unsafe { (self.delete_textures)(2, textures.as_ptr()) };
    }
    /// Point the two textures at the frame's planes. SDL's cached GL texture binding is
    /// restored before returning.
    /// SAFETY: as `create_textures`; the plane descriptors must be open dmabufs.
    pub(crate) unsafe fn attach(&self, textures: [u32; 2], frame: &DmabufNv12) -> Result<()> {
        ensure!(
            frame.modifier.is_none() || self.modifiers,
            "EGL cannot import a dmabuf with a format modifier"
        );
        // shortcut: each plane is imported as its own single-plane image, which a driver
        // may refuse for a tiled multi-plane buffer (the caller then falls back); import
        // the buffer as one NV12 image with an external-texture shader if that happens
        // on the owner's laptops.
        let attributes = [plane_attributes(frame, 0)?, plane_attributes(frame, 1)?];
        unsafe {
            let mut images = [std::ptr::null_mut(); 2];
            for (image, attributes) in images.iter_mut().zip(&attributes) {
                *image = (self.create_image)(
                    self.display,
                    std::ptr::null_mut(),
                    EGL_LINUX_DMA_BUF_EXT,
                    std::ptr::null_mut(),
                    attributes.as_ptr(),
                );
            }
            let attached = (|| {
                ensure!(
                    images.iter().all(|image| !image.is_null()),
                    "EGL refused the dmabuf"
                );
                let (mut unit, mut bound) = (0, 0);
                (self.get_integer)(GL_ACTIVE_TEXTURE, &mut unit);
                (self.active_texture)(GL_TEXTURE0);
                (self.get_integer)(GL_TEXTURE_BINDING_2D, &mut bound);
                while (self.get_error)() != 0 {}
                for (texture, image) in textures.into_iter().zip(images) {
                    (self.bind_texture)(GL_TEXTURE_2D, texture);
                    (self.image_target)(GL_TEXTURE_2D, image);
                }
                let error = (self.get_error)();
                (self.bind_texture)(GL_TEXTURE_2D, bound as u32);
                (self.active_texture)(unit as u32);
                ensure!(error == 0, "GL refused the dmabuf image: {error:#x}");
                Ok(())
            })();
            // A texture keeps its image's storage after the image handle is destroyed.
            for image in images.into_iter().filter(|image| !image.is_null()) {
                (self.destroy_image)(self.display, image);
            }
            attached
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame() -> DmabufNv12 {
        DmabufNv12 {
            planes: [
                DmabufPlane {
                    fd: 7,
                    offset: 0,
                    stride: 1920,
                },
                DmabufPlane {
                    fd: 7,
                    offset: 1920 * 1088,
                    stride: 1920,
                },
            ],
            modifier: None,
            width: 1920,
            height: 1080,
            colorspace: 0,
        }
    }

    #[test]
    fn planes_import_as_one_and_two_channel_images_at_their_own_size() {
        let y = plane_attributes(&frame(), 0).unwrap();
        assert_eq!(
            y,
            [
                EGL_WIDTH,
                1920,
                EGL_HEIGHT,
                1080,
                EGL_LINUX_DRM_FOURCC_EXT,
                0x2020_3852,
                EGL_DMA_BUF_PLANE0_FD_EXT,
                7,
                EGL_DMA_BUF_PLANE0_OFFSET_EXT,
                0,
                EGL_DMA_BUF_PLANE0_PITCH_EXT,
                1920,
                EGL_NONE
            ]
        );
        let uv = plane_attributes(&frame(), 1).unwrap();
        assert_eq!(
            uv[..6],
            [EGL_WIDTH, 960, EGL_HEIGHT, 540, 0x3271, 0x3838_5247]
        );
        assert_eq!(uv[9], 1920 * 1088);
    }

    #[test]
    fn a_modifier_is_passed_as_two_halves_before_the_terminator() {
        let mut frame = frame();
        frame.modifier = Some(0x0100_0000_0000_0002);
        let y = plane_attributes(&frame, 0).unwrap();
        assert_eq!(
            y[12..],
            [
                EGL_DMA_BUF_PLANE0_MODIFIER_LO_EXT,
                2,
                EGL_DMA_BUF_PLANE0_MODIFIER_HI_EXT,
                0x0100_0000,
                EGL_NONE
            ]
        );
    }

    #[test]
    fn bad_planes_are_refused_before_any_driver_call() {
        for change in [
            (|f: &mut DmabufNv12| f.width = 1921) as fn(&mut DmabufNv12),
            |f| f.height = 0,
            |f| f.width = 8194,
            |f| f.planes[0].fd = -1,
            |f| f.planes[0].stride = 1919,
            |f| f.planes[1].stride = 1919,
            |f| f.planes[1].offset = u32::MAX,
        ] {
            let mut frame = frame();
            change(&mut frame);
            assert!(
                (0..2).any(|plane| plane_attributes(&frame, plane).is_err()),
                "{frame:?}"
            );
        }
    }

    #[test]
    fn extension_names_match_whole_words() {
        let list = "EGL_EXT_image_dma_buf_import_modifiers EGL_KHR_image_base";
        assert!(has_extension(list, "EGL_KHR_image_base"));
        assert!(!has_extension(list, "EGL_EXT_image_dma_buf_import"));
    }
}
