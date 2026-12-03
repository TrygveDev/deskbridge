//! Window behaviour gpui doesn't offer, by wrapping its window procedure:
//! - the mouse goes to the Mac (moves, buttons, wheel), straight from the window messages;
//! - the pointer takes the Mac's pointer shape over the picture;
//! - the window moves by its grip (there's no title bar), and doesn't maximize on double-click;
//! - a click activates the window, and the Mac lets go of everything when it loses focus.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicIsize, AtomicU8, Ordering};

use proto::InputEvent;
use proto::client::CursorImage;
use proto::wire::{BUTTON_BACK, BUTTON_FORWARD, BUTTON_LEFT, BUTTON_MIDDLE, BUTTON_RIGHT};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateBitmap, CreateDIBSection, DIB_RGB_COLORS, DeleteObject,
    GetMonitorInfoW, HBITMAP, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow, ScreenToClient,
};
use windows::Win32::System::Threading::AvSetMmThreadCharacteristicsW;
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::HSTRING;

use crate::viewer::input;

static PREV_PROC: AtomicIsize = AtomicIsize::new(0);
static HWND_: AtomicIsize = AtomicIsize::new(0);
/// The controls' rectangle in client pixels; empty when they're hidden.
static CONTROLS: [AtomicI32; 4] = [const { AtomicI32::new(0) }; 4];
/// The grip that moves the window, in client pixels.
static GRIP: [AtomicI32; 4] = [const { AtomicI32::new(0) }; 4];
/// The mouse goes to the Mac (streaming, no menu open).
static FORWARD: AtomicBool = AtomicBool::new(false);
/// Buttons held down on the Mac (bit per wire button number).
static BUTTONS: AtomicU8 = AtomicU8::new(0);

/// The Mac's pointer: the latest image, the Windows cursor made from it, and its scale.
static CURSOR_IMAGE: Mutex<Option<CursorImage>> = Mutex::new(None);
static CURSOR: AtomicIsize = AtomicIsize::new(0);
/// The Mac draws the pointer into the picture: no pointer of ours over it.
static CURSOR_IN_VIDEO: AtomicBool = AtomicBool::new(false);
const WM_APP_CURSOR: u32 = WM_APP + 1;
/// The picture's width and height (0 before the first stream): the window keeps that shape.
static ASPECT: [AtomicI32; 2] = [const { AtomicI32::new(0) }; 2];
const WM_APP_ASPECT: u32 = WM_APP + 2;

pub fn hwnd(window: &gpui::Window) -> Option<HWND> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match HasWindowHandle::window_handle(window).ok()?.as_raw() {
        RawWindowHandle::Win32(h) => Some(HWND(h.hwnd.get() as _)),
        _ => None,
    }
}

/// Puts the calling thread in an MMCSS class ("Games", "Pro Audio"...), so Windows schedules
/// it ahead of ordinary work.
pub fn raise_thread_priority(task: &str) {
    let mut index = 0u32;
    let _ = unsafe { AvSetMmThreadCharacteristicsW(&HSTRING::from(task), &mut index) };
}

fn store(slots: &[AtomicI32; 4], r: Option<(i32, i32, i32, i32)>) {
    let (l, t, rt, b) = r.unwrap_or_default();
    for (slot, v) in slots.iter().zip([l, t, rt, b]) {
        slot.store(v, Ordering::Relaxed);
    }
}

fn inside(slots: &[AtomicI32; 4], x: i32, y: i32) -> bool {
    let [l, t, r, b] = slots.each_ref().map(|a| a.load(Ordering::Relaxed));
    r > l && x >= l && x < r && y >= t && y < b
}

pub fn set_controls_rect(r: Option<(i32, i32, i32, i32)>) {
    store(&CONTROLS, r);
}

pub fn set_grip_rect(r: Option<(i32, i32, i32, i32)>) {
    store(&GRIP, r);
}

/// Whether the mouse goes to the Mac. Turning it off lets go of any held button.
pub fn set_forwarding(on: bool) {
    if FORWARD.swap(on, Ordering::Relaxed) && !on {
        release_buttons();
    }
}

fn release_buttons() {
    let held = BUTTONS.swap(0, Ordering::Relaxed);
    if held != 0 {
        let p = cursor_client().unwrap_or_default();
        let (x, y) = input::to_stream(p.0, p.1).unwrap_or_default();
        for b in BUTTON_LEFT..=BUTTON_FORWARD {
            if held & 1 << b != 0 {
                input::send(InputEvent::Button { button: b, down: false, x, y });
            }
        }
        unsafe {
            let _ = ReleaseCapture();
        }
    }
}

/// A new pointer image from the Mac (any thread): the window makes it its cursor.
pub fn set_mac_cursor(img: CursorImage) {
    *CURSOR_IMAGE.lock().unwrap() = Some(img);
    post_cursor_update();
}

/// The picture's scale changed: the pointer is remade to match.
pub fn post_cursor_update() {
    let h = HWND_.load(Ordering::Relaxed);
    if h != 0 {
        unsafe {
            let _ = PostMessageW(Some(HWND(h as _)), WM_APP_CURSOR, WPARAM(0), LPARAM(0));
        }
    }
}

pub fn install(hwnd: HWND) {
    HWND_.store(hwnd.0 as isize, Ordering::Relaxed);
    let prev = unsafe { SetWindowLongPtrW(hwnd, GWLP_WNDPROC, wndproc as *const () as usize as isize) };
    PREV_PROC.store(prev, Ordering::Relaxed);
    // A stream may have started before the window was here.
    if aspect().is_some() {
        unsafe {
            let _ = PostMessageW(Some(hwnd), WM_APP_ASPECT, WPARAM(0), LPARAM(0));
        }
    }
}

/// gpui takes the resize frame away in fullscreen.
fn is_fullscreen(hwnd: HWND) -> bool {
    unsafe { (GetWindowLongPtrW(hwnd, GWL_STYLE) as u32) & WS_THICKFRAME.0 == 0 }
}

/// The picture is `width` x `height` from now on: the window takes its shape, and keeps it
/// while being resized.
pub fn set_aspect(width: u16, height: u16) {
    let old = [ASPECT[0].swap(width as i32, Ordering::Relaxed), ASPECT[1].swap(height as i32, Ordering::Relaxed)];
    if old != [width as i32, height as i32] {
        let h = HWND_.load(Ordering::Relaxed);
        if h != 0 {
            unsafe {
                let _ = PostMessageW(Some(HWND(h as _)), WM_APP_ASPECT, WPARAM(0), LPARAM(0));
            }
        }
    }
}

fn aspect() -> Option<(i32, i32)> {
    let [w, h] = ASPECT.each_ref().map(|a| a.load(Ordering::Relaxed));
    (w > 0 && h > 0).then_some((w, h))
}

/// What the window has beyond its client area (borders), across and down.
fn frame(hwnd: HWND) -> (i32, i32) {
    let (mut w, mut c) = (RECT::default(), RECT::default());
    unsafe {
        let _ = GetWindowRect(hwnd, &mut w);
        let _ = GetClientRect(hwnd, &mut c);
    }
    ((w.right - w.left) - (c.right - c.left), (w.bottom - w.top) - (c.bottom - c.top))
}

/// How wide the frame's handles are, in logical pixels: the edges move the window, the
/// corners resize it (keeping the picture's shape).
const EDGE_GRAB: i32 = 8;
const CORNER_GRAB: i32 = 24;

/// The window part at `p` (client pixels): a corner resizes, an edge moves the window, the
/// rest is the picture. `hit` is what the window would say by itself (its resize borders
/// lie partly outside the client area).
fn frame_hit(hwnd: HWND, p: POINT, hit: u32) -> u32 {
    let scale = unsafe { windows::Win32::UI::HiDpi::GetDpiForWindow(hwnd) }.max(96) as i32;
    let (edge, corner) = (EDGE_GRAB * scale / 96, CORNER_GRAB * scale / 96);
    let mut c = RECT::default();
    unsafe {
        let _ = GetClientRect(hwnd, &mut c);
    }
    let (w, h) = (c.right, c.bottom);
    let (left, right) = (p.x < corner, p.x >= w - corner);
    let (top, bottom) = (p.y < corner, p.y >= h - corner);
    let near_edge = p.x < edge || p.x >= w - edge || p.y < edge || p.y >= h - edge;
    let outside = p.x < 0 || p.y < 0 || p.x >= w || p.y >= h;
    if !near_edge && !outside {
        return hit;
    }
    match (left, right, top, bottom) {
        (true, _, true, _) => HTTOPLEFT,
        (_, true, true, _) => HTTOPRIGHT,
        (true, _, _, true) => HTBOTTOMLEFT,
        (_, true, _, true) => HTBOTTOMRIGHT,
        _ => HTCAPTION,
    }
}

/// Reshapes a window rect being dragged by `edge` to the picture's shape: the side dragged
/// leads, the other follows.
fn fit_sizing(hwnd: HWND, edge: u32, r: &mut RECT) {
    let Some((aw, ah)) = aspect() else { return };
    let (fw, fh) = frame(hwnd);
    let (cw, ch) = (r.right - r.left - fw, r.bottom - r.top - fh);
    match edge {
        WMSZ_TOP | WMSZ_BOTTOM => r.right = r.left + ch * aw / ah + fw,
        _ => {
            let h = cw * ah / aw + fh;
            if matches!(edge, WMSZ_TOP | WMSZ_TOPLEFT | WMSZ_TOPRIGHT) {
                r.top = r.bottom - h;
            } else {
                r.bottom = r.top + h;
            }
        }
    }
}

/// Gives the window the picture's shape, keeping its width (or, if that's too tall for the
/// screen, its height) and its top-left corner.
fn fit_window(hwnd: HWND) {
    let Some((aw, ah)) = aspect() else { return };
    unsafe {
        if is_fullscreen(hwnd) || IsZoomed(hwnd).as_bool() {
            return;
        }
        let (fw, fh) = frame(hwnd);
        let mut r = RECT::default();
        if GetWindowRect(hwnd, &mut r).is_err() {
            return;
        }
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let room = if GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST), &mut info).as_bool() {
            info.rcWork.bottom - info.rcWork.top
        } else {
            i32::MAX
        };
        let mut cw = r.right - r.left - fw;
        let mut ch = cw * ah / aw;
        if ch + fh > room {
            ch = room - fh;
            cw = ch * aw / ah;
        }
        if (cw + fw, ch + fh) != (r.right - r.left, r.bottom - r.top) {
            let _ = SetWindowPos(hwnd, None, 0, 0, cw + fw, ch + fh, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
        }
    }
}

fn client_point(lparam: LPARAM) -> (i32, i32) {
    ((lparam.0 & 0xFFFF) as i16 as i32, ((lparam.0 >> 16) & 0xFFFF) as i16 as i32)
}

fn cursor_client() -> Option<(i32, i32)> {
    let hwnd = HWND(HWND_.load(Ordering::Relaxed) as _);
    let mut p = POINT::default();
    unsafe {
        GetCursorPos(&mut p).ok()?;
        let _ = ScreenToClient(hwnd, &mut p);
    }
    Some((p.x, p.y))
}

/// The pointer is over the picture and the Mac gets it.
fn forwarding_at(x: i32, y: i32) -> bool {
    FORWARD.load(Ordering::Relaxed) && !inside(&CONTROLS, x, y)
}

fn button_of(msg: u32, wparam: WPARAM) -> Option<(u8, bool)> {
    let x = || if (wparam.0 >> 16) & 0xFFFF == XBUTTON1 as usize { BUTTON_BACK } else { BUTTON_FORWARD };
    Some(match msg {
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => (BUTTON_LEFT, true),
        WM_LBUTTONUP => (BUTTON_LEFT, false),
        WM_RBUTTONDOWN | WM_RBUTTONDBLCLK => (BUTTON_RIGHT, true),
        WM_RBUTTONUP => (BUTTON_RIGHT, false),
        WM_MBUTTONDOWN | WM_MBUTTONDBLCLK => (BUTTON_MIDDLE, true),
        WM_MBUTTONUP => (BUTTON_MIDDLE, false),
        WM_XBUTTONDOWN | WM_XBUTTONDBLCLK => (x(), true),
        WM_XBUTTONUP => (x(), false),
        _ => return None,
    })
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        let prev: WNDPROC = std::mem::transmute(PREV_PROC.load(Ordering::Relaxed));
        match msg {
            WM_MOUSEACTIVATE => {
                if GetForegroundWindow() != hwnd {
                    let _ = SetForegroundWindow(hwnd);
                }
                return LRESULT(MA_ACTIVATE as isize);
            }
            WM_ACTIVATE if (wparam.0 & 0xFFFF) as u32 == WA_INACTIVE => {
                // Alt+Tab'd away, or another window took over: keys up on the Mac.
                input::release_all();
                release_buttons();
            }
            WM_NCHITTEST => {
                let hit = CallWindowProcW(prev, hwnd, msg, wparam, lparam);
                if is_fullscreen(hwnd) || IsZoomed(hwnd).as_bool() {
                    return hit;
                }
                let mut p = POINT { x: client_point(lparam).0, y: client_point(lparam).1 };
                let _ = ScreenToClient(hwnd, &mut p);
                if hit.0 as u32 == HTCLIENT && inside(&GRIP, p.x, p.y) {
                    return LRESULT(HTCAPTION as isize);
                }
                return LRESULT(frame_hit(hwnd, p, hit.0 as u32) as isize);
            }
            // Moving and resizing are Windows' own (gpui would take a press inside the picture).
            WM_NCLBUTTONDOWN
                if matches!(wparam.0 as u32, HTCAPTION | HTTOPLEFT | HTTOPRIGHT | HTBOTTOMLEFT | HTBOTTOMRIGHT) =>
            {
                return DefWindowProcW(hwnd, msg, wparam, lparam);
            }
            WM_NCLBUTTONDBLCLK if wparam.0 as u32 == HTCAPTION => return LRESULT(0),
            WM_MOUSEMOVE => {
                let (x, y) = client_point(lparam);
                let held = BUTTONS.load(Ordering::Relaxed) != 0;
                if (held || forwarding_at(x, y))
                    && let Some((sx, sy)) = input::to_stream(x, y)
                {
                    input::mouse_move(sx, sy);
                }
            }
            WM_LBUTTONDOWN | WM_LBUTTONUP | WM_LBUTTONDBLCLK | WM_RBUTTONDOWN | WM_RBUTTONUP | WM_RBUTTONDBLCLK
            | WM_MBUTTONDOWN | WM_MBUTTONUP | WM_MBUTTONDBLCLK | WM_XBUTTONDOWN | WM_XBUTTONUP | WM_XBUTTONDBLCLK => {
                let (x, y) = client_point(lparam);
                let (button, down) = button_of(msg, wparam).expect("a button message");
                let bit = 1u8 << button;
                let held = BUTTONS.load(Ordering::Relaxed);
                let ours = if down { forwarding_at(x, y) } else { held & bit != 0 };
                if ours && let Some((sx, sy)) = input::to_stream(x, y) {
                    input::send(InputEvent::Button { button, down, x: sx, y: sy });
                    if down {
                        // Keep getting the mouse while a button is down, outside the window too.
                        if held == 0 {
                            SetCapture(hwnd);
                        }
                        BUTTONS.fetch_or(bit, Ordering::Relaxed);
                    } else {
                        let rest = BUTTONS.fetch_and(!bit, Ordering::Relaxed) & !bit;
                        if rest == 0 {
                            let _ = ReleaseCapture();
                        }
                    }
                    // gpui doesn't need these (it would only start its own capture).
                    return LRESULT(if matches!(msg, WM_XBUTTONDOWN | WM_XBUTTONUP | WM_XBUTTONDBLCLK) { 1 } else { 0 });
                }
            }
            WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
                // These carry screen coordinates.
                let mut p = POINT { x: client_point(lparam).0, y: client_point(lparam).1 };
                let _ = ScreenToClient(hwnd, &mut p);
                if forwarding_at(p.x, p.y) {
                    let delta = ((wparam.0 >> 16) & 0xFFFF) as i16;
                    let e = if msg == WM_MOUSEWHEEL {
                        InputEvent::Scroll { dx: 0, dy: delta }
                    } else {
                        InputEvent::Scroll { dx: delta, dy: 0 }
                    };
                    input::send(e);
                    return LRESULT(0);
                }
            }
            WM_CAPTURECHANGED if lparam.0 != hwnd.0 as isize => {
                // Something else took the mouse mid-drag: finish the drag on the Mac.
                if BUTTONS.load(Ordering::Relaxed) != 0 {
                    release_buttons();
                }
            }
            // The edges move the window, the corners resize it: say so with the pointer.
            WM_SETCURSOR if matches!((lparam.0 & 0xFFFF) as u32, HTCAPTION | HTTOPLEFT | HTTOPRIGHT | HTBOTTOMLEFT | HTBOTTOMRIGHT) => {
                let shape = match (lparam.0 & 0xFFFF) as u32 {
                    HTTOPLEFT | HTBOTTOMRIGHT => IDC_SIZENWSE,
                    HTTOPRIGHT | HTBOTTOMLEFT => IDC_SIZENESW,
                    _ => IDC_SIZEALL,
                };
                if let Ok(c) = LoadCursorW(None, shape) {
                    SetCursor(Some(c));
                }
                return LRESULT(1);
            }
            WM_SETCURSOR if (lparam.0 & 0xFFFF) as u32 == HTCLIENT => {
                if let Some((x, y)) = cursor_client()
                    && forwarding_at(x, y)
                {
                    apply_cursor();
                    return LRESULT(1);
                }
            }
            WM_SIZING if lparam.0 != 0 && !is_fullscreen(hwnd) => {
                let _ = CallWindowProcW(prev, hwnd, msg, wparam, lparam);
                fit_sizing(hwnd, wparam.0 as u32, &mut *(lparam.0 as *mut RECT));
                return LRESULT(1);
            }
            WM_APP_ASPECT => {
                fit_window(hwnd);
                return LRESULT(0);
            }
            WM_APP_CURSOR => {
                rebuild_cursor();
                if let Some((x, y)) = cursor_client()
                    && forwarding_at(x, y)
                    && pointer_over_us(hwnd)
                {
                    apply_cursor();
                }
                return LRESULT(0);
            }
            _ => {}
        }
        CallWindowProcW(prev, hwnd, msg, wparam, lparam)
    }
}

fn pointer_over_us(hwnd: HWND) -> bool {
    unsafe {
        let mut p = POINT::default();
        if GetCursorPos(&mut p).is_err() {
            return false;
        }
        let top = WindowFromPoint(p);
        top == hwnd || GetAncestor(top, GA_ROOT) == hwnd
    }
}

/// Shows the Mac's pointer (or none, when the Mac draws it into the picture; or an arrow
/// until its shape arrives).
fn apply_cursor() {
    unsafe {
        if CURSOR_IN_VIDEO.load(Ordering::Relaxed) {
            SetCursor(None);
            return;
        }
        let h = CURSOR.load(Ordering::Relaxed);
        if h != 0 {
            SetCursor(Some(HCURSOR(h as _)));
        } else {
            SetCursor(LoadCursorW(None, IDC_ARROW).ok());
        }
    }
}

/// Remakes the Windows cursor from the Mac's image at the picture's scale (window thread).
fn rebuild_cursor() {
    let scale = input::video_scale().clamp(0.25, 4.0);
    let image = CURSOR_IMAGE.lock().unwrap().clone();
    let Some(img) = image else { return };
    if img.width == 0 || img.height == 0 {
        CURSOR_IN_VIDEO.store(true, Ordering::Relaxed);
        return;
    }
    CURSOR_IN_VIDEO.store(false, Ordering::Relaxed);
    let Some(new) = make_cursor(&img, scale) else { return };
    let old = CURSOR.swap(new.0 as isize, Ordering::Relaxed);
    if old != 0 {
        apply_cursor();
        unsafe {
            let _ = DestroyCursor(HCURSOR(old as _));
        }
    }
}

/// A colour cursor from straight-alpha RGBA, scaled (bilinear) by `scale`.
fn make_cursor(img: &CursorImage, scale: f32) -> Option<HCURSOR> {
    let (sw, sh) = (img.width as usize, img.height as usize);
    let w = ((sw as f32 * scale).round() as usize).clamp(1, 256);
    let h = ((sh as f32 * scale).round() as usize).clamp(1, 256);
    let mut bgra = vec![0u8; w * h * 4];
    let sample = |x: usize, y: usize, c: usize| img.rgba[(y.min(sh - 1) * sw + x.min(sw - 1)) * 4 + c] as f32;
    for y in 0..h {
        for x in 0..w {
            let fx = ((x as f32 + 0.5) * sw as f32 / w as f32 - 0.5).max(0.0);
            let fy = ((y as f32 + 0.5) * sh as f32 / h as f32 - 0.5).max(0.0);
            let (x0, y0) = (fx as usize, fy as usize);
            let (tx, ty) = (fx - x0 as f32, fy - y0 as f32);
            // Weight colour by alpha so transparent pixels don't darken the edges.
            let mut px = [0f32; 4];
            for (dx, dy, wgt) in [(0, 0, (1.0 - tx) * (1.0 - ty)), (1, 0, tx * (1.0 - ty)), (0, 1, (1.0 - tx) * ty), (1, 1, tx * ty)] {
                let a = sample(x0 + dx, y0 + dy, 3) * wgt;
                for c in 0..3 {
                    px[c] += sample(x0 + dx, y0 + dy, c) * a;
                }
                px[3] += a;
            }
            let o = (y * w + x) * 4;
            if px[3] > 0.0 {
                bgra[o] = (px[2] / px[3]).round() as u8;
                bgra[o + 1] = (px[1] / px[3]).round() as u8;
                bgra[o + 2] = (px[0] / px[3]).round() as u8;
            }
            bgra[o + 3] = px[3].round().min(255.0) as u8;
        }
    }
    let hot_x = ((img.hot_x as f32 * scale).round() as u32).min(w as u32 - 1);
    let hot_y = ((img.hot_y as f32 * scale).round() as u32).min(h as u32 - 1);
    unsafe {
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w as i32,
                biHeight: -(h as i32), // top-down
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        let color: HBITMAP = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
        std::ptr::copy_nonoverlapping(bgra.as_ptr(), bits as *mut u8, bgra.len());
        let mask_bits = vec![0u8; w.div_ceil(16) * 2 * h];
        let mask = CreateBitmap(w as i32, h as i32, 1, 1, Some(mask_bits.as_ptr().cast()));
        let icon = ICONINFO { fIcon: false.into(), xHotspot: hot_x, yHotspot: hot_y, hbmMask: mask, hbmColor: color };
        let cursor = CreateIconIndirect(&icon);
        let _ = DeleteObject(color.into());
        let _ = DeleteObject(mask.into());
        cursor.ok().map(|c| HCURSOR(c.0))
    }
}

/// The pointer in client pixels, if it's over this window's client area.
pub fn cursor_in_client(hwnd: HWND) -> Option<(i32, i32)> {
    unsafe {
        let mut p = POINT::default();
        GetCursorPos(&mut p).ok()?;
        let top = WindowFromPoint(p);
        if top != hwnd && GetAncestor(top, GA_ROOT) != hwnd {
            return None;
        }
        let mut cr = RECT::default();
        GetClientRect(hwnd, &mut cr).ok()?;
        let _ = ScreenToClient(hwnd, &mut p);
        (p.x >= 0 && p.y >= 0 && p.x < cr.right && p.y < cr.bottom).then_some((p.x, p.y))
    }
}

/// Whether Windows wants interface animations (Settings › Accessibility › Animation effects).
pub fn animations_enabled() -> bool {
    let mut on = windows::core::BOOL(1);
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some(&mut on as *mut _ as *mut _),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    ok.is_err() || on.as_bool()
}
