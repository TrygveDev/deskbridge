//! The look: a dark rounded pill of controls at the bottom, menus that open above it, small
//! "NAME | STATE" chips. Building blocks here; the layout is in main.rs.

use gpui::prelude::FluentBuilder;
use gpui::{
    Div, ElementId, FontWeight, InteractiveElement, ParentElement, Pixels, SharedString, Stateful,
    StatefulInteractiveElement, Styled, div, px,
    rgb, rgba,
};

pub const ICON_FONT: &str = "Segoe Fluent Icons";
pub const ICON_FULLSCREEN: &str = "\u{E740}";
pub const ICON_EXIT_FULLSCREEN: &str = "\u{E73F}";
pub const ICON_SETTINGS: &str = "\u{E713}";
pub const ICON_CLOSE: &str = "\u{E8BB}";
pub const ICON_MINIMIZE: &str = "\u{E921}";
pub const ICON_GRIP: &str = "\u{E76F}";
pub const ICON_CHECK: &str = "\u{E73E}";
pub const ICON_CHEVRON_UP: &str = "\u{E70E}";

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
    div()
        .w(px(14.))
        .flex_none()
        .font_family(ICON_FONT)
        .text_size(px(12.))
        .text_color(rgb(0xffffff))
        .child(if checked { ICON_CHECK } else { "" })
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

pub fn icon_button(id: &'static str, glyph: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .size(px(32.))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .rounded(px(6.))
        .cursor_pointer()
        .font_family(ICON_FONT)
        .text_size(px(15.))
        .text_color(rgb(0xffffff))
        .hover(|s| s.bg(rgba(0xffffff26)))
        .child(glyph)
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
        .child(div().flex_none().font_family(ICON_FONT).text_size(px(9.)).child(ICON_CHEVRON_UP))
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
