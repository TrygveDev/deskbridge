//! A virtual display: to macOS, a monitor plugged in at whatever size and refresh rate the PC
//! asks for. The desktop extends onto it (arrange it in System Settings › Displays; macOS
//! remembers where, since it always has the same identity), and that display is what gets
//! streamed.
//!
//! This is CoreGraphics' CGVirtualDisplay, which apps like DeskPad and BetterDisplay use. It's
//! not public API, so it's called through the Objective-C runtime by name, and checked at
//! every step rather than trusted.

use std::ffi::{CStr, c_void};
use std::time::{Duration, Instant};

use dispatch2::{DispatchQueue, DispatchQueueAttr, DispatchRetained};
use objc2::ffi;
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, Bool, Sel};
use objc2::sel;
use objc2_core_foundation::{CFArray, CFBoolean, CFDictionary, CFRetained, CFString, CFType, CGSize};
use objc2_core_graphics::{
    CGDirectDisplayID, CGDisplayCopyAllDisplayModes, CGDisplayCopyDisplayMode, CGDisplayMode, CGDisplaySetDisplayMode,
    kCGDisplayShowDuplicateLowResolutionModes,
};
use objc2_foundation::{NSArray, NSString};

type Id = *mut AnyObject;

// objc_msgSend, typed per call. On arm64 an argument passed as 64 bits is read correctly
// whether the method takes `unsigned int` or `NSUInteger`, which the private headers disagree on.
unsafe fn msg<R>(obj: Id, sel: Sel) -> R {
    let f: unsafe extern "C" fn(Id, Sel) -> R = unsafe { std::mem::transmute(ffi::objc_msgSend as *const c_void) };
    unsafe { f(obj, sel) }
}
unsafe fn msg_u64(obj: Id, sel: Sel, a: u64) {
    let f: unsafe extern "C" fn(Id, Sel, u64) = unsafe { std::mem::transmute(ffi::objc_msgSend as *const c_void) };
    unsafe { f(obj, sel, a) }
}
unsafe fn msg_obj<R>(obj: Id, sel: Sel, a: *const c_void) -> R {
    let f: unsafe extern "C" fn(Id, Sel, *const c_void) -> R =
        unsafe { std::mem::transmute(ffi::objc_msgSend as *const c_void) };
    unsafe { f(obj, sel, a) }
}
unsafe fn msg_size(obj: Id, sel: Sel, a: CGSize) {
    let f: unsafe extern "C" fn(Id, Sel, CGSize) = unsafe { std::mem::transmute(ffi::objc_msgSend as *const c_void) };
    unsafe { f(obj, sel, a) }
}
unsafe fn msg_mode(obj: Id, sel: Sel, w: u64, h: u64, hz: f64) -> Id {
    let f: unsafe extern "C" fn(Id, Sel, u64, u64, f64) -> Id =
        unsafe { std::mem::transmute(ffi::objc_msgSend as *const c_void) };
    unsafe { f(obj, sel, w, h, hz) }
}

fn class(name: &CStr) -> Result<&'static AnyClass, String> {
    AnyClass::get(name).ok_or_else(|| format!("this macOS has no {} (no virtual displays)", name.to_string_lossy()))
}

fn responds(obj: Id, sel: Sel) -> bool {
    let f: unsafe extern "C" fn(Id, Sel, Sel) -> Bool = unsafe { std::mem::transmute(ffi::objc_msgSend as *const c_void) };
    unsafe { f(obj, sel!(respondsToSelector:), sel) }.as_bool()
}

/// Sends `sel` with one integer if the object has it; false if not.
fn set_u64(obj: Id, sel: Sel, v: u64) -> bool {
    if !responds(obj, sel) {
        return false;
    }
    unsafe { msg_u64(obj, sel, v) };
    true
}

/// Takes ownership of a +1 object pointer.
fn owned(p: Id, what: &str) -> Result<Retained<AnyObject>, String> {
    unsafe { Retained::from_raw(p) }.ok_or_else(|| format!("couldn't make the {what}"))
}

pub struct VirtualDisplay {
    display: Retained<AnyObject>,
    pub id: CGDirectDisplayID,
    _queue: DispatchRetained<DispatchQueue>,
}

// Only touched under the host's lock; CoreGraphics objects are thread-safe to message.
unsafe impl Send for VirtualDisplay {}
unsafe impl Sync for VirtualDisplay {}

/// Largest picture the display can show (HiDPI 2560×1440 draws at 5120×2880).
const MAX_PIXELS: (u64, u64) = (6144, 3456);

impl VirtualDisplay {
    pub fn create() -> Result<VirtualDisplay, String> {
        let descriptor_class = class(c"CGVirtualDisplayDescriptor")?;
        let display_class = class(c"CGVirtualDisplay")?;
        let queue = DispatchQueue::new("macbridge.display", DispatchQueueAttr::SERIAL);
        unsafe {
            let desc = owned(msg(descriptor_class as *const _ as Id, sel!(new)), "display descriptor")?;
            let d = Retained::as_ptr(&desc) as Id;
            let q = &*queue as *const DispatchQueue as *const c_void;
            if responds(d, sel!(setDispatchQueue:)) {
                msg_obj::<()>(d, sel!(setDispatchQueue:), q);
            } else if responds(d, sel!(setQueue:)) {
                msg_obj::<()>(d, sel!(setQueue:), q);
            }
            let name = NSString::from_str("macbridge");
            msg_obj::<()>(d, sel!(setName:), Retained::as_ptr(&name).cast());
            set_u64(d, sel!(setMaxPixelsWide:), MAX_PIXELS.0);
            set_u64(d, sel!(setMaxPixelsHigh:), MAX_PIXELS.1);
            // A 27-inch 16:9 panel, so macOS picks sensible text sizes.
            if responds(d, sel!(setSizeInMillimeters:)) {
                msg_size(d, sel!(setSizeInMillimeters:), CGSize { width: 597.0, height: 336.0 });
            }
            // A fixed identity: macOS remembers the arrangement per display.
            set_u64(d, sel!(setVendorID:), 0x6D62);
            set_u64(d, sel!(setProductID:), 0x0001);
            set_u64(d, sel!(setSerialNum:), 0x0001);

            let alloc: Id = msg(display_class as *const _ as Id, sel!(alloc));
            let display = owned(msg_obj(alloc, sel!(initWithDescriptor:), d as *const c_void), "virtual display")?;
            let id: u32 = msg(Retained::as_ptr(&display) as Id, sel!(displayID));
            if id == 0 {
                return Err("macOS refused to add a virtual display".into());
            }
            Ok(VirtualDisplay { display, id, _queue: queue })
        }
    }

    /// Switches the display to `width` x `height` (as macOS lays it out) at `hz`. With
    /// `hidpi`, macOS draws it at twice that.
    pub fn set_mode(&self, width: u32, height: u32, hz: u32, hidpi: bool) -> Result<(), String> {
        let mode_class = class(c"CGVirtualDisplayMode")?;
        let settings_class = class(c"CGVirtualDisplaySettings")?;
        let scale = if hidpi { 2 } else { 1 };
        let (pw, ph) = (width as u64 * scale, height as u64 * scale);
        unsafe {
            let alloc: Id = msg(mode_class as *const _ as Id, sel!(alloc));
            let mode = owned(msg_mode(alloc, sel!(initWithWidth:height:refreshRate:), pw, ph, hz as f64), "display mode")?;
            let modes = NSArray::from_retained_slice(&[mode]);
            let settings = owned(msg(settings_class as *const _ as Id, sel!(new)), "display settings")?;
            let s = Retained::as_ptr(&settings) as Id;
            msg_obj::<()>(s, sel!(setModes:), Retained::as_ptr(&modes).cast());
            set_u64(s, sel!(setHiDPI:), hidpi as u64);
            let ok: Bool = msg_obj(Retained::as_ptr(&self.display) as Id, sel!(applySettings:), s as *const c_void);
            if !ok.as_bool() {
                return Err(format!("macOS refused {width}×{height} at {hz} Hz"));
            }
        }
        // The change takes a moment; then make sure the right variant is on (macOS offers both
        // the HiDPI and the plain one of a HiDPI mode).
        let start = Instant::now();
        let mut picked = start;
        loop {
            if self.current() == Some((width as usize, pw as usize)) {
                return Ok(());
            }
            if start.elapsed() > Duration::from_secs(3) {
                break;
            }
            // Give macOS half a second to settle by itself before choosing for it.
            if start.elapsed() > Duration::from_millis(500) && picked.elapsed() > Duration::from_millis(400) {
                self.pick(width as usize, pw as usize, hz as f64);
                picked = Instant::now();
            }
            std::thread::sleep(Duration::from_millis(30));
        }
        match self.current() {
            Some((w, p)) => Err(format!("the virtual display stayed at {w} points ({p} pixels) wide")),
            None => Err("the virtual display has no mode".into()),
        }
    }

    /// The display's width in points and in pixels.
    fn current(&self) -> Option<(usize, usize)> {
        let m = CGDisplayCopyDisplayMode(self.id)?;
        Some((CGDisplayMode::width(Some(&m)), CGDisplayMode::pixel_width(Some(&m))))
    }

    /// Selects the listed mode `width` points and `pixels` wide, nearest `hz`.
    fn pick(&self, width: usize, pixels: usize, hz: f64) {
        let yes = CFBoolean::new(true);
        let options = unsafe {
            CFDictionary::<CFString, CFType>::from_slices(&[kCGDisplayShowDuplicateLowResolutionModes], &[yes.as_ref()])
        };
        let Some(all) = (unsafe { CGDisplayCopyAllDisplayModes(self.id, Some(options.as_opaque())) }) else { return };
        let all: CFRetained<CFArray<CGDisplayMode>> = unsafe { CFRetained::cast_unchecked(all) };
        let best = all
            .iter()
            .filter(|m| CGDisplayMode::width(Some(m)) == width && CGDisplayMode::pixel_width(Some(m)) == pixels)
            .min_by(|a, b| {
                let d = |m: &CGDisplayMode| (CGDisplayMode::refresh_rate(Some(m)) - hz).abs();
                d(a).total_cmp(&d(b))
            });
        if let Some(m) = best {
            unsafe { CGDisplaySetDisplayMode(self.id, Some(&m), None) };
        }
    }
}
