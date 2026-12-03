//! Help: how to connect, the viewer's shortcuts, tips for a smooth picture, and what to do
//! when something's off. A plain document: headings and short text, easy to scan.

use gpui::{Context, FontWeight, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement, Styled, div, px, rgb, rgba};

use super::Home;
use crate::ui;

/// A section: a heading and what's under it.
fn section(title: &'static str, body: impl IntoElement) -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .gap(px(8.))
        .pt(px(18.))
        .child(div().text_size(px(15.)).font_weight(FontWeight::SEMIBOLD).text_color(rgb(ui::TEXT)).child(title))
        .child(body)
}

/// Sequential steps, numbered plainly.
fn steps(items: &[&'static str]) -> gpui::Div {
    div().flex().flex_col().gap(px(6.)).children(items.iter().enumerate().map(|(n, t)| {
        div()
            .flex()
            .gap(px(8.))
            .child(div().w(px(16.)).flex_none().text_size(px(13.)).text_color(rgb(ui::MUTED)).child(format!("{}.", n + 1)))
            .child(ui::body(*t).flex_1().min_w(px(0.)))
    }))
}

/// Points in no particular order.
fn points(items: &[&'static str]) -> gpui::Div {
    div().flex().flex_col().gap(px(6.)).children(items.iter().map(|t| {
        div()
            .flex()
            .gap(px(8.))
            .child(div().w(px(16.)).flex_none().text_size(px(13.)).text_color(rgb(ui::MUTED)).child("·"))
            .child(ui::body(*t).flex_1().min_w(px(0.)))
    }))
}

fn keys(rows: &[(&'static str, &'static str)]) -> gpui::Div {
    div().flex().flex_col().gap(px(6.)).children(rows.iter().map(|(k, what)| {
        div()
            .flex()
            .items_center()
            .gap(px(12.))
            .child(
                // Key combinations as a key cap as wide as its text; gestures as plain text.
                div().w(px(180.)).flex_none().flex().child(if k.contains('+') {
                    div()
                        .px(px(7.))
                        .py(px(3.))
                        .rounded(px(6.))
                        .bg(rgba(0xffffff12))
                        .border_1()
                        .border_color(rgb(ui::LINE))
                        .text_size(px(12.))
                        .text_color(rgb(ui::TEXT))
                        .child(*k)
                } else {
                    div().py(px(3.)).text_size(px(13.)).text_color(rgb(ui::TEXT)).child(*k)
                }),
            )
            .child(ui::body(*what).flex_1().min_w(px(0.)))
    }))
}

impl Home {
    pub(super) fn render_help(&mut self, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let repo = super::REPO;
        div().id("help-page").size_full().overflow_y_scroll().p(px(28.)).child(
            ui::appear(
                "help-doc",
                0,
                div()
                    .max_w(px(680.))
                    .mx_auto()
                    .flex()
                    .flex_col()
                    .child(ui::title("Using Deskbridge"))
                    .child(section(
                        "Connect to a computer",
                        steps(&[
                            "Install Tailscale and Deskbridge on both computers, and sign in to Tailscale with the same account.",
                            "On the computer you want to use, keep “Allow remote control” on.",
                            "Here, click Connect next to it. Someone at that computer clicks Allow, or Always allow for a device they trust.",
                        ]),
                    ))
                    .child(section(
                        "In the viewer",
                        keys(&[
                            ("Ctrl + Alt + Shift + M", "Show the controls, or rest the pointer on the bottom edge"),
                            ("Ctrl + Alt + Shift + F", "Fullscreen on and off (also F11)"),
                            ("Ctrl + Alt + Shift + S", "Stats: frame rate, latency, loss, direct or relayed"),
                            ("Drag an edge or a corner", "An edge moves the window, a corner resizes it"),
                        ]),
                    ))
                    .child(section(
                        "For the smoothest picture",
                        points(&[
                            "Connect the computer being shared by cable if you can. Otherwise use 5 GHz Wi-Fi near the router.",
                            "In the stats, Path should say “direct”. A relay adds delay.",
                            "If Lost keeps rising, lower the bitrate in the controls, or try 60 Hz.",
                            "A Mac being viewed pauses AirDrop's radio while you're connected, since it causes most Wi-Fi hiccups.",
                        ]),
                    ))
                    .child(section(
                        "Privacy and safety",
                        ui::body(
                            "Deskbridge only listens on your Tailscale address, so only your tailnet can reach it. Every \
                             connection needs your OK unless you trust the device, and a banner with a Disconnect button \
                             shows while someone is viewing. Deskbridge has no servers: nothing passes through us.",
                        ),
                    ))
                    .child(section(
                        "Something's off?",
                        points(&[
                            "A computer isn't listed or can't be found: is Tailscale on, on both? Is Deskbridge running there?",
                            "Black picture from a Mac: allow Deskbridge under Privacy & Security, Screen & System Audio Recording, then reopen it.",
                            "Keys or clicks do nothing on a Mac: allow Deskbridge under Privacy & Security, Accessibility.",
                            "Windows doesn't let other apps control windows running as administrator, or the sign-in screen.",
                        ]),
                    ))
                    .child(
                        div()
                            .flex()
                            .gap(px(8.))
                            .pt(px(22.))
                            .child(self.control("help-guide", ui::button("help-guide", "Step-by-step guide", true), cx, move |_, _, cx| {
                                cx.open_url(&format!("{repo}/blob/main/docs/GETTING-STARTED.md"))
                            }))
                            .child(self.control("help-web", ui::button("help-web", "Open the website", false), cx, move |_, _, cx| cx.open_url(repo)))
                            .child(self.control("help-issue", ui::button("help-issue", "Report a problem", false), cx, move |_, _, cx| {
                                cx.open_url(&format!("{repo}/issues/new/choose"))
                            })),
                    ),
            ),
        )
    }
}
