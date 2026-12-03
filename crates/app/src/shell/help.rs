//! Help: how to connect, the viewer's shortcuts, tips for a smooth picture, and what to do
//! when something's off.

use gpui::{Context, FontWeight, InteractiveElement, ParentElement, StatefulInteractiveElement, Styled, div, px, rgb, rgba};

use super::Home;
use crate::ui;

impl Home {
    pub(super) fn render_help(&self, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let section = |i: u64, icon: &'static str, title: &'static str, body: gpui::Div| {
            ui::appear(
                ("help", i as usize),
                i * 70,
                ui::card().child(div().flex().items_center().gap(px(10.)).child(ui::tile(icon, ui::ACCENT)).child(ui::subtitle(title))).child(body),
            )
        };
        let steps = |items: &[&'static str]| {
            div().flex().flex_col().gap(px(6.)).children(items.iter().enumerate().map(|(n, t)| {
                div()
                    .flex()
                    .gap(px(10.))
                    .child(
                        div()
                            .size(px(20.))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_full()
                            .bg(rgba(0x4f8cff26))
                            .text_size(px(11.))
                            .font_weight(FontWeight::BOLD)
                            .text_color(rgb(ui::ACCENT))
                            .child(format!("{}", n + 1)),
                    )
                    .child(ui::body(*t).flex_1().min_w(px(0.)))
            }))
        };
        let keys = |rows: &[(&'static str, &'static str)]| {
            div().flex().flex_col().gap(px(6.)).children(rows.iter().map(|(k, what)| {
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .child(
                        div()
                            .w(px(170.))
                            .flex_none()
                            .child(
                                div()
                                    .px(px(7.))
                                    .py(px(3.))
                                    .rounded(px(5.))
                                    .bg(rgba(0xffffff12))
                                    .border_1()
                                    .border_color(rgb(ui::LINE))
                                    .text_size(px(12.))
                                    .text_color(rgb(ui::TEXT))
                                    .child(*k),
                            ),
                    )
                    .child(ui::body(*what).flex_1().min_w(px(0.)))
            }))
        };
        let repo = super::REPO;
        div()
            .id("help-page")
            .size_full()
            .overflow_y_scroll()
            .p(px(24.))
            .child(
                div()
                    .max_w(px(720.))
                    .mx_auto()
                    .flex()
                    .flex_col()
                    .gap(px(14.))
                    .child(ui::title("Using Deskbridge"))
                    .child(section(
                        0,
                        "cast",
                        "Connect to a computer",
                        steps(&[
                            "Install Tailscale and Deskbridge on both computers, and sign in to Tailscale with the same account.",
                            "On the computer you want to use, keep “Allow remote control” on.",
                            "Here, click Connect next to it. Someone at that computer clicks Allow (or Always allow for your own devices).",
                        ]),
                    ))
                    .child(section(
                        1,
                        "settings",
                        "In the viewer",
                        keys(&[
                            ("Ctrl + Alt + Shift + M", "Show the controls (or rest the pointer on the bottom edge)"),
                            ("Ctrl + Alt + Shift + F", "Fullscreen on and off (also F11)"),
                            ("Ctrl + Alt + Shift + S", "Stats: frame rate, latency, loss, direct or relay"),
                            ("Edge / corner drag", "Move the window by its edge, resize it by a corner"),
                        ]),
                    ))
                    .child(section(
                        2,
                        "monitor",
                        "For the smoothest picture",
                        steps(&[
                            "Connect the computer being shared by cable if you can. Otherwise use 5 GHz Wi-Fi, close to the router.",
                            "Check the stats: Path should say “direct”. A relay adds delay.",
                            "If Lost keeps rising, lower the bitrate in the controls, or try 60 Hz.",
                            "A Mac being shared pauses AirDrop's radio while you're connected: it's what causes most Wi-Fi hiccups.",
                        ]),
                    ))
                    .child(section(
                        3,
                        "shield",
                        "Privacy and safety",
                        ui::body(
                            "Deskbridge only listens on your Tailscale address, so only your tailnet can reach it. Every \
                             connection needs your OK unless you trust the device, and a banner shows while someone is \
                             viewing, with a Disconnect button. Deskbridge has no servers: nothing goes through us.",
                        ),
                    ))
                    .child(section(
                        4,
                        "warning",
                        "Something's off?",
                        steps(&[
                            "“Can't find” a computer: is Tailscale on, on both? Is Deskbridge running there?",
                            "Black picture from a Mac: allow Deskbridge under Privacy & Security → Screen & System Audio Recording, then reopen it.",
                            "Keys or clicks do nothing on a Mac: allow Deskbridge under Privacy & Security → Accessibility.",
                            "Windows: other apps can't control windows running as administrator, or the sign-in screen.",
                        ]),
                    ))
                    .child(
                        div()
                            .flex()
                            .gap(px(8.))
                            .pt(px(4.))
                            .child(ui::button("help-web", "More on the website", false).on_click(cx.listener(move |_, _, _, cx| cx.open_url(repo))))
                            .child(ui::button("help-issue", "Report a problem", false).on_click(cx.listener(move |_, _, _, cx| {
                                cx.open_url(&format!("{repo}/issues/new/choose"))
                            }))),
                    ),
            )
    }
}
