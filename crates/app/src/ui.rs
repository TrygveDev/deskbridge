//! The look: dark, rounded, quiet. In the viewer, a pill of controls at the bottom with menus
//! that open above it and "NAME | STATE" chips; in the app, cards and buttons. Building blocks
//! here; the layouts are in `viewer::view` and `shell`.

use std::borrow::Cow;

use gpui::prelude::FluentBuilder;
use gpui::{
    AssetSource, Div, ElementId, FontWeight, InteractiveElement, IntoElement, ParentElement, Pixels, SharedString,
    Stateful, StatefulInteractiveElement, Styled, Svg, div, px, rgb, rgba, svg,
};

/// Icons, drawn in the text colour (see `icon`).
pub const ICON_FULLSCREEN: &str = "fullscreen";
pub const ICON_EXIT_FULLSCREEN: &str = "exit-fullscreen";
pub const ICON_SETTINGS: &str = "settings";
pub const ICON_CLOSE: &str = "close";
pub const ICON_MINIMIZE: &str = "minimize";
pub const ICON_GRIP: &str = "grip";
pub const ICON_CHECK: &str = "check";
pub const ICON_CHEVRON_UP: &str = "chevron-up";

macro_rules! icons {
    ($($name:literal),* $(,)?) => {
        const ICONS: &[(&str, &[u8])] = &[$((concat!("icons/", $name, ".svg"), include_bytes!(concat!("../assets/icons/", $name, ".svg")))),*];
    };
}
icons!(
    "arrow-right", "cast", "check", "chevron-left", "chevron-right", "chevron-up", "close", "exit-fullscreen",
    "external", "fullscreen", "grip", "info", "laptop", "link", "lock", "menu", "minimize", "monitor", "phone",
    "power", "refresh", "search", "server", "settings", "shield", "user", "warning", "x-circle",
);

/// The app's built-in files (the icons, and the app icon).
pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> gpui::Result<Option<Cow<'static, [u8]>>> {
        if path == "logo.png" {
            return Ok(Some(Cow::Borrowed(LOGO)));
        }
        Ok(ICONS.iter().find(|(p, _)| *p == path).map(|(_, b)| Cow::Borrowed(*b)))
    }

    fn list(&self, path: &str) -> gpui::Result<Vec<SharedString>> {
        Ok(ICONS.iter().filter(|(p, _)| p.starts_with(path)).map(|(p, _)| SharedString::from(*p)).collect())
    }
}

/// The app icon, for the about box and onboarding.
const LOGO: &[u8] = include_bytes!("../assets/logo.png");

/// The app icon, `size` pixels square.
pub fn logo(size: f32) -> gpui::Img {
    static IMAGE: std::sync::OnceLock<std::sync::Arc<gpui::Image>> = std::sync::OnceLock::new();
    let image = IMAGE.get_or_init(|| std::sync::Arc::new(gpui::Image::from_bytes(gpui::ImageFormat::Png, LOGO.to_vec())));
    gpui::img(image.clone()).size(px(size)).flex_none()
}

/// An icon by name, `size` pixels square, in the text colour.
pub fn icon(name: &'static str, size: f32) -> Svg {
    svg().path(SharedString::from(format!("icons/{name}.svg"))).size(px(size)).flex_none()
}

pub const GREEN: u32 = 0x3ddc84;
pub const AMBER: u32 = 0xffb020;
pub const RED: u32 = 0xff5a52;

/// A menu: dark, rounded, scrolling once taller than `max_height`.
pub fn panel(id: &'static str, width: f32, max_height: Pixels) -> Stateful<Div> {
    div()
        .id(id)
        .w(px(width))
        .max_h(max_height)
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .p(px(4.))
        .rounded(px(10.))
        .bg(rgba(0x121212f5))
        .border_1()
        .border_color(rgba(0xffffff1a))
}

/// A small section label in a menu (sentence case).
pub fn header(text: impl Into<SharedString>) -> Div {
    div()
        .px(px(10.))
        .pt(px(8.))
        .pb(px(4.))
        .text_size(px(11.5))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgba(0xffffff8c))
        .child(text.into())
}

pub fn note(text: impl Into<SharedString>) -> Div {
    div().px(px(10.)).pb(px(6.)).text_size(px(11.)).text_color(rgba(0xffffff80)).child(text.into())
}

pub fn rule() -> Div {
    div().h(px(1.)).mx(px(6.)).my(px(4.)).bg(rgba(0xffffff1a))
}

fn check(checked: bool) -> Div {
    div().w(px(14.)).flex_none().when(checked, |d| d.child(icon(ICON_CHECK, 13.).text_color(rgb(0xffffff))))
}

/// A label, with a grey line under it.
fn label(text: impl Into<SharedString>, detail: Option<String>) -> Div {
    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w(px(0.))
        .child(div().text_size(px(13.)).text_color(rgb(0xffffff)).child(text.into()))
        .children(detail.map(|d| div().text_size(px(11.)).text_color(rgba(0xffffff80)).child(d)))
}

pub fn row(id: impl Into<ElementId>, enabled: bool) -> Stateful<Div> {
    div()
        .id(id.into())
        .flex()
        .items_center()
        .gap(px(8.))
        .px(px(10.))
        .py(px(6.))
        .rounded(px(6.))
        .when(enabled, |d| d.cursor_pointer().hover(|s| s.bg(rgba(0xffffff1f))).active(|s| s.bg(rgba(0xffffff2e))))
        .when(!enabled, |d| d.opacity(0.4))
}

/// One choice of several, ticked when it's the one picked.
pub fn item(id: impl Into<ElementId>, text: String, detail: Option<String>, checked: bool, enabled: bool) -> Stateful<Div> {
    row(id, enabled).child(check(checked)).child(label(text, detail))
}

/// An on/off setting: its label, and a switch at the right.
pub fn switch(id: &'static str, text: &'static str, on: bool) -> Stateful<Div> {
    let knob = div()
        .relative()
        .w(px(28.))
        .h(px(16.))
        .flex_none()
        .rounded_full()
        .bg(if on { rgb(0xffffff) } else { rgba(0xffffff2e) })
        .child(
            div()
                .absolute()
                .top(px(2.))
                .left(px(if on { 14. } else { 2. }))
                .size(px(12.))
                .rounded_full()
                .bg(if on { rgb(0x121212) } else { rgb(0xffffff) }),
        );
    row(id, true).gap(px(12.)).child(label(text, None)).child(knob)
}

pub fn icon_button(id: &'static str, name: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .size(px(32.))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .rounded(px(6.))
        .cursor_pointer()
        .hover(|s| s.bg(rgba(0xffffff26)))
        .active(|s| s.bg(rgba(0xffffff3d)))
        .child(icon(name, 16.).text_color(rgb(0xffffff)))
}

/// An on/off toggle in the pill: filled when on, outlined when off; a fixed `width` so the
/// pill doesn't shift.
pub fn chip(id: &'static str, name: &'static str, on: bool, width: f32) -> Stateful<Div> {
    div()
        .id(id)
        .h(px(24.))
        .w(px(width))
        .mx(px(2.))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .rounded(px(6.))
        .cursor_pointer()
        .text_size(px(12.))
        .font_weight(FontWeight::MEDIUM)
        .when(on, |d| d.bg(rgb(0xffffff)).text_color(rgb(0x000000)).active(|s| s.opacity(0.85)))
        .when(!on, |d| {
            d.border_1()
                .border_color(rgba(0xffffff55))
                .text_color(rgba(0xffffffcc))
                .hover(|s| s.bg(rgba(0xffffff26)))
                .active(|s| s.bg(rgba(0xffffff3d)))
        })
        .child(name)
}

/// A button that opens a menu: its text and a small chevron.
pub fn menu_button(id: &'static str, text: String, open: bool) -> Stateful<Div> {
    div()
        .id(id)
        .h(px(24.))
        .px(px(6.))
        .flex()
        .flex_none()
        .items_center()
        .gap(px(5.))
        .rounded(px(5.))
        .cursor_pointer()
        .text_size(px(12.))
        .text_color(rgba(0xffffffcc))
        .hover(|s| s.bg(rgba(0xffffff26)))
        .when(open, |d| d.bg(rgba(0xffffff26)))
        .child(text)
        .child(icon(ICON_CHEVRON_UP, 10.).text_color(rgba(0xffffffcc)))
}

// The app's windows: a dark page with cards.

pub const ACCENT: u32 = 0x2e6fe6;
pub const PAGE: u32 = 0x0f1115;
pub const CARD: u32 = 0x181b21;
pub const LINE: u32 = 0x262a33;
pub const TEXT: u32 = 0xeef0f4;
pub const MUTED: u32 = 0x9aa1ad;
/// The keyboard focus ring.
pub const FOCUS: u32 = 0x8fb4ff;

/// A rounded card on the page.
pub fn card() -> Div {
    div().flex().flex_col().p(px(18.)).gap(px(10.)).rounded(px(10.)).bg(rgb(CARD)).border_1().border_color(rgb(LINE))
}

pub fn title(text: impl Into<SharedString>) -> Div {
    div().text_size(px(22.)).font_weight(FontWeight::SEMIBOLD).text_color(rgb(TEXT)).child(text.into())
}

pub fn subtitle(text: impl Into<SharedString>) -> Div {
    div().text_size(px(15.)).font_weight(FontWeight::SEMIBOLD).text_color(rgb(TEXT)).child(text.into())
}

pub fn body(text: impl Into<SharedString>) -> Div {
    div().text_size(px(13.)).line_height(px(19.)).text_color(rgb(MUTED)).child(text.into())
}

/// A button: filled (the main action) or quiet.
pub fn button(id: impl Into<ElementId>, text: impl Into<SharedString>, primary: bool) -> Stateful<Div> {
    div()
        .id(id.into())
        .h(px(34.))
        .px(px(16.))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .gap(px(6.))
        .rounded(px(6.))
        .cursor_pointer()
        .text_size(px(13.))
        .font_weight(FontWeight::MEDIUM)
        // A border on every button, so the focus ring (a border colour) doesn't shift layout.
        .border_1()
        .border_color(gpui::transparent_black())
        // Feedback on the press itself, not the release.
        .when(primary, |d| {
            d.bg(rgb(ACCENT)).text_color(rgb(0xffffff)).hover(|s| s.bg(rgb(0x3d7ef0))).active(|s| s.bg(rgb(0x2560c9)))
        })
        .when(!primary, |d| {
            d.bg(rgba(0xffffff0f))
                .border_1()
                .border_color(rgb(LINE))
                .text_color(rgb(TEXT))
                .hover(|s| s.bg(rgba(0xffffff1f)))
                .active(|s| s.bg(rgba(0xffffff2e)))
        })
        .child(text.into())
}

/// A small coloured label ("Online", "This computer").
pub fn badge(text: impl Into<SharedString>, color: u32) -> Div {
    div()
        .px(px(7.))
        .py(px(2.))
        .rounded(px(5.))
        .bg(rgba((color << 8) | 0x26))
        .text_size(px(11.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgb(color))
        .child(text.into())
}

/// An icon in a rounded square, for list rows (it identifies the row: a device's kind).
pub fn tile(name: &'static str, color: u32) -> Div {
    div()
        .size(px(36.))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .rounded(px(9.))
        .bg(rgba((color << 8) | 0x22))
        .child(icon(name, 18.).text_color(rgb(color)))
}

/// A row with a label on the left and something (a switch, a button) on the right.
pub fn setting_row(label: impl Into<SharedString>, detail: Option<String>, right: impl IntoElement) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(12.))
        .py(px(6.))
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w(px(0.))
                .child(div().text_size(px(13.)).text_color(rgb(TEXT)).child(label.into()))
                .children(detail.map(|d| div().text_size(px(12.)).text_color(rgb(MUTED)).child(d))),
        )
        .child(right)
}

/// Just the knob of a switch.
pub fn toggle(id: impl Into<ElementId>, on: bool) -> Stateful<Div> {
    div()
        .id(id.into())
        .relative()
        .w(px(34.))
        .h(px(20.))
        .flex_none()
        .cursor_pointer()
        .rounded_full()
        .border_1()
        .border_color(gpui::transparent_black())
        .bg(if on { rgb(ACCENT) } else { rgba(0xffffff2e) })
        .child(div().absolute().top(px(2.)).left(px(if on { 16. } else { 2. })).size(px(14.)).rounded_full().bg(rgb(0xffffff)))
}

pub fn dot(color: u32) -> Div {
    div().size(px(7.)).flex_none().rounded_full().bg(rgb(color))
}

pub fn divider() -> Div {
    div().w(px(1.)).h(px(18.)).mx(px(4.)).flex_none().bg(rgba(0xffffff33))
}

/// A live spring for the viewer's controls sliding in and out: retargeting mid-flight keeps the
/// velocity, so it turns around smoothly when you change your mind.
#[derive(Clone, Copy)]
pub struct Spring {
    pub pos: f32,
    vel: f32,
}

impl Spring {
    // Response 0.35 s, critically damped (docs/DESIGN.md): stiffness = (2π / response)².
    const STIFFNESS: f32 = 322.0;
    const DAMPING_RATIO: f32 = 1.0;

    pub fn at(pos: f32) -> Spring {
        Spring { pos, vel: 0.0 }
    }

    /// Moves `dt` seconds towards `target`; true while still moving.
    pub fn step(&mut self, target: f32, dt: f32) -> bool {
        let damping = 2.0 * Self::DAMPING_RATIO * Self::STIFFNESS.sqrt();
        let mut left = dt.clamp(0.0, 0.1);
        while left > 0.0 {
            let h = left.min(0.004);
            self.vel += (-Self::STIFFNESS * (self.pos - target) - damping * self.vel) * h;
            self.pos += self.vel * h;
            left -= h;
        }
        let settled = (self.pos - target).abs() < 0.001 && self.vel.abs() < 0.01;
        if settled {
            self.snap(target);
        }
        !settled
    }

    pub fn snap(&mut self, target: f32) {
        self.pos = target;
        self.vel = 0.0;
    }
}

// Motion. Every transition is a spring (see docs/DESIGN.md): critically damped, response
// 0.35 s, so it settles without bouncing. gpui animations run on a 0..1 clock; `spring` maps
// that clock onto the spring's real displacement curve over its settle time. Each animation
// is keyed by its element id: a new id (a new page, step or row) plays it again.

use gpui::{Animation, AnimationExt, Transformation, percentage};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// The OS asked for less motion: transitions become instant.
static REDUCE_MOTION: AtomicBool = AtomicBool::new(false);

pub fn set_reduce_motion(on: bool) {
    REDUCE_MOTION.store(on, Ordering::Relaxed);
}

/// A damped spring from 0 to 1: `response` is roughly its period in seconds, `damping` its
/// damping ratio (1 = critically damped, no overshoot). Returns how long it takes to settle
/// (within 0.1%) and the curve over that time, normalised to end exactly at 1.
pub fn spring(response: f32, damping: f32) -> (Duration, impl Fn(f32) -> f32 + Clone) {
    let omega = std::f32::consts::TAU / response.max(0.01);
    let zeta = damping.clamp(0.05, 1.0);
    let x = move |t: f32| -> f32 {
        if zeta >= 0.999 {
            1.0 - (1.0 + omega * t) * (-omega * t).exp()
        } else {
            let wd = omega * (1.0 - zeta * zeta).sqrt();
            let decay = (-zeta * omega * t).exp();
            1.0 - decay * ((wd * t).cos() + zeta * omega / wd * (wd * t).sin())
        }
    };
    // Settle time: when the envelope is within 0.1% of rest.
    let settle = (9.2_f32 / (zeta * omega)).max(0.05);
    let end = x(settle);
    (Duration::from_secs_f32(settle), move |p: f32| x(p * settle) / end)
}

/// The house spring: critically damped, 0.35 s.
fn house() -> Animation {
    if REDUCE_MOTION.load(Ordering::Relaxed) {
        return Animation::new(Duration::from_millis(1));
    }
    let (d, curve) = spring(0.35, 1.0);
    Animation::new(d).with_easing(curve)
}

/// The house spring, starting `delay_ms` later (for things that arrive one after another).
fn house_after(delay_ms: u64) -> Animation {
    if REDUCE_MOTION.load(Ordering::Relaxed) || delay_ms == 0 {
        return house();
    }
    let (d, curve) = spring(0.35, 1.0);
    let delay = delay_ms as f32 / 1000.0;
    let total = d.as_secs_f32() + delay;
    let start = delay / total;
    Animation::new(Duration::from_secs_f32(total)).with_easing(move |t| curve(((t - start) / (1.0 - start)).clamp(0.0, 1.0)))
}

/// Settles `el` into place from a few pixels below (things arriving; rows one after another).
pub fn appear<E: Styled + IntoElement + 'static>(
    id: impl Into<ElementId>,
    delay_ms: u64,
    el: E,
) -> gpui::AnimationElement<E> {
    el.with_animation(id, house_after(delay_ms), |el, t| el.opacity(t.min(1.0)).relative().top(px((1.0 - t) * 10.0)))
}

/// Settles `el` down from just above (a menu hanging from the button that opened it).
pub fn drop_in<E: Styled + IntoElement + 'static>(id: impl Into<ElementId>, el: E) -> gpui::AnimationElement<E> {
    el.with_animation(id, house(), |el, t| el.opacity(t.min(1.0)).relative().top(px((1.0 - t) * -8.0)))
}

/// A page sliding in from the side you're moving toward: forward from the right, back from
/// the left.
pub fn slide_in<E: Styled + IntoElement + 'static>(
    id: impl Into<ElementId>,
    from_left: bool,
    el: E,
) -> gpui::AnimationElement<E> {
    let dir = if from_left { -1.0 } else { 1.0 };
    el.with_animation(id, house(), move |el, t| el.opacity(t.min(1.0)).relative().left(px((1.0 - t) * 32.0 * dir)))
}

/// A turning ring, for work really in progress (it goes when the work is done).
pub fn spinner(id: impl Into<ElementId>, size: f32, color: u32) -> impl IntoElement {
    icon("refresh", size).text_color(rgb(color)).with_animation(
        id,
        Animation::new(Duration::from_millis(if REDUCE_MOTION.load(Ordering::Relaxed) { 2400 } else { 900 })).repeat(),
        |svg, t| svg.with_transformation(Transformation::rotate(percentage(t))),
    )
}

/// A shell command to copy (Linux setup).
pub fn command(text: &'static str) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(8.))
        .px(px(12.))
        .py(px(9.))
        .rounded(px(6.))
        .bg(rgb(0x0b0d11))
        .border_1()
        .border_color(rgb(LINE))
        .font_family("monospace")
        .text_size(px(12.5))
        .text_color(rgb(0xd7dde8))
        .child(div().text_color(rgb(0x6b7385)).child("$"))
        .child(div().flex_1().min_w(px(0.)).child(text))
}

#[cfg(test)]
mod tests {
    use super::spring;

    #[test]
    fn springs_start_at_zero_settle_at_one_and_critical_ones_never_overshoot() {
        let (d, curve) = spring(0.35, 1.0);
        assert!((0.45..0.6).contains(&d.as_secs_f32()), "{d:?}");
        assert!(curve(0.0).abs() < 1e-6);
        assert!((curve(1.0) - 1.0).abs() < 1e-6);
        let mut last = 0.0;
        for i in 1..=100 {
            let v = curve(i as f32 / 100.0);
            assert!(v >= last - 1e-6 && v <= 1.0 + 1e-6, "critically damped: monotonic, no overshoot");
            last = v;
        }
        // An underdamped one does overshoot.
        let (_, bouncy) = spring(0.35, 0.6);
        assert!((0..100).any(|i| bouncy(i as f32 / 100.0) > 1.01));
    }
}
