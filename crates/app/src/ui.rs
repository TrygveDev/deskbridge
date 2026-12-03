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

pub fn header(text: impl Into<SharedString>) -> Div {
    div()
        .px(px(10.))
        .pt(px(8.))
        .pb(px(4.))
        .text_size(px(10.))
        .font_weight(FontWeight::BOLD)
        .text_color(rgba(0xffffff66))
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
        .when(enabled, |d| d.cursor_pointer().hover(|s| s.bg(rgba(0xffffff1f))))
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
        .child(icon(name, 16.).text_color(rgb(0xffffff)))
}

/// A "NAME | STATE" toggle, a fixed `width` so the pill doesn't jump as states change.
pub fn chip(id: &'static str, name: &'static str, state: String, on: bool, width: f32) -> Stateful<Div> {
    div()
        .id(id)
        .h(px(24.))
        .w(px(width))
        .mx(px(2.))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .gap(px(5.))
        .rounded(px(5.))
        .cursor_pointer()
        .text_size(px(11.))
        .font_weight(FontWeight::BOLD)
        .when(on, |d| d.bg(rgb(0xffffff)).text_color(rgb(0x000000)))
        .when(!on, |d| d.border_1().border_color(rgba(0xffffff55)).text_color(rgba(0xffffffaa)).hover(|s| s.bg(rgba(0xffffff26))))
        .child(name)
        .child(div().opacity(0.45).child("|"))
        .child(state)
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

pub const ACCENT: u32 = 0x4f8cff;
pub const PAGE: u32 = 0x0f1115;
pub const CARD: u32 = 0x181b21;
pub const LINE: u32 = 0x262a33;
pub const TEXT: u32 = 0xeef0f4;
pub const MUTED: u32 = 0x9aa1ad;

/// A rounded card on the page.
pub fn card() -> Div {
    div().flex().flex_col().p(px(18.)).gap(px(10.)).rounded(px(12.)).bg(rgb(CARD)).border_1().border_color(rgb(LINE))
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
        .rounded(px(8.))
        .cursor_pointer()
        .text_size(px(13.))
        .font_weight(FontWeight::MEDIUM)
        .when(primary, |d| d.bg(rgb(ACCENT)).text_color(rgb(0xffffff)).hover(|s| s.bg(rgb(0x6a9dff))))
        .when(!primary, |d| {
            d.bg(rgba(0xffffff0f)).border_1().border_color(rgb(LINE)).text_color(rgb(TEXT)).hover(|s| s.bg(rgba(0xffffff1f)))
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

/// An icon in a rounded square, for list rows.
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
        .bg(if on { rgb(ACCENT) } else { rgba(0xffffff2e) })
        .child(div().absolute().top(px(3.)).left(px(if on { 17. } else { 3. })).size(px(14.)).rounded_full().bg(rgb(0xffffff)))
}

pub fn dot(color: u32) -> Div {
    div().size(px(7.)).flex_none().rounded_full().bg(rgb(color))
}

pub fn divider() -> Div {
    div().w(px(1.)).h(px(18.)).mx(px(4.)).flex_none().bg(rgba(0xffffff33))
}

/// A damped spring for the controls sliding in and out: retargeting keeps the velocity, so it
/// turns around smoothly.
#[derive(Clone, Copy)]
pub struct Spring {
    pub pos: f32,
    vel: f32,
}

impl Spring {
    const STIFFNESS: f32 = 380.0;
    const DAMPING_RATIO: f32 = 0.75;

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

// Motion: things arrive (fade and rise, one after another), spinners turn, live dots breathe.
// Each animation is keyed by its element id: a new id (a new page, step or row) plays it again.

use gpui::{Animation, AnimationExt, Transformation, percentage};
use std::time::Duration;

/// Fades `el` in while it rises a few pixels, starting `delay_ms` after it first appears.
pub fn appear<E: Styled + IntoElement + 'static>(
    id: impl Into<ElementId>,
    delay_ms: u64,
    el: E,
) -> gpui::AnimationElement<E> {
    let total = 380 + delay_ms;
    let start = delay_ms as f32 / total as f32;
    el.with_animation(
        id,
        Animation::new(Duration::from_millis(total)).with_easing(move |t| {
            let t = ((t - start) / (1.0 - start)).clamp(0.0, 1.0);
            gpui::ease_out_quint()(t)
        }),
        |el, t| el.opacity(t).relative().top(px((1.0 - t) * 10.0)),
    )
}

/// A page sliding in from the right (onboarding steps).
pub fn slide_in<E: Styled + IntoElement + 'static>(id: impl Into<ElementId>, el: E) -> gpui::AnimationElement<E> {
    el.with_animation(
        id,
        Animation::new(Duration::from_millis(420)).with_easing(gpui::ease_out_quint()),
        |el, t| el.opacity(t).relative().left(px((1.0 - t) * 28.0)),
    )
}

/// A turning ring, for "working on it".
pub fn spinner(id: impl Into<ElementId>, size: f32, color: u32) -> impl IntoElement {
    icon("refresh", size)
        .text_color(rgb(color))
        .with_animation(id, Animation::new(Duration::from_millis(900)).repeat(), |svg, t| {
            svg.with_transformation(Transformation::rotate(percentage(t)))
        })
}

/// A dot that breathes: something live.
pub fn pulse_dot(id: impl Into<ElementId>, color: u32) -> impl IntoElement {
    div()
        .size(px(8.))
        .flex_none()
        .rounded_full()
        .bg(rgb(color))
        .with_animation(id, Animation::new(Duration::from_millis(1600)).repeat().with_easing(gpui::ease_in_out), |d, t| {
            // 1 → 0.35 → 1
            d.opacity(1.0 - 0.65 * (1.0 - (2.0 * t - 1.0).abs()))
        })
}

/// A pop: drops in from slightly above with a small overshoot, and settles (a tick appearing).
pub fn pop<E: Styled + IntoElement + 'static>(id: impl Into<ElementId>, el: E) -> gpui::AnimationElement<E> {
    el.with_animation(id, Animation::new(Duration::from_millis(520)), |el, t| {
        // Back-out easing: past 1 and back.
        let c = 1.9;
        let u = t - 1.0;
        let y = 1.0 + (c + 1.0) * u * u * u + c * u * u;
        el.opacity((t * 2.5).min(1.0)).relative().top(px((1.0 - y) * -14.0))
    })
}

/// A shell command to copy (Linux setup).
pub fn command(text: &'static str) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(8.))
        .px(px(12.))
        .py(px(9.))
        .rounded(px(8.))
        .bg(rgb(0x0b0d11))
        .border_1()
        .border_color(rgb(LINE))
        .font_family("monospace")
        .text_size(px(12.5))
        .text_color(rgb(0xd7dde8))
        .child(div().text_color(rgb(0x6b7385)).child("$"))
        .child(div().flex_1().min_w(px(0.)).child(text))
}
