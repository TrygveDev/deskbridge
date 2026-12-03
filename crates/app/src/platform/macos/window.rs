//! The viewer's NSWindow: its shape (the picture's aspect ratio), the other computer's pointer
//! shape over the picture, and noticing when it stops being the key window.
//!
//! gpui sets the pointer itself after every frame it draws (an arrow, here), so a pointer
//! set once wouldn't last. Instead `-[NSCursor set]` is wrapped: while the mouse goes to the
//! other computer and the pointer is over the picture, any cursor set becomes the other
//! computer's shape (or an invisible one, when its pointer is drawn into the picture).

use std::cell::RefCell;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};

use dispatch2::DispatchQueue;
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::{AnyClass, Imp, Sel};
use objc2::{AnyThread, ClassType, MainThreadMarker, msg_send, sel};
use objc2_app_kit::{NSCursor, NSImage, NSView, NSWindow, NSWindowStyleMask, NSWorkspace};
use objc2_core_foundation::{CFData, CGFloat};
use objc2_core_graphics::{
    CGBitmapInfo, CGColorRenderingIntent, CGColorSpace, CGDataProvider, CGImage, CGImageAlphaInfo,
};
use objc2_foundation::{NSPoint, NSRect, NSSize};
use proto::client::CursorImage;

use crate::viewer::input;

struct Window {
    window: Retained<NSWindow>,
    view: Retained<NSView>,
}

thread_local! {
    /// The viewer window (main thread only).
    static WINDOW: RefCell<Option<Window>> = const { RefCell::new(None) };
    /// The pointer to show over the picture while the mouse goes over, and the picture scale
    /// it was made for.
    static POINTER: RefCell<(Option<Retained<NSCursor>>, f32)> = const { RefCell::new((None, 0.0)) };
}

/// The other computer's pointer image, waiting for the main thread.
static POINTER_IMAGE: Mutex<Option<CursorImage>> = Mutex::new(None);
/// The mouse goes to the other computer (streaming, no menu open).
static FORWARDING: AtomicBool = AtomicBool::new(false);
static WAS_KEY: AtomicBool = AtomicBool::new(false);
/// The controls (window pixels): left, top, right, bottom; or nothing.
static CONTROLS: Mutex<Option<(i32, i32, i32, i32)>> = Mutex::new(None);
/// The picture's shape (stream pixels), and the decoded picture's size.
static ASPECT: [AtomicU32; 2] = [const { AtomicU32::new(0) }; 2];
static PICTURE: [AtomicU32; 2] = [const { AtomicU32::new(0) }; 2];
/// `-[NSCursor set]` as AppKit has it.
static ORIGINAL_SET: AtomicUsize = AtomicUsize::new(0);

/// Takes the viewer window, from its content view (gpui's). Main thread.
///
/// # Safety
/// `view` must be an NSView.
pub unsafe fn install(view: std::ptr::NonNull<NSView>) {
    if MainThreadMarker::new().is_none() {
        return;
    }
    let view: Retained<NSView> = unsafe { Retained::retain(view.as_ptr()) }.expect("non-null");
    let Some(window) = view.window() else {
        eprintln!("viewer: the view has no window yet");
        return;
    };
    super::keyboard::start(window.clone());
    WINDOW.with(|w| *w.borrow_mut() = Some(Window { window, view }));
    wrap_cursor_set();
    // A stream may have started before the window was here. Later, from the run loop: a
    // resize now would call into gpui while it's still opening the window.
    DispatchQueue::main().exec_async(apply_aspect);
}

fn with_window<R>(f: impl FnOnce(&Window) -> R) -> Option<R> {
    WINDOW.with(|w| w.borrow().as_ref().map(f))
}

pub fn animations_enabled() -> bool {
    let reduce: bool = unsafe { msg_send![&*NSWorkspace::sharedWorkspace(), accessibilityDisplayShouldReduceMotion] };
    !reduce
}

/// User-interactive quality of service: the scheduler runs the thread ahead of others.
pub fn raise_thread_priority() {
    unsafe extern "C" {
        fn pthread_set_qos_class_self_np(qos: u32, relative_priority: i32) -> i32;
    }
    const QOS_CLASS_USER_INTERACTIVE: u32 = 0x21;
    unsafe {
        pthread_set_qos_class_self_np(QOS_CLASS_USER_INTERACTIVE, 0);
    }
}

// The window's shape.

pub fn set_aspect(width: u16, height: u16) {
    let old = [ASPECT[0].swap(width as u32, Ordering::Relaxed), ASPECT[1].swap(height as u32, Ordering::Relaxed)];
    if old != [width as u32, height as u32] {
        DispatchQueue::main().exec_async(apply_aspect);
    }
}

/// Keeps the window at the picture's shape while it's resized, and gives it that shape now
/// (same width, unless that won't fit on the screen). Main thread.
fn apply_aspect() {
    let [w, h] = ASPECT.each_ref().map(|a| a.load(Ordering::Relaxed) as CGFloat);
    if w <= 0.0 || h <= 0.0 {
        return;
    }
    with_window(|win| {
        let window = &win.window;
        let style = window.styleMask();
        // gpui's view fills the whole frame when the title bar is see-through.
        let full = style.contains(NSWindowStyleMask::FullSizeContentView);
        if full {
            window.setAspectRatio(NSSize::new(w, h));
        } else {
            window.setContentAspectRatio(NSSize::new(w, h));
        }
        if style.contains(NSWindowStyleMask::FullScreen) {
            return;
        }
        let frame = window.frame();
        let content = if full { frame } else { window.contentRectForFrameRect(frame) };
        let mut size = NSSize::new(content.size.width, content.size.width * h / w);
        if let Some(screen) = window.screen() {
            let room = screen.visibleFrame().size;
            let extra = frame.size.height - content.size.height;
            if size.height + extra > room.height {
                size.height = room.height - extra;
                size.width = size.height * w / h;
            }
        }
        let new_content = NSRect::new(content.origin, size);
        let mut new_frame = if full { new_content } else { window.frameRectForContentRect(new_content) };
        // Keep the top edge where it is (AppKit's origin is the bottom left).
        new_frame.origin.y = frame.origin.y + frame.size.height - new_frame.size.height;
        window.setFrame_display(new_frame, true);
    });
}

pub fn set_picture_size(width: u32, height: u32) {
    PICTURE[0].store(width, Ordering::Relaxed);
    PICTURE[1].store(height, Ordering::Relaxed);
}

// Forwarding and focus (from the UI's tick).

pub fn set_forwarding(on: bool) {
    let was = FORWARDING.swap(on, Ordering::Relaxed);
    if on && !was {
        apply_pointer();
    }
    // Focus went elsewhere: let go of every key over there.
    if let Some(key) = with_window(|w| w.window.isKeyWindow()) {
        if WAS_KEY.swap(key, Ordering::Relaxed) && !key {
            input::release_all();
        }
    }
}

pub fn set_controls_rect(r: Option<(i32, i32, i32, i32)>) {
    *CONTROLS.lock().unwrap() = r;
}

// The pointer.

pub fn set_remote_cursor(img: CursorImage) {
    *POINTER_IMAGE.lock().unwrap() = Some(img);
    DispatchQueue::main().exec_async(rebuild_pointer);
}

/// The picture's scale changed since the pointer was made: make it again (main thread, from
/// drawing the picture).
pub fn check_cursor_scale() {
    let scale = input::video_scale();
    let stale = POINTER.with(|p| p.borrow().0.is_some() && p.borrow().1 != scale);
    if stale {
        rebuild_pointer();
    }
}

/// Makes the pointer from the other computer's image at the picture's scale. Main thread.
fn rebuild_pointer() {
    let Some(img) = POINTER_IMAGE.lock().unwrap().clone() else { return };
    let scale = input::video_scale().clamp(0.25, 4.0);
    let backing = with_window(|w| w.window.backingScaleFactor()).unwrap_or(2.0);
    let cursor = autoreleasepool(|_| {
        if img.width == 0 || img.height == 0 {
            // The pointer is drawn into the picture: none of ours over it.
            invisible_cursor()
        } else {
            make_cursor(&img, scale as f64 / backing.max(1.0))
        }
    });
    let Some(cursor) = cursor else { return };
    POINTER.with(|p| *p.borrow_mut() = (Some(cursor), input::video_scale()));
    apply_pointer();
}

/// Shows the pointer now if it belongs over the picture (main thread).
fn apply_pointer() {
    if MainThreadMarker::new().is_none() {
        return;
    }
    if let Some(c) = replacement() {
        // Through the wrapper, which lets it be.
        c.set();
    }
}

/// The pointer to show instead of whatever is being set: the other computer's, while the
/// mouse goes over and is over the picture.
fn replacement() -> Option<Retained<NSCursor>> {
    if !FORWARDING.load(Ordering::Relaxed) {
        return None;
    }
    let cursor = POINTER.with(|p| p.borrow().0.clone())?;
    let (x, y, w, h) = with_window(pointer_in_view).flatten()?;
    // The picture fills the view's width or height, centred.
    let [pw, ph] = PICTURE.each_ref().map(|a| a.load(Ordering::Relaxed) as f64);
    if pw > 0.0 && ph > 0.0 {
        let s = (w / pw).min(h / ph);
        let (fw, fh) = (pw * s, ph * s);
        let (left, top) = ((w - fw) / 2.0, (h - fh) / 2.0);
        if x < left || x >= left + fw || y < top || y >= top + fh {
            return None;
        }
    }
    if let Some((l, t, r, b)) = *CONTROLS.lock().unwrap() {
        if x >= l as f64 && x < r as f64 && y >= t as f64 && y < b as f64 {
            return None;
        }
    }
    Some(cursor)
}

/// The pointer in the view (window pixels from its top left), and the view's size in pixels;
/// nothing if the pointer is outside it.
fn pointer_in_view(win: &Window) -> Option<(f64, f64, f64, f64)> {
    let p = win.window.mouseLocationOutsideOfEventStream();
    let v = win.view.convertPoint_fromView(p, None);
    let b = win.view.bounds();
    let y = if win.view.isFlipped() { v.y } else { b.size.height - v.y };
    if v.x < 0.0 || y < 0.0 || v.x >= b.size.width || y >= b.size.height {
        return None;
    }
    let s = win.window.backingScaleFactor();
    Some((v.x * s, y * s, b.size.width * s, b.size.height * s))
}

/// Wraps `-[NSCursor set]` (once).
fn wrap_cursor_set() {
    if ORIGINAL_SET.load(Ordering::Relaxed) != 0 {
        return;
    }
    let class: &AnyClass = NSCursor::class();
    let Some(method) = class.instance_method(sel!(set)) else { return };
    let ours: unsafe extern "C-unwind" fn(&NSCursor, Sel) = cursor_set;
    let original = unsafe { method.set_implementation(std::mem::transmute::<_, Imp>(ours)) };
    ORIGINAL_SET.store(original as usize, Ordering::Relaxed);
}

unsafe extern "C-unwind" fn cursor_set(this: &NSCursor, cmd: Sel) {
    let original = ORIGINAL_SET.load(Ordering::Relaxed);
    if original == 0 {
        return;
    }
    let original: unsafe extern "C-unwind" fn(&NSCursor, Sel) = unsafe { std::mem::transmute(original) };
    match replacement() {
        Some(ours) => {
            // gpui sets its arrow after every frame: leave ours be if it's up already.
            if !std::ptr::eq(&*NSCursor::currentCursor(), &*ours) {
                unsafe { original(&ours, cmd) };
            }
        }
        None => unsafe { original(this, cmd) },
    }
}

/// A pointer that shows nothing.
fn invisible_cursor() -> Option<Retained<NSCursor>> {
    let image = NSImage::initWithSize(NSImage::alloc(), NSSize::new(16.0, 16.0));
    Some(NSCursor::initWithImage_hotSpot(NSCursor::alloc(), &image, NSPoint::new(0.0, 0.0)))
}

/// A pointer from straight-alpha RGBA, `points` points per image pixel.
fn make_cursor(img: &CursorImage, points: f64) -> Option<Retained<NSCursor>> {
    let (w, h) = (img.width as usize, img.height as usize);
    let bytes = img.rgba.get(..w * h * 4)?;
    let data = CFData::from_bytes(bytes);
    let provider = CGDataProvider::with_cf_data(Some(&data))?;
    let space = CGColorSpace::new_device_rgb()?;
    let cg = unsafe {
        CGImage::new(
            w,
            h,
            8,
            32,
            w * 4,
            Some(&space),
            CGBitmapInfo(CGImageAlphaInfo::Last.0),
            Some(&provider),
            std::ptr::null(),
            true,
            CGColorRenderingIntent::RenderingIntentDefault,
        )
    }?;
    let image = NSImage::initWithCGImage_size(NSImage::alloc(), &cg, NSSize::new(w as f64 * points, h as f64 * points));
    let hot = NSPoint::new(img.hot_x as f64 * points, img.hot_y as f64 * points);
    Some(NSCursor::initWithImage_hotSpot(NSCursor::alloc(), &image, hot))
}
