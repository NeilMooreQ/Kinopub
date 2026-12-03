//! libmpv (libmpv-2.dll next to the exe; on macOS libmpv.2.dylib from the
//! app's bundle or Homebrew), loaded at run time: the client API
//! for playback and its OpenGL render API to draw the video under Slint's
//! UI. Only what the player uses is bound; names follow client.h/render.h.
#![allow(non_camel_case_types)]

use std::{
    ffi::{CStr, CString, c_char, c_double, c_int, c_void},
    sync::OnceLock,
};

type Handle = *mut c_void;
type RenderCtx = *mut c_void;

#[repr(C)]
struct mpv_render_param {
    kind: c_int,
    data: *mut c_void,
}

#[repr(C)]
struct mpv_opengl_init_params {
    get_proc_address: extern "C" fn(*mut c_void, *const c_char) -> *mut c_void,
    ctx: *mut c_void,
}

#[repr(C)]
struct mpv_opengl_fbo {
    fbo: c_int,
    w: c_int,
    h: c_int,
    internal_format: c_int,
}

#[repr(C)]
pub struct mpv_event {
    pub event_id: c_int,
    pub error: c_int,
    pub reply_userdata: u64,
    pub data: *mut c_void,
}

#[repr(C)]
pub struct mpv_event_property {
    pub name: *const c_char,
    pub format: c_int,
    pub data: *mut c_void,
}

#[repr(C)]
pub struct mpv_event_end_file {
    pub reason: c_int,
    pub error: c_int,
}

const RENDER_API_TYPE: c_int = 1;
const RENDER_OPENGL_INIT: c_int = 2;
const RENDER_OPENGL_FBO: c_int = 3;
const RENDER_FLIP_Y: c_int = 4;
const RENDER_BLOCK_FOR_TARGET_TIME: c_int = 12;

pub const FORMAT_NONE: c_int = 0;
pub const FORMAT_FLAG: c_int = 3;
pub const FORMAT_DOUBLE: c_int = 5;

pub const EVENT_SHUTDOWN: c_int = 1;
pub const EVENT_END_FILE: c_int = 7;
pub const EVENT_FILE_LOADED: c_int = 8;
pub const EVENT_PLAYBACK_RESTART: c_int = 21;
pub const EVENT_PROPERTY_CHANGE: c_int = 22;
/// mpv_end_file_reason: played to its end; failed.
pub const END_EOF: c_int = 0;
pub const END_ERROR: c_int = 4;

struct Api {
    create: unsafe extern "C" fn() -> Handle,
    initialize: unsafe extern "C" fn(Handle) -> c_int,
    set_option_string: unsafe extern "C" fn(Handle, *const c_char, *const c_char) -> c_int,
    command: unsafe extern "C" fn(Handle, *const *const c_char) -> c_int,
    set_property_string: unsafe extern "C" fn(Handle, *const c_char, *const c_char) -> c_int,
    get_property_string: unsafe extern "C" fn(Handle, *const c_char) -> *mut c_char,
    observe_property: unsafe extern "C" fn(Handle, u64, *const c_char, c_int) -> c_int,
    wait_event: unsafe extern "C" fn(Handle, c_double) -> *mut mpv_event,
    free: unsafe extern "C" fn(*mut c_void),
    error_string: unsafe extern "C" fn(c_int) -> *const c_char,
    render_create: unsafe extern "C" fn(*mut RenderCtx, Handle, *mut mpv_render_param) -> c_int,
    render_set_update_callback: unsafe extern "C" fn(RenderCtx, Option<extern "C" fn(*mut c_void)>, *mut c_void),
    render_update: unsafe extern "C" fn(RenderCtx) -> u64,
    render_render: unsafe extern "C" fn(RenderCtx, *mut mpv_render_param) -> c_int,
    render_report_swap: unsafe extern "C" fn(RenderCtx),
    render_free: unsafe extern "C" fn(RenderCtx),
}

static API: OnceLock<Result<Api, String>> = OnceLock::new();

fn api() -> Result<&'static Api, String> {
    API.get_or_init(load).as_ref().map_err(Clone::clone)
}

/// The table, each function found by `find` (its address, or none).
fn table(find: impl Fn(&'static CStr) -> *mut c_void) -> Result<Api, String> {
    macro_rules! sym {
        ($name:literal) => {{
            let c: &'static CStr = match CStr::from_bytes_with_nul(concat!($name, "\0").as_bytes()) {
                Ok(c) => c,
                Err(_) => unreachable!(),
            };
            let f = find(c);
            if f.is_null() {
                return Err(format!("в libmpv нет {}", $name));
            }
            // SAFETY: the symbol's type is the one in client.h / render.h.
            unsafe { std::mem::transmute::<*mut c_void, _>(f) }
        }};
    }
    Ok(Api {
        create: sym!("mpv_create"),
        initialize: sym!("mpv_initialize"),
        set_option_string: sym!("mpv_set_option_string"),
        command: sym!("mpv_command"),
        set_property_string: sym!("mpv_set_property_string"),
        get_property_string: sym!("mpv_get_property_string"),
        observe_property: sym!("mpv_observe_property"),
        wait_event: sym!("mpv_wait_event"),
        free: sym!("mpv_free"),
        error_string: sym!("mpv_error_string"),
        render_create: sym!("mpv_render_context_create"),
        render_set_update_callback: sym!("mpv_render_context_set_update_callback"),
        render_update: sym!("mpv_render_context_update"),
        render_render: sym!("mpv_render_context_render"),
        render_report_swap: sym!("mpv_render_context_report_swap"),
        render_free: sym!("mpv_render_context_free"),
    })
}

/// libmpv-2.dll from the exe's folder, its dependencies from there or
/// System32 (not from PATH or the working directory).
#[cfg(windows)]
fn load() -> Result<Api, String> {
    use windows_sys::Win32::{
        Foundation::GetLastError,
        System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_APPLICATION_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW},
    };
    let name: Vec<u16> = "libmpv-2.dll".encode_utf16().chain([0]).collect();
    // SAFETY: a NUL-terminated name; the library stays loaded for the run.
    let lib = unsafe {
        LoadLibraryExW(name.as_ptr(), std::ptr::null_mut(), LOAD_LIBRARY_SEARCH_APPLICATION_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32)
    };
    if lib.is_null() {
        return Err(format!("libmpv-2.dll не загрузилась (ошибка {})", unsafe { GetLastError() }));
    }
    // SAFETY: a NUL-terminated name in a library loaded for the run.
    table(|name| unsafe { GetProcAddress(lib, name.as_ptr().cast()) }.map_or(std::ptr::null_mut(), |f| f as *mut c_void))
}

/// libmpv.2.dylib: next to the binary, in the bundle's Frameworks, then
/// Homebrew's (Apple silicon, then Intel). Full paths only.
#[cfg(target_os = "macos")]
fn load() -> Result<Api, String> {
    const NAME: &str = "libmpv.2.dylib";
    let mut places = Vec::new();
    if let Some(dir) = std::env::current_exe().ok().and_then(|e| e.parent().map(std::path::Path::to_path_buf)) {
        places.push(dir.join(NAME));
        places.push(dir.join("../Frameworks").join(NAME));
    }
    places.push(std::path::PathBuf::from("/opt/homebrew/lib").join(NAME));
    places.push(std::path::PathBuf::from("/usr/local/lib").join(NAME));
    let mut why = String::from("libmpv не найдена (brew install mpv)");
    for p in places.iter().filter(|p| p.exists()) {
        let path = CString::new(p.to_string_lossy().as_bytes()).unwrap_or_default();
        // SAFETY: a NUL-terminated path; the library stays loaded for the run.
        let lib = unsafe { libc::dlopen(path.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
        if lib.is_null() {
            why = format!("libmpv не загрузилась: {}", unsafe { CStr::from_ptr(libc::dlerror()) }.to_string_lossy());
            continue;
        }
        // SAFETY: a NUL-terminated name in a library loaded for the run.
        return table(|name| unsafe { libc::dlsym(lib, name.as_ptr()) });
    }
    Err(why)
}

fn cstr(s: &str) -> CString {
    CString::new(s.replace('\0', "")).unwrap_or_default()
}

/// One mpv instance for the app's run. The client API is thread-safe.
pub struct Mpv {
    api: &'static Api,
    h: Handle,
}

// SAFETY: libmpv's client API may be called from any thread.
unsafe impl Send for Mpv {}
unsafe impl Sync for Mpv {}

impl Mpv {
    pub fn new(options: &[(&str, &str)]) -> Result<Self, String> {
        let api = api()?;
        let h = unsafe { (api.create)() };
        if h.is_null() {
            return Err("mpv_create не удался".into());
        }
        let mpv = Self { api, h };
        for (k, v) in options {
            let (k, v) = (cstr(k), cstr(v));
            let r = unsafe { (api.set_option_string)(h, k.as_ptr(), v.as_ptr()) };
            if r < 0 {
                eprintln!("mpv option {k:?}: {}", mpv.error(r));
            }
        }
        let r = unsafe { (api.initialize)(h) };
        if r < 0 {
            return Err(format!("mpv_initialize: {}", mpv.error(r)));
        }
        Ok(mpv)
    }

    fn error(&self, code: c_int) -> String {
        unsafe { CStr::from_ptr((self.api.error_string)(code)) }.to_string_lossy().into_owned()
    }

    pub fn command(&self, args: &[&str]) -> Result<(), String> {
        let owned: Vec<CString> = args.iter().map(|a| cstr(a)).collect();
        let mut ptrs: Vec<*const c_char> = owned.iter().map(|c| c.as_ptr()).collect();
        ptrs.push(std::ptr::null());
        let r = unsafe { (self.api.command)(self.h, ptrs.as_ptr()) };
        if r < 0 { Err(format!("{}: {}", args.first().unwrap_or(&""), self.error(r))) } else { Ok(()) }
    }

    pub fn set(&self, name: &str, value: &str) {
        let (n, v) = (cstr(name), cstr(value));
        let r = unsafe { (self.api.set_property_string)(self.h, n.as_ptr(), v.as_ptr()) };
        if r < 0 {
            eprintln!("mpv set {name}={value}: {}", self.error(r));
        }
    }

    pub fn get(&self, name: &str) -> Option<String> {
        let n = cstr(name);
        let p = unsafe { (self.api.get_property_string)(self.h, n.as_ptr()) };
        if p.is_null() {
            return None;
        }
        let s = unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned();
        unsafe { (self.api.free)(p.cast()) };
        Some(s)
    }

    pub fn observe(&self, id: u64, name: &str, format: c_int) {
        let n = cstr(name);
        unsafe { (self.api.observe_property)(self.h, id, n.as_ptr(), format) };
    }

    /// The next event (blocks up to `timeout` s); for the event thread only.
    pub fn wait_event(&self, timeout: f64) -> Option<&mpv_event> {
        let e = unsafe { (self.api.wait_event)(self.h, timeout) };
        // SAFETY: valid until the next wait_event on this handle.
        unsafe { e.as_ref() }.filter(|e| e.event_id != 0)
    }

    /// The render context for the current OpenGL context (call while it is
    /// current: in Slint's rendering notifier).
    pub fn render_context(&'static self, get_proc_address: &dyn Fn(&CStr) -> *const c_void) -> Result<Render, String> {
        extern "C" fn gpa(ctx: *mut c_void, name: *const c_char) -> *mut c_void {
            // SAFETY: ctx is the `&&dyn Fn` below, alive during render_create
            // (the only time mpv calls this).
            let f = unsafe { &*(ctx as *const &dyn Fn(&CStr) -> *const c_void) };
            f(unsafe { CStr::from_ptr(name) }) as *mut c_void
        }
        let mut init = mpv_opengl_init_params { get_proc_address: gpa, ctx: (&get_proc_address as *const &dyn Fn(&CStr) -> *const c_void) as *mut c_void };
        let kind = c"opengl";
        let mut params = [
            mpv_render_param { kind: RENDER_API_TYPE, data: kind.as_ptr() as *mut c_void },
            mpv_render_param { kind: RENDER_OPENGL_INIT, data: (&mut init as *mut mpv_opengl_init_params).cast() },
            mpv_render_param { kind: 0, data: std::ptr::null_mut() },
        ];
        let mut ctx: RenderCtx = std::ptr::null_mut();
        let r = unsafe { (self.api.render_create)(&mut ctx, self.h, params.as_mut_ptr()) };
        if r < 0 {
            return Err(format!("mpv render: {}", self.error(r)));
        }
        Ok(Render { api: self.api, ctx })
    }
}

impl Drop for Mpv {
    fn drop(&mut self) {
        // The app's mpv lives for the run; nothing to tear down early.
    }
}

/// mpv drawing into the current OpenGL context.
pub struct Render {
    api: &'static Api,
    ctx: RenderCtx,
}

impl Render {
    /// `f` runs on mpv's thread whenever a new frame is due.
    pub fn on_update(&self, f: fn()) {
        extern "C" fn cb(data: *mut c_void) {
            // SAFETY: data is the `fn()` given below.
            let f: fn() = unsafe { std::mem::transmute(data) };
            f();
        }
        unsafe { (self.api.render_set_update_callback)(self.ctx, Some(cb), f as *mut c_void) };
    }

    /// What changed since the last draw (bit 0: a new frame is due).
    pub fn update(&self) -> u64 {
        unsafe { (self.api.render_update)(self.ctx) }
    }

    /// Draws the current frame into framebuffer `fbo`, `w`×`h` px (OpenGL's
    /// own orientation: bottom row first).
    pub fn draw(&self, fbo: u32, w: i32, h: i32) {
        // Never wait for the frame's moment here: this is the UI's thread
        // (waiting held every UI frame to the video's, ~40 ms).
        self.draw_with(fbo, w, h, false, false);
    }

    /// Draws into framebuffer `fbo`: `top_first` puts the picture's top row
    /// first (for an image read as rows from the top); `wait` holds until
    /// the frame's moment (a thread of its own only).
    pub fn draw_with(&self, fbo: u32, w: i32, h: i32, top_first: bool, wait: bool) {
        let mut target = mpv_opengl_fbo { fbo: fbo as c_int, w, h, internal_format: 0 };
        let mut flip: c_int = c_int::from(top_first);
        let mut block: c_int = c_int::from(wait);
        let mut params = [
            mpv_render_param { kind: RENDER_OPENGL_FBO, data: (&mut target as *mut mpv_opengl_fbo).cast() },
            mpv_render_param { kind: RENDER_FLIP_Y, data: (&mut flip as *mut c_int).cast() },
            mpv_render_param { kind: RENDER_BLOCK_FOR_TARGET_TIME, data: (&mut block as *mut c_int).cast() },
            mpv_render_param { kind: 0, data: std::ptr::null_mut() },
        ];
        let r = unsafe { (self.api.render_render)(self.ctx, params.as_mut_ptr()) };
        if r < 0 {
            eprintln!("mpv render: {r}");
        }
    }

    pub fn swapped(&self) {
        unsafe { (self.api.render_report_swap)(self.ctx) };
    }
}

impl Drop for Render {
    fn drop(&mut self) {
        // With the OpenGL context current (Slint's teardown notification).
        unsafe { (self.api.render_set_update_callback)(self.ctx, None, std::ptr::null_mut()) };
        unsafe { (self.api.render_free)(self.ctx) };
    }
}

/// A property change's value as f64 (doubles) or 0/1 (flags); NaN when
/// the property has none now.
pub fn property_value(p: &mpv_event_property) -> Option<f64> {
    if p.data.is_null() {
        return Some(f64::NAN);
    }
    match p.format {
        FORMAT_DOUBLE => Some(unsafe { *(p.data as *const f64) }),
        FORMAT_FLAG => Some(f64::from(unsafe { *(p.data as *const c_int) })),
        _ => None,
    }
}
