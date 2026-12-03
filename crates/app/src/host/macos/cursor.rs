//! The Mac's pointer image, for the PC to show as its own pointer. The PC moves that pointer
//! itself, the moment the mouse moves, so pointing has no network delay at all; only the
//! shape (arrow, I-beam, hand...) comes from here.
//!
//! macOS has no supported way to read another app's pointer any more; `currentSystemCursor`
//! still works but is deprecated and may return nothing on a newer macOS. Then the pointer is
//! drawn into the video instead (correct, but it lags like the picture).

use std::ffi::c_void;
use std::ptr::NonNull;

use objc2::rc::autoreleasepool;
use objc2_app_kit::NSCursor;
use objc2_core_foundation::{CFRetained, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{CGColorSpace, CGContext};

/// The pointer image drawn at the stream's scale: RGBA, straight alpha.
#[derive(Clone, PartialEq, Eq)]
pub struct Shape {
    pub width: u16,
    pub height: u16,
    pub hot_x: u16,
    pub hot_y: u16,
    pub rgba: Vec<u8>,
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGBitmapContextCreate(
        data: *mut c_void,
        width: usize,
        height: usize,
        bits_per_component: usize,
        bytes_per_row: usize,
        space: *const CGColorSpace,
        bitmap_info: u32,
    ) -> Option<NonNull<CGContext>>;
}

/// kCGImageAlphaPremultipliedLast | kCGBitmapByteOrder32Big: R, G, B, A bytes.
const RGBA_PREMULTIPLIED: u32 = 1 | (4 << 12);

/// The pointer now, drawn at `scale` stream pixels per point. None if macOS won't say.
pub fn current(scale: f64) -> Option<Shape> {
    autoreleasepool(|_| {
        #[allow(deprecated)]
        let cursor = NSCursor::currentSystemCursor()?;
        let image = cursor.image();
        let hot = cursor.hotSpot();
        let size = image.size();
        let w = ((size.width * scale).round() as usize).clamp(1, 256);
        let h = ((size.height * scale).round() as usize).clamp(1, 256);
        let cg = unsafe { image.CGImageForProposedRect_context_hints(std::ptr::null_mut(), None, None) }?;

        let mut rgba = vec![0u8; w * h * 4];
        let space = CGColorSpace::new_device_rgb()?;
        let ctx = unsafe {
            CGBitmapContextCreate(rgba.as_mut_ptr().cast(), w, h, 8, w * 4, &*space, RGBA_PREMULTIPLIED)
        }?;
        let ctx = unsafe { CFRetained::from_raw(ctx) };
        let rect = CGRect { origin: CGPoint { x: 0.0, y: 0.0 }, size: CGSize { width: w as f64, height: h as f64 } };
        CGContext::draw_image(Some(&ctx), rect, Some(&cg));
        drop(ctx);
        // Back to straight alpha (what Windows wants for a colour pointer).
        for px in rgba.chunks_exact_mut(4) {
            let a = px[3] as u32;
            if a > 0 && a < 255 {
                for c in &mut px[..3] {
                    *c = ((*c as u32 * 255 + a / 2) / a).min(255) as u8;
                }
            }
        }
        Some(Shape {
            width: w as u16,
            height: h as u16,
            hot_x: ((hot.x * scale).round() as usize).min(w - 1) as u16,
            hot_y: ((hot.y * scale).round() as usize).min(h - 1) as u16,
            rgba,
        })
    })
}
