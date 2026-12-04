//! Picture in picture on macOS: the system's own floating video (AVKit),
//! with its play, skip and «back to the app» buttons. While it shows, mpv
//! draws on a thread of its own into IOSurface-backed frames handed to an
//! `AVSampleBufferDisplayLayer` (the window's drawing gives its renderer up
//! for that time: mpv has one at a time); the player shows a note in place
//! of the picture. Closing the window leaves the video playing in its
//! corner; the PiP window's «back» button brings the window forward.
use crate::App;
use slint::ComponentHandle;
use objc2::{
    Encode, Encoding, MainThreadMarker, MainThreadOnly, RefEncode,
    rc::Retained,
    runtime::{AnyClass, AnyObject, AnyProtocol, Bool, ClassBuilder, Sel},
    sel,
};
use std::{
    cell::{Cell, RefCell},
    ffi::{CStr, c_void},
    rc::Rc,
    sync::{
        Condvar, Mutex,
        atomic::{AtomicBool, AtomicU8, AtomicU32, Ordering},
    },
    time::Duration,
};

#[derive(Default)]
pub struct State {
    /// Every half second while it shows: the system told of pauses and
    /// seeks, the frames' size kept to the video's.
    tick: slint::Timer,
    /// The wait for AVKit to be ready to start.
    start: slint::Timer,
}

/// Who draws mpv's picture: the window, or the PiP thread (asked for,
/// given, asked back).
const WINDOW: u8 = 0;
const WANTED: u8 = 1;
const GIVEN: u8 = 2;
const BACK: u8 = 3;
static OWNER: AtomicU8 = AtomicU8::new(WINDOW);
/// PiP asked for or showing (until it is fully over).
static ACTIVE: AtomicBool = AtomicBool::new(false);
/// The video's size, px (frames are made in its shape).
static VIDEO_W: AtomicU32 = AtomicU32::new(1280);
static VIDEO_H: AtomicU32 = AtomicU32::new(720);
/// Frames handed to the layer since PiP was asked for (it starts after one).
static FRAMES: AtomicU32 = AtomicU32::new(0);
/// The window's OpenGL context (Slint's), as last seen drawing.
static WINDOW_GL: std::sync::atomic::AtomicPtr<c_void> = std::sync::atomic::AtomicPtr::new(std::ptr::null_mut());
/// The video track while a renderer is swapped (mpv turns video off as one
/// goes: it is picked again once the next one is made).
static VID: Mutex<Option<String>> = Mutex::new(None);
/// A new frame is due (mpv's update callback) and the thread's wake.
static DUE: Mutex<bool> = Mutex::new(false);
static WAKE: Condvar = Condvar::new();

/// The widest frame made for the small window, px.
const MAX_W: u32 = 1280;

// ---- CoreFoundation, CoreVideo, CoreMedia, OpenGL ----

type CFTypeRef = *const c_void;
type CFDictionaryRef = *mut c_void;
type CVPixelBufferRef = *mut c_void;
type CVPixelBufferPoolRef = *mut c_void;
type CGLContextObj = *mut c_void;
type CGLPixelFormatObj = *mut c_void;
type CMClockRef = *mut c_void;

#[repr(C)]
pub struct OpaqueCMTimebase {
    _p: [u8; 0],
}
unsafe impl RefEncode for OpaqueCMTimebase {
    const ENCODING_REF: Encoding = Encoding::Pointer(&Encoding::Struct("OpaqueCMTimebase", &[]));
}
#[repr(C)]
pub struct OpaqueCMSampleBuffer {
    _p: [u8; 0],
}
unsafe impl RefEncode for OpaqueCMSampleBuffer {
    const ENCODING_REF: Encoding = Encoding::Pointer(&Encoding::Struct("opaqueCMSampleBuffer", &[]));
}
type CMTimebaseRef = *mut OpaqueCMTimebase;
type CMSampleBufferRef = *mut OpaqueCMSampleBuffer;

#[repr(C)]
#[derive(Clone, Copy)]
struct CMTime {
    value: i64,
    timescale: i32,
    flags: u32,
    epoch: i64,
}
unsafe impl Encode for CMTime {
    const ENCODING: Encoding = Encoding::Struct("?", &[Encoding::LongLong, Encoding::Int, Encoding::UInt, Encoding::LongLong]);
}
#[repr(C)]
#[derive(Clone, Copy)]
struct CMTimeRange {
    start: CMTime,
    duration: CMTime,
}
unsafe impl Encode for CMTimeRange {
    const ENCODING: Encoding = Encoding::Struct("?", &[CMTime::ENCODING, CMTime::ENCODING]);
}
#[repr(C)]
#[derive(Clone, Copy)]
struct CMVideoDimensions {
    width: i32,
    height: i32,
}
unsafe impl Encode for CMVideoDimensions {
    const ENCODING: Encoding = Encoding::Struct("?", &[Encoding::Int, Encoding::Int]);
}
#[repr(C)]
struct CMSampleTimingInfo {
    duration: CMTime,
    presentation: CMTime,
    decode: CMTime,
}

const INVALID: CMTime = CMTime { value: 0, timescale: 0, flags: 0, epoch: 0 };

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFBooleanTrue: CFTypeRef;
    static kCFTypeDictionaryKeyCallBacks: c_void;
    static kCFTypeDictionaryValueCallBacks: c_void;
    fn CFRelease(cf: CFTypeRef);
    fn CFDictionaryCreateMutable(a: CFTypeRef, cap: isize, k: *const c_void, v: *const c_void) -> CFDictionaryRef;
    fn CFDictionarySetValue(d: CFDictionaryRef, k: CFTypeRef, v: CFTypeRef);
    fn CFNumberCreate(a: CFTypeRef, kind: isize, value: *const c_void) -> CFTypeRef;
    fn CFArrayGetValueAtIndex(a: CFTypeRef, i: isize) -> CFDictionaryRef;
}

#[link(name = "CoreVideo", kind = "framework")]
unsafe extern "C" {
    static kCVPixelBufferPixelFormatTypeKey: CFTypeRef;
    static kCVPixelBufferWidthKey: CFTypeRef;
    static kCVPixelBufferHeightKey: CFTypeRef;
    static kCVPixelBufferIOSurfacePropertiesKey: CFTypeRef;
    static kCVPixelBufferOpenGLCompatibilityKey: CFTypeRef;
    fn CVPixelBufferPoolCreate(a: CFTypeRef, pool_attrs: CFDictionaryRef, attrs: CFDictionaryRef, out: *mut CVPixelBufferPoolRef) -> i32;
    fn CVPixelBufferPoolCreatePixelBuffer(a: CFTypeRef, pool: CVPixelBufferPoolRef, out: *mut CVPixelBufferRef) -> i32;
    fn CVPixelBufferGetIOSurface(pb: CVPixelBufferRef) -> *mut c_void;
    fn CVPixelBufferLockBaseAddress(pb: CVPixelBufferRef, flags: u64) -> i32;
    fn CVPixelBufferUnlockBaseAddress(pb: CVPixelBufferRef, flags: u64) -> i32;
    fn CVPixelBufferGetBaseAddress(pb: CVPixelBufferRef) -> *const u8;
    fn CVPixelBufferGetBytesPerRow(pb: CVPixelBufferRef) -> usize;
}

#[link(name = "CoreMedia", kind = "framework")]
unsafe extern "C" {
    static kCMSampleAttachmentKey_DisplayImmediately: CFTypeRef;
    fn CMClockGetHostTimeClock() -> CMClockRef;
    fn CMClockGetTime(clock: CMClockRef) -> CMTime;
    fn CMTimebaseCreateWithSourceClock(a: CFTypeRef, clock: CMClockRef, out: *mut CMTimebaseRef) -> i32;
    fn CMTimebaseSetTime(tb: CMTimebaseRef, t: CMTime) -> i32;
    fn CMTimebaseSetRate(tb: CMTimebaseRef, rate: f64) -> i32;
    fn CMTimebaseGetTime(tb: CMTimebaseRef) -> CMTime;
    fn CMTimeMakeWithSeconds(seconds: f64, scale: i32) -> CMTime;
    fn CMTimeGetSeconds(t: CMTime) -> f64;
    fn CMVideoFormatDescriptionCreateForImageBuffer(a: CFTypeRef, pb: CVPixelBufferRef, out: *mut CFTypeRef) -> i32;
    fn CMSampleBufferCreateReadyWithImageBuffer(
        a: CFTypeRef,
        pb: CVPixelBufferRef,
        format: CFTypeRef,
        timing: *const CMSampleTimingInfo,
        out: *mut CMSampleBufferRef,
    ) -> i32;
    fn CMSampleBufferGetSampleAttachmentsArray(sb: CMSampleBufferRef, create: u8) -> CFTypeRef;
}

#[link(name = "OpenGL", kind = "framework")]
unsafe extern "C" {
    fn CGLChoosePixelFormat(attrs: *const i32, pix: *mut CGLPixelFormatObj, n: *mut i32) -> i32;
    fn CGLCreateContext(pix: CGLPixelFormatObj, share: CGLContextObj, ctx: *mut CGLContextObj) -> i32;
    fn CGLDestroyPixelFormat(pix: CGLPixelFormatObj) -> i32;
    fn CGLDestroyContext(ctx: CGLContextObj) -> i32;
    fn CGLSetCurrentContext(ctx: CGLContextObj) -> i32;
    fn CGLGetCurrentContext() -> CGLContextObj;
    fn CGLTexImageIOSurface2D(ctx: CGLContextObj, target: u32, internal: u32, w: i32, h: i32, format: u32, kind: u32, surface: *mut c_void, plane: u32) -> i32;
    fn glGenTextures(n: i32, out: *mut u32);
    fn glDeleteTextures(n: i32, t: *const u32);
    fn glBindTexture(target: u32, t: u32);
    fn glGenFramebuffers(n: i32, out: *mut u32);
    fn glDeleteFramebuffers(n: i32, f: *const u32);
    fn glBindFramebuffer(target: u32, f: u32);
    fn glFramebufferTexture2D(target: u32, attachment: u32, textarget: u32, t: u32, level: i32);
    fn glFlush();
    fn glEnable(cap: u32);
    fn glDisable(cap: u32);
    fn glScissor(x: i32, y: i32, w: i32, h: i32);
    fn glClearColor(r: f32, g: f32, b: f32, a: f32);
    fn glClear(mask: u32);
}

#[link(name = "AVKit", kind = "framework")]
unsafe extern "C" {}
#[link(name = "AVFoundation", kind = "framework")]
unsafe extern "C" {}

const GL_TEXTURE_RECTANGLE: u32 = 0x84F5;
const GL_FRAMEBUFFER: u32 = 0x8D40;
const GL_COLOR_ATTACHMENT0: u32 = 0x8CE0;
const GL_RGBA: u32 = 0x1908;
const GL_BGRA: u32 = 0x80E1;
const GL_UNSIGNED_INT_8_8_8_8_REV: u32 = 0x8367;

/// A layer the drawing thread hands frames to, and its clock (null: the
/// host's). Both are safe to use from any thread and outlive the thread.
#[derive(Clone, Copy)]
pub(crate) struct Shared(*mut c_void, CMTimebaseRef);
unsafe impl Send for Shared {}

impl Shared {
    /// `layer` (an AVSampleBufferDisplayLayer kept alive by its owner).
    pub(crate) fn layer(layer: &AnyObject) -> Self {
        Self((layer as *const AnyObject).cast_mut().cast(), std::ptr::null_mut())
    }
}

/// Where the drawing thread's frames go now (PiP's layer, or the window's
/// own video layer: `stage`); switched without a new renderer.
static TARGET: Mutex<Option<Shared>> = Mutex::new(None);
/// A frame wanted at once (a new target), new in mpv or not.
static FORCE: AtomicBool = AtomicBool::new(false);

/// mpv's drawing to `target`, on the thread (started, the window's renderer
/// taken, if not running). False: the thread is just ending; again later.
pub(crate) fn claim(app: &Rc<App>, target: Shared) -> bool {
    match OWNER.load(Ordering::Acquire) {
        BACK => false,
        WINDOW => {
            *TARGET.lock().unwrap() = Some(target);
            FORCE.store(true, Ordering::Relaxed);
            FRAMES.store(0, Ordering::Relaxed);
            OWNER.store(WANTED, Ordering::Release);
            std::thread::Builder::new().name("video".into()).spawn(draw_thread).ok();
            take_from_window(app);
            true
        }
        _ => {
            *TARGET.lock().unwrap() = Some(target);
            FORCE.store(true, Ordering::Relaxed);
            wake();
            true
        }
    }
}

/// mpv's drawing back to the window's own renderer.
pub(crate) fn release() {
    if matches!(OWNER.load(Ordering::Acquire), WANTED | GIVEN) {
        OWNER.store(BACK, Ordering::Release);
        wake();
    }
}

/// Frames handed to a layer since the thread started.
pub(crate) fn frames() -> u32 {
    FRAMES.load(Ordering::Relaxed)
}

thread_local! {
    /// AVKit's controller, the layer it takes the video from (in a view
    /// of the window's), the delegate, the layer's clock.
    static KIT: RefCell<Option<Kit>> = const { RefCell::new(None) };
    /// The window's «back» was pressed (the window is not paused after).
    static RESTORED: Cell<bool> = const { Cell::new(false) };
    /// The last pause told to the system.
    static PAUSED: Cell<Option<bool>> = const { Cell::new(None) };
}

struct Kit {
    controller: Retained<AnyObject>,
    layer: Retained<AnyObject>,
    /// A see-through window over the picture, the pointer passing through
    /// it, that holds the layer while PiP comes, shows and goes (in the main
    /// window's OpenGL view AVKit could not place it: it showed it unscaled).
    overlay: Retained<objc2_app_kit::NSWindow>,
    _delegate: Retained<AnyObject>,
    timebase: CMTimebaseRef,
}

fn mpv() -> Option<&'static crate::mpv::Mpv> {
    crate::player::engine::mpv_get().ok()
}

fn number(name: &str) -> Option<f64> {
    mpv()?.get(name)?.parse().ok().filter(|v: &f64| v.is_finite())
}

fn paused() -> bool {
    mpv().and_then(|m| m.get("pause")).is_some_and(|v| v == "yes")
}

/// In PiP (or on the way in or out).
pub fn active() -> bool {
    ACTIVE.load(Ordering::Relaxed)
}

/// The window's drawing should give mpv's renderer up (asked by the PiP
/// thread), or not draw the video at all (the thread has it).
pub fn renders_elsewhere() -> bool {
    matches!(OWNER.load(Ordering::Acquire), WANTED | GIVEN)
}

/// The window's drawing gave its renderer up: the thread may make its own.
pub fn handed_over() {
    if OWNER.compare_exchange(WANTED, GIVEN, Ordering::AcqRel, Ordering::Acquire).is_ok() {
        wake();
    }
}

/// In the window's drawing: its OpenGL context noted.
pub fn note_gl() {
    WINDOW_GL.store(unsafe { CGLGetCurrentContext() }, Ordering::Relaxed);
}

/// The window's renderer dropped now, its context made current for that
/// (a window out of sight draws nothing: its next frame may never come).
fn take_from_window(app: &Rc<App>) {
    let ctx = WINDOW_GL.load(Ordering::Relaxed);
    if ctx.is_null() {
        return;
    }
    keep_vid();
    unsafe {
        let was = CGLGetCurrentContext();
        CGLSetCurrentContext(ctx);
        crate::player::drop_render(app);
        CGLSetCurrentContext(was);
    }
    handed_over();
}

fn keep_vid() {
    let vid = mpv().and_then(|m| m.get("vid")).filter(|v| v != "no");
    if vid.is_some() {
        *VID.lock().unwrap() = vid;
    }
}

/// The video track picked again (a renderer was just made).
fn restore_vid() {
    if let (Some(vid), Some(m)) = (VID.lock().unwrap().take(), mpv()) {
        m.set("vid", &vid);
        // mpv's own resync («refresh seek») fails on a stream: without a
        // seek of ours the video never starts again (paused: no frame).
        let _ = m.command(&["seek", "0", "relative+exact"]);
    }
}

/// The window made its renderer (after PiP): the video back on.
pub fn window_renderer_made() {
    restore_vid();
}

fn wake() {
    *DUE.lock().unwrap() = true;
    WAKE.notify_all();
}

pub fn toggle(app: &Rc<App>) {
    if active() { leave(app) } else { enter(app) }
}

fn enter(app: &Rc<App>) {
    let Some(ui) = app.ui.upgrade() else { return };
    if !crate::player::playing(app) || OWNER.load(Ordering::Acquire) == BACK {
        return;
    }
    if ui.get_player_fullscreen() {
        crate::chrome::set_bare(false);
        crate::chrome::full_screen(false, true);
        ui.set_player_fullscreen(false);
    }
    if KIT.with(|k| k.borrow().is_none()) {
        match make() {
            Some(kit) => KIT.with(|k| *k.borrow_mut() = Some(kit)),
            None => {
                eprintln!("pip: AVKit's picture in picture is not available");
                return;
            }
        }
    }
    ACTIVE.store(true, Ordering::Relaxed);
    RESTORED.set(false);
    PAUSED.set(None);
    sizes(app);
    sync();
    KIT.with(|k| {
        if let Some(kit) = k.borrow().as_ref() {
            cover(kit, true);
        }
    });
    // The frames to PiP's layer (from the window's renderer, or from the
    // window's own video layer).
    let shared = KIT.with(|k| k.borrow().as_ref().map(|kit| Shared(Retained::as_ptr(&kit.layer).cast_mut().cast(), kit.timebase)));
    let Some(shared) = shared else { return };
    FRAMES.store(0, Ordering::Relaxed);
    if !claim(app, shared) {
        ACTIVE.store(false, Ordering::Relaxed);
        return;
    }
    ui.window().request_redraw();
    ui.set_pip_native(true);
    app.pip.tick.start(slint::TimerMode::Repeated, Duration::from_millis(200), || {
        crate::with_app(|app| {
            sizes(app);
            sync();
        });
        fit_panel();
    });
    // AVKit starts once it has a frame (a few tenths of a second).
    let started = std::time::Instant::now();
    app.pip.start.start(slint::TimerMode::Repeated, Duration::from_millis(50), move || {
        let possible = KIT.with(|k| {
            k.borrow().as_ref().map(|kit| {
                let yes: Bool = unsafe { objc2::msg_send![&*kit.controller, isPictureInPicturePossible] };
                let yes = Bool::new(yes.as_bool() && FRAMES.load(Ordering::Relaxed) > 0);
                if yes.as_bool() {
                    let _: () = unsafe { objc2::msg_send![&*kit.controller, startPictureInPicture] };
                }
                yes.as_bool()
            })
        });
        if possible != Some(false) {
            crate::with_app(|app| app.pip.start.stop());
        } else if started.elapsed() > Duration::from_secs(4) {
            eprintln!("pip: AVKit never became ready");
            crate::with_app(|app| {
                app.pip.start.stop();
                over(app);
            });
        }
    });
}

/// Out of PiP (the player closed, back, the app ends): the system's window
/// closes; the rest follows in `did_stop`.
pub fn leave(app: &Rc<App>) {
    if !active() {
        return;
    }
    RESTORED.set(true);
    let on: bool = KIT.with(|k| {
        k.borrow().as_ref().is_some_and(|kit| {
            let on: Bool = unsafe { objc2::msg_send![&*kit.controller, isPictureInPictureActive] };
            if on.as_bool() {
                let _: () = unsafe { objc2::msg_send![&*kit.controller, stopPictureInPicture] };
            }
            on.as_bool()
        })
    });
    if !on {
        app.pip.start.stop();
        over(app);
    }
}

/// As `leave` (full screen follows). False: not in it.
pub fn quit(app: &Rc<App>) -> bool {
    let was = active();
    leave(app);
    was
}

/// PiP over: the window draws the video again.
fn over(app: &Rc<App>) {
    if std::env::var_os("KINOPUB_FPS").is_some() {
        eprintln!("pip: {} frames", FRAMES.load(Ordering::Relaxed));
    }
    app.pip.tick.stop();
    ACTIVE.store(false, Ordering::Relaxed);
    // The frames to the window's video layer if it shows one, else back to
    // the window's renderer.
    if !crate::stage::take_over(app) {
        release();
    }
    KIT.with(|k| {
        if let Some(kit) = k.borrow().as_ref() {
            cover(kit, false);
            let _: () = unsafe { objc2::msg_send![&*kit.layer, flushAndRemoveImage] };
        }
    });
    if let Some(ui) = app.ui.upgrade() {
        ui.set_pip_native(false);
        ui.window().request_redraw();
    }
}

// The Windows window's own moves: none here.
pub fn drag(_app: &Rc<App>, _dx: f32, _dy: f32) {}
pub fn dropped(_app: &Rc<App>) {}
pub fn untuck(_app: &Rc<App>) {}
pub fn reshape(app: &Rc<App>) {
    sizes(app);
}

/// The frames' size from the video's (as wide as `MAX_W` at most).
fn sizes(app: &Rc<App>) {
    let (w, h) = (app.player.video_w(), app.player.video_h());
    if w > 0. && h > 0. {
        let k = (MAX_W as f32 / w).min(1.);
        VIDEO_W.store(((w * k) as u32).max(16) & !1, Ordering::Relaxed);
        VIDEO_H.store(((h * k) as u32).max(16) & !1, Ordering::Relaxed);
    }
}

/// The layer's clock kept to mpv's (the PiP window's time and progress),
/// the system told of a pause.
fn sync() {
    KIT.with(|k| {
        let k = k.borrow();
        let Some(kit) = k.as_ref() else { return };
        let p = paused();
        let rate = if p { 0. } else { number("speed").unwrap_or(1.) };
        unsafe {
            if let Some(t) = number("time-pos") {
                let now = CMTimeGetSeconds(CMTimebaseGetTime(kit.timebase));
                if (now - t).abs() > 0.5 {
                    CMTimebaseSetTime(kit.timebase, CMTimeMakeWithSeconds(t, 1000));
                }
            }
            CMTimebaseSetRate(kit.timebase, rate);
        }
        if PAUSED.replace(Some(p)) != Some(p) {
            let _: () = unsafe { objc2::msg_send![&*kit.controller, invalidatePlaybackState] };
        }
    });
}

/// The overlay over where the picture shows in the window (its shape:
/// AVKit maps the layer's rect into its own window; it draws its «plays in
/// picture in picture» there meanwhile), or gone. The picture is the
/// player's, at the head of the title's page: scrolled up with it, the
/// overlay keeps to the part still in the window (none: it fades).
fn cover(kit: &Kit, on: bool) {
    let Some(w) = crate::chrome::ns_window() else { return };
    if !on {
        w.removeChildWindow(&kit.overlay);
        kit.overlay.orderOut(None);
        return;
    }
    let Some(content) = w.contentView() else { return };
    let b = content.bounds();
    let (bw, bh) = (b.size.width, b.size.height);
    // How far the page has scrolled the player up (0 on its own screen).
    let up = crate::with_app_ret(|app| app.ui.upgrade().filter(|ui| ui.get_screen() == 3).map(|ui| -f64::from(ui.get_detail_scroll()))).flatten().unwrap_or(0.).max(0.);
    let aspect = f64::from(VIDEO_W.load(Ordering::Relaxed)) / f64::from(VIDEO_H.load(Ordering::Relaxed).max(1));
    let (vw, vh) = if bw / bh > aspect { (bh * aspect, bh) } else { (bw, bw / aspect) };
    // The picture's top and bottom from the window's top, whole; the
    // overlay is the part inside the window, the picture in it at its full
    // size (the layer's size is what PiP's window mirrors), the rest cut.
    let (top, bottom) = ((bh - vh) / 2. - up, (bh + vh) / 2. - up);
    let (seen_top, seen_bottom) = (top.max(0.), bottom.min(bh));
    let shown = seen_bottom - seen_top >= 48.;
    let (seen_top, seen_bottom) = if shown { (seen_top, seen_bottom) } else { (top, bottom) };
    let y = if content.isFlipped() { seen_top } else { bh - seen_bottom };
    let seen = objc2_foundation::NSRect::new(
        objc2_foundation::NSPoint::new(((bw - vw) / 2.).round(), y.round()),
        objc2_foundation::NSSize::new(vw.round(), (seen_bottom - seen_top).round()),
    );
    let screen = w.convertRectToScreen(content.convertRect_toView(seen, None));
    if kit.overlay.frame() != screen {
        kit.overlay.setFrame_display(screen, true);
    }
    // (The overlay's view runs up: the picture's bottom below its own.)
    if let Some(pic) = kit.overlay.contentView().and_then(|c| c.subviews().firstObject()) {
        let r = objc2_foundation::NSRect::new(
            objc2_foundation::NSPoint::new(0., (seen_bottom - bottom).round()),
            objc2_foundation::NSSize::new(vw.round(), vh.round()),
        );
        if pic.frame() != r {
            pic.setFrame(r);
        }
    }
    kit.overlay.setAlphaValue(if shown { 1. } else { 0. });
    if kit.overlay.parentWindow().is_none() {
        unsafe { w.addChildWindow_ordered(&kit.overlay, objc2_app_kit::NSWindowOrderingMode::Above) };
        kit.overlay.orderFront(None);
    }
}

/// Before each of the window's frames: while the video is in picture in
/// picture, its place in the window follows the page's scroll.
pub fn follow() {
    if !ACTIVE.load(Ordering::Relaxed) {
        return;
    }
    KIT.with(|k| {
        if let Ok(k) = k.try_borrow()
            && let Some(kit) = k.as_ref()
        {
            cover(kit, true);
        }
    });
}

// ---- AVKit ----

/// The controller, its layer in a view of the window's, the delegate.
fn make() -> Option<Kit> {
    let mtm = MainThreadMarker::new()?;
    let layer_class = AnyClass::get(c"AVSampleBufferDisplayLayer")?;
    let source_class = AnyClass::get(c"AVPictureInPictureControllerContentSource")?;
    let controller_class = AnyClass::get(c"AVPictureInPictureController")?;
    let supported: Bool = unsafe { objc2::msg_send![controller_class, isPictureInPictureSupported] };
    if !supported.as_bool() {
        return None;
    }
    let layer: Retained<AnyObject> = unsafe { objc2::msg_send![layer_class, new] };
    let mut timebase: CMTimebaseRef = std::ptr::null_mut();
    unsafe {
        CMTimebaseCreateWithSourceClock(std::ptr::null(), CMClockGetHostTimeClock(), &mut timebase);
        if timebase.is_null() {
            return None;
        }
        CMTimebaseSetTime(timebase, CMTimeMakeWithSeconds(0., 1000));
        CMTimebaseSetRate(timebase, 0.);
        let _: () = objc2::msg_send![&*layer, setControlTimebase: timebase];
    }
    let overlay = unsafe {
        objc2_app_kit::NSWindow::initWithContentRect_styleMask_backing_defer(
            objc2_app_kit::NSWindow::alloc(mtm),
            objc2_foundation::NSRect::new(objc2_foundation::NSPoint::new(0., 0.), objc2_foundation::NSSize::new(320., 180.)),
            objc2_app_kit::NSWindowStyleMask::Borderless,
            objc2_app_kit::NSBackingStoreType::Buffered,
            false,
        )
    };
    unsafe { overlay.setReleasedWhenClosed(false) };
    overlay.setOpaque(false);
    overlay.setBackgroundColor(Some(&objc2_app_kit::NSColor::clearColor()));
    overlay.setIgnoresMouseEvents(true);
    overlay.setHasShadow(false);
    // A view hosts the layer itself (the picture's size), in one that cuts
    // it to the window (the page scrolled it partly out).
    let host = objc2_app_kit::NSView::new(mtm);
    unsafe {
        let _: () = objc2::msg_send![&*host, setLayer: &*layer];
    }
    host.setWantsLayer(true);
    let clip = objc2_app_kit::NSView::new(mtm);
    clip.setWantsLayer(true);
    if let Some(l) = clip.layer() {
        l.setMasksToBounds(true);
    }
    clip.addSubview(&host);
    overlay.setContentView(Some(&clip));
    let delegate: Retained<AnyObject> = unsafe { objc2::msg_send![delegate_class(), new] };
    let source: Retained<AnyObject> = unsafe {
        let a: objc2::rc::Allocated<AnyObject> = objc2::msg_send![source_class, alloc];
        objc2::msg_send![a, initWithSampleBufferDisplayLayer: &*layer, playbackDelegate: &*delegate]
    };
    let controller: Retained<AnyObject> = unsafe {
        let a: objc2::rc::Allocated<AnyObject> = objc2::msg_send![controller_class, alloc];
        objc2::msg_send![a, initWithContentSource: &*source]
    };
    unsafe {
        let _: () = objc2::msg_send![&*controller, setDelegate: &*delegate];
        let _: () = objc2::msg_send![&*controller, setRequiresLinearPlayback: false];
    }
    Some(Kit { controller, layer, overlay, _delegate: delegate, timebase })
}

/// The class answering AVKit (playback and the controller's delegate).
fn delegate_class() -> &'static AnyClass {
    static CLASS: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    let p = *CLASS.get_or_init(|| {
        let mut b = ClassBuilder::new(c"KinopubPipDelegate", AnyClass::get(c"NSObject").unwrap()).unwrap();
        for p in [c"AVPictureInPictureSampleBufferPlaybackDelegate", c"AVPictureInPictureControllerDelegate"] {
            if let Some(p) = AnyProtocol::get(p) {
                b.add_protocol(p);
            }
        }
        // SAFETY: each function's signature is the selector's.
        unsafe {
            b.add_method(sel!(pictureInPictureController:setPlaying:), set_playing as extern "C-unwind" fn(_, _, _, _));
            b.add_method(sel!(pictureInPictureControllerTimeRangeForPlayback:), time_range as extern "C-unwind" fn(_, _, _) -> _);
            b.add_method(sel!(pictureInPictureControllerIsPlaybackPaused:), is_paused as extern "C-unwind" fn(_, _, _) -> _);
            b.add_method(sel!(pictureInPictureController:didTransitionToRenderSize:), render_size as extern "C-unwind" fn(_, _, _, _));
            b.add_method(sel!(pictureInPictureController:skipByInterval:completionHandler:), skip as extern "C-unwind" fn(_, _, _, _, _));
            b.add_method(sel!(pictureInPictureControllerDidStartPictureInPicture:), did_start as extern "C-unwind" fn(_, _, _));
            b.add_method(sel!(pictureInPictureControllerWillStopPictureInPicture:), will_stop as extern "C-unwind" fn(_, _, _));
            b.add_method(sel!(pictureInPictureControllerDidStopPictureInPicture:), did_stop as extern "C-unwind" fn(_, _, _));
            b.add_method(
                sel!(pictureInPictureController:failedToStartPictureInPictureWithError:),
                failed as extern "C-unwind" fn(_, _, _, _),
            );
            b.add_method(
                sel!(pictureInPictureController:restoreUserInterfaceForPictureInPictureStopWithCompletionHandler:),
                restore as extern "C-unwind" fn(_, _, _, _),
            );
        }
        b.register() as *const AnyClass as usize
    });
    // SAFETY: registered classes live for the process.
    unsafe { &*(p as *const AnyClass) }
}

type Done = block2::Block<dyn Fn()>;
type DoneYes = block2::Block<dyn Fn(Bool)>;

extern "C-unwind" fn set_playing(_: &AnyObject, _: Sel, _: &AnyObject, playing: Bool) {
    if let Some(m) = mpv() {
        m.set("pause", if playing.as_bool() { "no" } else { "yes" });
    }
    later(|_| sync());
}

extern "C-unwind" fn time_range(_: &AnyObject, _: Sel, _: &AnyObject) -> CMTimeRange {
    let d = number("duration").unwrap_or(0.);
    unsafe { CMTimeRange { start: CMTimeMakeWithSeconds(0., 1000), duration: CMTimeMakeWithSeconds(d, 1000) } }
}

extern "C-unwind" fn is_paused(_: &AnyObject, _: Sel, _: &AnyObject) -> Bool {
    Bool::new(paused())
}

extern "C-unwind" fn render_size(_: &AnyObject, _: Sel, _: &AnyObject, _: CMVideoDimensions) {}

extern "C-unwind" fn skip(_: &AnyObject, _: Sel, _: &AnyObject, by: CMTime, done: *mut Done) {
    let s = unsafe { CMTimeGetSeconds(by) };
    if let Some(m) = mpv()
        && s.is_finite()
    {
        let _ = m.command(&["seek", &format!("{s}"), "relative"]);
    }
    later(|_| sync());
    if let Some(done) = unsafe { done.as_ref() } {
        done.call(());
    }
}

extern "C-unwind" fn did_start(_: &AnyObject, _: Sel, _: &AnyObject) {
    for ms in [0, 50, 150, 400] {
        slint::Timer::single_shot(Duration::from_millis(ms), fit_panel);
    }
}

/// AVKit's panel holds a 1:1 mirror of the layer at the layer's own size
/// (macOS 26 and later: only a corner of the picture showed), under an
/// empty black view. The mirror's view is given the panel's frame with the
/// layer's size as its bounds (AppKit scales it into the panel), the black
/// one hidden. Again as the panel is resized.
fn fit_panel() {
    let Some(mtm) = MainThreadMarker::new() else { return };
    let Some(size) = KIT.with(|k| k.borrow().as_ref().map(|kit| unsafe {
        let b: objc2_foundation::NSRect = objc2::msg_send![&*kit.layer, bounds];
        b.size
    })) else {
        return;
    };
    if size.width <= 0. || size.height <= 0. {
        return;
    }
    for w in objc2_app_kit::NSApplication::sharedApplication(mtm).windows().iter() {
        if w.title().to_string() != "PIPPanel" && !w.class().name().to_bytes().ends_with(b"PIPPanel") {
            continue;
        }
        let Some(cv) = w.contentView() else { continue };
        let panel = cv.bounds();
        for v in cv.subviews().iter() {
            if v.class().name().to_bytes() != b"AVPictureInPictureSampleBufferDisplayLayerView" {
                continue;
            }
            if v.frame() != panel {
                v.setFrame(panel);
            }
            if v.bounds().size != size {
                v.setBoundsSize(size);
            }
            // Over it, an empty black view of AVKit's (cut the top off).
            for host in v.subviews().iter() {
                for sub in host.subviews().iter() {
                    if sub.class().name().to_bytes() == b"AVPictureInPictureCALayerHostView" && !sub.isHidden() {
                        sub.setHidden(true);
                    }
                }
            }
        }
    }
}

extern "C-unwind" fn will_stop(_: &AnyObject, _: Sel, _: &AnyObject) {
    KIT.with(|k| {
        if let Some(kit) = k.borrow().as_ref() {
            cover(kit, true);
        }
    });
}

extern "C-unwind" fn did_stop(_: &AnyObject, _: Sel, _: &AnyObject) {
    later(|app| {
        // Closed with its ×: the film waits (as the TV app's).
        if !RESTORED.replace(false) && crate::player::playing(app) {
            crate::player::pause(app);
        }
        over(app);
    });
}

extern "C-unwind" fn failed(_: &AnyObject, _: Sel, _: &AnyObject, error: &AnyObject) {
    let text: Option<Retained<objc2_foundation::NSString>> = unsafe { objc2::msg_send![error, localizedDescription] };
    eprintln!("pip: {}", text.map(|t| t.to_string()).unwrap_or_default());
    later(over);
}

extern "C-unwind" fn restore(_: &AnyObject, _: Sel, _: &AnyObject, done: *mut DoneYes) {
    RESTORED.set(true);
    later(|app| {
        if crate::tray::hidden() {
            crate::tray::show(app);
        } else {
            crate::chrome::bring_forward();
        }
    });
    if let Some(done) = unsafe { done.as_ref() } {
        done.call((Bool::YES,));
    }
}

/// After AVKit's call (Slint is not entered from inside it).
fn later(f: fn(&Rc<App>)) {
    let _ = slint::invoke_from_event_loop(move || crate::with_app(f));
}

// ---- The drawing thread ----

fn due() {
    wake();
}

/// mpv's picture into frames for the layer, until PiP is over.
fn draw_thread() {
    // The window gives its renderer up first.
    {
        let mut d = DUE.lock().unwrap();
        while OWNER.load(Ordering::Acquire) == WANTED {
            d = WAKE.wait_timeout(d, Duration::from_millis(100)).unwrap().0;
        }
        *d = false;
    }
    if OWNER.load(Ordering::Acquire) != GIVEN {
        OWNER.store(WINDOW, Ordering::Release);
        return;
    }
    let Some(gl) = Context::new() else {
        eprintln!("pip: no OpenGL context");
        OWNER.store(WINDOW, Ordering::Release);
        return;
    };
    let render = mpv().and_then(|m| {
        let gpa = |name: &CStr| gl.proc_address(name);
        m.render_context(&gpa).map_err(|e| eprintln!("pip: {e}")).ok()
    });
    if let Some(r) = render.as_ref() {
        r.on_update(due);
        restore_vid();
        let mut pool = Pool::default();
        // A frame at once (black while mpv has none): AVKit learns the
        // video's size from it and may start, buffering or not.
        let mut first = true;
        while OWNER.load(Ordering::Acquire) == GIVEN {
            if std::mem::take(&mut first) || FORCE.swap(false, Ordering::Relaxed) {
                let (w, h) = (VIDEO_W.load(Ordering::Relaxed), VIDEO_H.load(Ordering::Relaxed));
                if let (Some(pb), Some(target)) = (pool.buffer(w, h), *TARGET.lock().unwrap()) {
                    gl.draw_into(pb, w, h, |fbo| r.draw_with(fbo, w as i32, h as i32, false, false));
                    enqueue(target, pb);
                    unsafe { CFRelease(pb) };
                }
            }
            {
                let mut d = DUE.lock().unwrap();
                while !*d {
                    d = WAKE.wait_timeout(d, Duration::from_millis(250)).unwrap().0;
                    if OWNER.load(Ordering::Acquire) != GIVEN {
                        break;
                    }
                }
                *d = false;
            }
            if OWNER.load(Ordering::Acquire) != GIVEN {
                break;
            }
            if FORCE.load(Ordering::Relaxed) {
                continue;
            }
            if r.update() & 1 == 0 {
                continue;
            }
            let (w, h) = (VIDEO_W.load(Ordering::Relaxed), VIDEO_H.load(Ordering::Relaxed));
            if let Some(pb) = pool.buffer(w, h) {
                gl.draw_into(pb, w, h, |fbo| r.draw_with(fbo, w as i32, h as i32, false, true));
                if FRAMES.load(Ordering::Relaxed) % 120 == 60 {
                    shot(pb, w, h);
                }
                if let Some(target) = *TARGET.lock().unwrap() {
                    enqueue(target, pb);
                }
                unsafe { CFRelease(pb) };
                r.swapped();
            }
        }
    }
    if render.is_some() {
        keep_vid();
    }
    drop(render);
    drop(gl);
    OWNER.store(WINDOW, Ordering::Release);
    // The window's drawing makes its renderer again.
    crate::player::engine::frame_due();
}

/// KINOPUB_PIP_SHOT=<file.png>: a frame PiP was given (checks).
fn shot(pb: CVPixelBufferRef, w: u32, h: u32) {
    let Some(path) = std::env::var_os("KINOPUB_PIP_SHOT") else { return };
    unsafe {
        CVPixelBufferLockBaseAddress(pb, 1);
        let (base, row) = (CVPixelBufferGetBaseAddress(pb), CVPixelBufferGetBytesPerRow(pb));
        let mut px = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h as usize {
            let line = std::slice::from_raw_parts(base.add(y * row), w as usize * 4);
            for p in line.as_chunks::<4>().0 {
                px.extend_from_slice(&[p[2], p[1], p[0], 255]);
            }
        }
        CVPixelBufferUnlockBaseAddress(pb, 1);
        if let Some(img) = image::RgbaImage::from_raw(w, h, px) {
            let _ = img.save(&path);
        }
    }
}

/// The frame to the layer, shown at once.
fn enqueue(shared: Shared, pb: CVPixelBufferRef) {
    unsafe {
        let mut format: CFTypeRef = std::ptr::null();
        if CMVideoFormatDescriptionCreateForImageBuffer(std::ptr::null(), pb, &mut format) != 0 {
            return;
        }
        let now = if shared.1.is_null() { CMClockGetTime(CMClockGetHostTimeClock()) } else { CMTimebaseGetTime(shared.1) };
        let timing = CMSampleTimingInfo { duration: INVALID, presentation: now, decode: INVALID };
        let mut sb: CMSampleBufferRef = std::ptr::null_mut();
        CMSampleBufferCreateReadyWithImageBuffer(std::ptr::null(), pb, format, &timing, &mut sb);
        CFRelease(format);
        if sb.is_null() {
            return;
        }
        let a = CMSampleBufferGetSampleAttachmentsArray(sb, 1);
        if !a.is_null() {
            CFDictionarySetValue(CFArrayGetValueAtIndex(a, 0), kCMSampleAttachmentKey_DisplayImmediately, kCFBooleanTrue);
        }
        let layer = &*(shared.0 as *const AnyObject);
        let failed: isize = objc2::msg_send![layer, status];
        if failed == 2 {
            let _: () = objc2::msg_send![layer, flush];
        }
        let _: () = objc2::msg_send![layer, enqueueSampleBuffer: sb];
        FRAMES.fetch_add(1, Ordering::Relaxed);
        CFRelease(sb as CFTypeRef);
    }
}

/// IOSurface-backed frames of one size, reused as the layer lets them go.
#[derive(Default)]
struct Pool {
    pool: Option<(CVPixelBufferPoolRef, u32, u32)>,
}

impl Pool {
    fn buffer(&mut self, w: u32, h: u32) -> Option<CVPixelBufferRef> {
        if self.pool.is_some_and(|(_, pw, ph)| (pw, ph) != (w, h)) {
            self.drop_pool();
        }
        if self.pool.is_none() {
            self.pool = Some((make_pool(w, h)?, w, h));
        }
        let (pool, _, _) = self.pool?;
        let mut pb: CVPixelBufferRef = std::ptr::null_mut();
        let r = unsafe { CVPixelBufferPoolCreatePixelBuffer(std::ptr::null(), pool, &mut pb) };
        (r == 0 && !pb.is_null()).then_some(pb)
    }

    fn drop_pool(&mut self) {
        if let Some((p, _, _)) = self.pool.take() {
            unsafe { CFRelease(p) };
        }
    }
}

impl Drop for Pool {
    fn drop(&mut self) {
        self.drop_pool();
    }
}

fn make_pool(w: u32, h: u32) -> Option<CVPixelBufferPoolRef> {
    unsafe {
        let dict = CFDictionaryCreateMutable(std::ptr::null(), 0, &kCFTypeDictionaryKeyCallBacks as *const c_void, &kCFTypeDictionaryValueCallBacks as *const c_void);
        let num = |v: i32| CFNumberCreate(std::ptr::null(), 3 /* kCFNumberSInt32Type */, (&v as *const i32).cast());
        let format = num(0x4247_5241); // 'BGRA'
        let (nw, nh) = (num(w as i32), num(h as i32));
        let surface = CFDictionaryCreateMutable(std::ptr::null(), 0, &kCFTypeDictionaryKeyCallBacks as *const c_void, &kCFTypeDictionaryValueCallBacks as *const c_void);
        CFDictionarySetValue(dict, kCVPixelBufferPixelFormatTypeKey, format);
        CFDictionarySetValue(dict, kCVPixelBufferWidthKey, nw);
        CFDictionarySetValue(dict, kCVPixelBufferHeightKey, nh);
        CFDictionarySetValue(dict, kCVPixelBufferIOSurfacePropertiesKey, surface);
        CFDictionarySetValue(dict, kCVPixelBufferOpenGLCompatibilityKey, kCFBooleanTrue);
        let mut pool: CVPixelBufferPoolRef = std::ptr::null_mut();
        let r = CVPixelBufferPoolCreate(std::ptr::null(), std::ptr::null_mut(), dict, &mut pool);
        for v in [format, nw, nh, surface as CFTypeRef, dict as CFTypeRef] {
            CFRelease(v);
        }
        (r == 0 && !pool.is_null()).then_some(pool)
    }
}

/// An OpenGL context of the thread's own, a texture and a framebuffer
/// pointed at each frame's IOSurface in turn.
struct Context {
    ctx: CGLContextObj,
    lib: *mut c_void,
    tex: u32,
    fbo: u32,
}

impl Context {
    fn new() -> Option<Self> {
        unsafe {
            // Accelerated, 3.2 core, the integrated GPU allowed.
            let attrs = [99, 0x3200, 73, 96, 0];
            let mut pix: CGLPixelFormatObj = std::ptr::null_mut();
            let mut n = 0;
            if CGLChoosePixelFormat(attrs.as_ptr(), &mut pix, &mut n) != 0 || pix.is_null() {
                return None;
            }
            let mut ctx: CGLContextObj = std::ptr::null_mut();
            CGLCreateContext(pix, std::ptr::null_mut(), &mut ctx);
            CGLDestroyPixelFormat(pix);
            if ctx.is_null() {
                return None;
            }
            CGLSetCurrentContext(ctx);
            let lib = libc::dlopen(c"/System/Library/Frameworks/OpenGL.framework/OpenGL".as_ptr(), libc::RTLD_LAZY);
            let (mut tex, mut fbo) = (0, 0);
            glGenTextures(1, &mut tex);
            glGenFramebuffers(1, &mut fbo);
            Some(Self { ctx, lib, tex, fbo })
        }
    }

    fn proc_address(&self, name: &CStr) -> *const c_void {
        unsafe { libc::dlsym(self.lib, name.as_ptr()) as *const c_void }
    }

    /// `draw` into the frame's surface (its framebuffer given).
    fn draw_into(&self, pb: CVPixelBufferRef, w: u32, h: u32, draw: impl FnOnce(u32)) {
        unsafe {
            let surface = CVPixelBufferGetIOSurface(pb);
            if surface.is_null() {
                return;
            }
            glBindTexture(GL_TEXTURE_RECTANGLE, self.tex);
            CGLTexImageIOSurface2D(self.ctx, GL_TEXTURE_RECTANGLE, GL_RGBA, w as i32, h as i32, GL_BGRA, GL_UNSIGNED_INT_8_8_8_8_REV, surface, 0);
            glBindTexture(GL_TEXTURE_RECTANGLE, 0);
            glBindFramebuffer(GL_FRAMEBUFFER, self.fbo);
            glFramebufferTexture2D(GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, GL_TEXTURE_RECTANGLE, self.tex, 0);
            glBindFramebuffer(GL_FRAMEBUFFER, 0);
            draw(self.fbo);
            // KINOPUB_PIP_DEBUG: the corners marked (red top left, green
            // top right, blue bottom left, yellow bottom right).
            if std::env::var_os("KINOPUB_PIP_DEBUG").is_some() {
                glBindFramebuffer(GL_FRAMEBUFFER, self.fbo);
                glEnable(0x0C11);
                let (q, r) = ((w / 5) as i32, (h / 5) as i32);
                for (x, y, c) in [(0, 0, [1., 0., 0.]), (w as i32 - q, 0, [0., 1., 0.]), (0, h as i32 - r, [0., 0., 1.]), (w as i32 - q, h as i32 - r, [1., 1., 0.])] {
                    glScissor(x, y, q, r);
                    glClearColor(c[0], c[1], c[2], 1.);
                    glClear(0x4000);
                }
                glDisable(0x0C11);
                glBindFramebuffer(GL_FRAMEBUFFER, 0);
            }
            glFlush();
        }
    }
}

impl Drop for Context {
    fn drop(&mut self) {
        unsafe {
            glDeleteFramebuffers(1, &self.fbo);
            glDeleteTextures(1, &self.tex);
            CGLSetCurrentContext(std::ptr::null_mut());
            CGLDestroyContext(self.ctx);
        }
    }
}
