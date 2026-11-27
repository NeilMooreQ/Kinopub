//! The few OpenGL calls the video needs: a texture with a framebuffer for
//! mpv to draw a frame into, which Slint then shows as an image anywhere
//! (the player, a banner, a card). Loaded from Slint's context.
use std::ffi::{CStr, c_void};

type GenFn = unsafe extern "system" fn(i32, *mut u32);
type DelFn = unsafe extern "system" fn(i32, *const u32);
type BindFn = unsafe extern "system" fn(u32, u32);
type TexImage = unsafe extern "system" fn(u32, i32, i32, i32, i32, i32, u32, u32, *const c_void);
type TexParam = unsafe extern "system" fn(u32, u32, i32);
type FbTex = unsafe extern "system" fn(u32, u32, u32, u32, i32);
type GetInt = unsafe extern "system" fn(u32, *mut i32);
type Viewport = unsafe extern "system" fn(i32, i32, i32, i32);
type PixelStore = unsafe extern "system" fn(u32, i32);
type Disable = unsafe extern "system" fn(u32);
type ReadPixels = unsafe extern "system" fn(i32, i32, i32, i32, u32, u32, *mut c_void);

pub struct Gl {
    gen_textures: GenFn,
    delete_textures: DelFn,
    bind_texture: BindFn,
    tex_image: TexImage,
    tex_param: TexParam,
    gen_framebuffers: GenFn,
    delete_framebuffers: DelFn,
    bind_framebuffer: BindFn,
    framebuffer_texture: FbTex,
    get_integer: GetInt,
    viewport: Viewport,
    pixel_store: PixelStore,
    bind_buffer: BindFn,
    disable: Disable,
    read_pixels: ReadPixels,
}

const TEXTURE_2D: u32 = 0x0DE1;
const FRAMEBUFFER: u32 = 0x8D40;
const FRAMEBUFFER_BINDING: u32 = 0x8CA6;
const TEXTURE_BINDING_2D: u32 = 0x8069;
const VIEWPORT: u32 = 0x0BA2;
const COLOR_ATTACHMENT0: u32 = 0x8CE0;
const RGBA8: i32 = 0x8058;
const RGBA: u32 = 0x1908;
const UNSIGNED_BYTE: u32 = 0x1401;
const LINEAR: i32 = 0x2601;
const CLAMP_TO_EDGE: i32 = 0x812F;

impl Gl {
    /// The functions, from the context current now (in Slint's notifier).
    pub fn load(gpa: &dyn Fn(&CStr) -> *const c_void) -> Option<Self> {
        macro_rules! f {
            ($name:literal) => {{
                let p = gpa(unsafe { CStr::from_bytes_with_nul_unchecked(concat!($name, "\0").as_bytes()) });
                if p.is_null() {
                    return None;
                }
                // SAFETY: the function's OpenGL signature.
                unsafe { std::mem::transmute(p) }
            }};
        }
        Some(Self {
            gen_textures: f!("glGenTextures"),
            delete_textures: f!("glDeleteTextures"),
            bind_texture: f!("glBindTexture"),
            tex_image: f!("glTexImage2D"),
            tex_param: f!("glTexParameteri"),
            gen_framebuffers: f!("glGenFramebuffers"),
            delete_framebuffers: f!("glDeleteFramebuffers"),
            bind_framebuffer: f!("glBindFramebuffer"),
            framebuffer_texture: f!("glFramebufferTexture2D"),
            get_integer: f!("glGetIntegerv"),
            viewport: f!("glViewport"),
            pixel_store: f!("glPixelStorei"),
            bind_buffer: f!("glBindBuffer"),
            disable: f!("glDisable"),
            read_pixels: f!("glReadPixels"),
        })
    }
}

/// A texture to draw a video frame into.
pub struct Frame {
    pub fbo: u32,
    pub tex: u32,
    pub w: u32,
    pub h: u32,
}

impl Frame {
    pub fn new(gl: &Gl, w: u32, h: u32) -> Self {
        let (mut tex, mut fbo) = (0u32, 0u32);
        // SAFETY: plain OpenGL calls on the current context; state restored.
        unsafe {
            let mut old_tex = 0;
            let mut old_fbo = 0;
            (gl.get_integer)(TEXTURE_BINDING_2D, &mut old_tex);
            (gl.get_integer)(FRAMEBUFFER_BINDING, &mut old_fbo);
            (gl.gen_textures)(1, &mut tex);
            (gl.bind_texture)(TEXTURE_2D, tex);
            (gl.tex_image)(TEXTURE_2D, 0, RGBA8, w as i32, h as i32, 0, RGBA, UNSIGNED_BYTE, std::ptr::null());
            for (k, v) in [(0x2801, LINEAR), (0x2800, LINEAR), (0x2802, CLAMP_TO_EDGE), (0x2803, CLAMP_TO_EDGE)] {
                (gl.tex_param)(TEXTURE_2D, k, v);
            }
            (gl.gen_framebuffers)(1, &mut fbo);
            (gl.bind_framebuffer)(FRAMEBUFFER, fbo);
            (gl.framebuffer_texture)(FRAMEBUFFER, COLOR_ATTACHMENT0, TEXTURE_2D, tex, 0);
            (gl.bind_framebuffer)(FRAMEBUFFER, old_fbo as u32);
            (gl.bind_texture)(TEXTURE_2D, old_tex as u32);
        }
        Self { fbo, tex, w, h }
    }

    pub fn delete(&self, gl: &Gl) {
        unsafe {
            (gl.delete_framebuffers)(1, &self.fbo);
            (gl.delete_textures)(1, &self.tex);
        }
    }
}

/// Runs `draw` with the state mpv expects, then gives Slint its own back:
/// the framebuffer, the viewport, the pixel-store settings femtovg relies
/// on being as it left them.
pub fn around(gl: &Gl, draw: impl FnOnce()) {
    unsafe {
        let mut fbo = 0;
        let mut vp = [0i32; 4];
        (gl.get_integer)(FRAMEBUFFER_BINDING, &mut fbo);
        (gl.get_integer)(VIEWPORT, vp.as_mut_ptr());
        for name in [0x0CF2, 0x0CF3, 0x0CF4, 0x806D, 0x806E] {
            (gl.pixel_store)(name, 0);
        }
        (gl.pixel_store)(0x0CF5, 4);
        (gl.bind_buffer)(0x88EC, 0);
        (gl.bind_buffer)(0x88EB, 0);
        (gl.disable)(0x0C11);
        draw();
        (gl.bind_framebuffer)(FRAMEBUFFER, fbo as u32);
        (gl.viewport)(vp[0], vp[1], vp[2], vp[3]);
    }
}

/// Black bars baked into the picture (a wide film inside a 16:9 trailer):
/// rows (top, bottom) of `frame` that are black in three columns.
pub fn bars(gl: &Gl, frame: &Frame) -> (u32, u32) {
    let h = frame.h as usize;
    let mut cols = Vec::new();
    unsafe {
        let mut old = 0;
        (gl.get_integer)(FRAMEBUFFER_BINDING, &mut old);
        (gl.bind_framebuffer)(FRAMEBUFFER, frame.fbo);
        (gl.pixel_store)(0x0D05, 1); // PACK_ALIGNMENT
        for x in [frame.w / 4, frame.w / 2, frame.w * 3 / 4] {
            let mut px = vec![0u8; h * 4];
            (gl.read_pixels)(x as i32, 0, 1, h as i32, RGBA, UNSIGNED_BYTE, px.as_mut_ptr().cast());
            cols.push(px);
        }
        (gl.pixel_store)(0x0D05, 4);
        (gl.bind_framebuffer)(FRAMEBUFFER, old as u32);
    }
    let dark = |row: usize| cols.iter().all(|c| c[row * 4] < 20 && c[row * 4 + 1] < 20 && c[row * 4 + 2] < 20);
    let top = (0..h).take_while(|&y| dark(y)).count();
    if top == h {
        return (0, 0); // all black: a fade, not bars
    }
    let bottom = (0..h).rev().take_while(|&y| dark(y)).count();
    (top as u32, bottom as u32)
}

/// The whole frame's pixels, RGBA, rows from the texture's first (the
/// picture's top as the UI shows it).
pub fn read_rgba(gl: &Gl, frame: &Frame) -> Vec<u8> {
    let mut px = vec![0u8; (frame.w * frame.h * 4) as usize];
    unsafe {
        let mut old = 0;
        (gl.get_integer)(FRAMEBUFFER_BINDING, &mut old);
        (gl.bind_framebuffer)(FRAMEBUFFER, frame.fbo);
        (gl.pixel_store)(0x0D05, 1);
        (gl.read_pixels)(0, 0, frame.w as i32, frame.h as i32, RGBA, UNSIGNED_BYTE, px.as_mut_ptr().cast());
        (gl.pixel_store)(0x0D05, 4);
        (gl.bind_framebuffer)(FRAMEBUFFER, old as u32);
    }
    px
}
