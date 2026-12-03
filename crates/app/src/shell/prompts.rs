//! The windows that come up on their own: the question when someone wants to connect (on
//! top of everything, with a countdown), and the banner while someone is viewing.

use std::time::{Duration, Instant};

use gpui::{
    App, AppContext, Bounds, Context, FocusHandle, InteractiveElement, KeyDownEvent, IntoElement, ParentElement, Render, StatefulInteractiveElement,
    Styled, TitlebarOptions,
    WeakEntity, Window, WindowBackgroundAppearance, WindowBounds, WindowHandle, WindowKind, WindowOptions, div, point, px,
    rgb, rgba, size,
};
use proto::Os;

use super::{Home, os_label};
use crate::host::{Decision, Request};
use crate::tailscale;
use crate::ui;

/// How long the question waits (the host turns the viewer away after this).
const ANSWER_WITHIN: Duration = Duration::from_secs(60);

pub(super) struct Approval {
    req: Request,
    home: WeakEntity<Home>,
    /// Keyboard focus: the window's, and the three answers (Deny first: the safe default).
    root: FocusHandle,
    keys: [FocusHandle; 3],
}

impl Approval {
    fn answer(&mut self, d: Decision, cx: &mut Context<Self>) {
        let id = self.req.id;
        let _ = self.home.update(cx, |home, cx| home.decide(id, d, cx));
    }

    /// An answer button: click it, or Tab to it and press Enter or Space.
    fn answer_button(&self, i: usize, label: &'static str, primary: bool, d: Decision, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        ui::button(("answer", i), label, primary)
            .track_focus(&self.keys[i])
            .focus(|s| s.border_color(rgb(ui::FOCUS)))
            .on_click(cx.listener(move |this, _, _, cx| this.answer(d, cx)))
            .on_key_down(cx.listener(move |this, e: &KeyDownEvent, _, cx| {
                if matches!(e.keystroke.key.as_str(), "enter" | "space") {
                    this.answer(d, cx);
                    cx.stop_propagation();
                }
            }))
    }
}

impl Render for Approval {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let who = &self.req.who;
        let name = if who.name.is_empty() { self.req.name.clone() } else { who.name.clone() };
        let owner = if who.user.is_empty() { String::new() } else { format!(" ({})", who.user) };
        let os = if who.os.is_empty() { self.req.os.name().to_string() } else { os_label(&who.os) };
        let left = ANSWER_WITHIN.saturating_sub(self.req.at.elapsed());
        // Keep the countdown moving.
        window.request_animation_frame();
        let progress = left.as_secs_f32() / ANSWER_WITHIN.as_secs_f32();
        div()
            .id("approval")
            .track_focus(&self.root)
            // Tab moves between the answers; Escape is "Deny".
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| match e.keystroke.key.as_str() {
                "tab" if e.keystroke.modifiers.shift => window.focus_prev(),
                "tab" => window.focus_next(),
                "escape" => this.answer(Decision::Deny, cx),
                _ => {}
            }))
            .size_full()
            .flex()
            .flex_col()
            .gap(px(14.))
            .p(px(20.))
            .bg(rgb(ui::PAGE))
            .text_color(rgb(ui::TEXT))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .child(ui::tile("shield", ui::AMBER))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w(px(0.))
                            .child(ui::subtitle("Allow remote control?"))
                            .child(ui::body(format!("{name} · {os}"))),
                    ),
            )
            .child(
                ui::body(format!(
                    "{name}{owner} wants to see this screen and use its keyboard and mouse. Only allow devices you recognise."
                ))
                .flex_none(),
            )
            .child(
                div()
                    .h(px(3.))
                    .w_full()
                    .rounded_full()
                    .bg(rgba(0xffffff14))
                    .child(div().h_full().rounded_full().bg(rgb(ui::AMBER)).w(gpui::relative(progress.clamp(0.0, 1.0)))),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(div().flex_1().text_size(px(11.)).text_color(rgb(ui::MUTED)).child(format!("Denied in {} s", left.as_secs())))
                    .child(self.answer_button(0, "Deny", false, Decision::Deny, cx))
                    .child(self.answer_button(1, "Always allow", false, Decision::AlwaysAllow, cx))
                    .child(self.answer_button(2, "Allow", true, Decision::AllowOnce, cx)),
            )
    }
}

pub(super) fn open_approval(req: Request, home: WeakEntity<Home>, cx: &mut App) -> Option<WindowHandle<Approval>> {
    let bounds = Bounds::centered(None, size(px(460.), px(224.)), cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(TitlebarOptions { title: Some("Deskbridge".into()), appears_transparent: false, traffic_light_position: None }),
        kind: WindowKind::PopUp,
        focus: true,
        is_resizable: false,
        is_minimizable: false,
        window_background: WindowBackgroundAppearance::Opaque,
        app_id: Some("deskbridge".into()),
        ..Default::default()
    };
    let h = cx
        .open_window(options, |window, cx| {
            cx.new(|cx| {
                let keys = [cx.focus_handle().tab_stop(true), cx.focus_handle().tab_stop(true), cx.focus_handle().tab_stop(true)];
                window.focus(&keys[0]);
                Approval { req, home, root: cx.focus_handle(), keys }
            })
        })
        .ok()?;
    let _ = h.update(cx, |_, w, _| w.activate_window());
    Some(h)
}

/// A made-up question, for screenshots (`DESKBRIDGE_DEMO=prompt`).
pub(super) fn demo_request() -> Request {
    static AT: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    Request {
        id: 0,
        addr: "100.64.0.2:50000".parse().unwrap(),
        name: "Studio Mac".into(),
        who: tailscale::Whois {
            node_id: "demo".into(),
            name: "Studio Mac".into(),
            os: "macOS".into(),
            user: "you@example.com".into(),
            user_name: "You".into(),
        },
        os: Os::MacOs,
        at: *AT.get_or_init(Instant::now),
    }
}

pub(super) struct Banner {
    name: String,
    user: String,
    home: WeakEntity<Home>,
}

impl Render for Banner {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let who = if self.user.is_empty() { self.name.clone() } else { format!("{} ({})", self.name, self.user) };
        // It drops in from the top edge of the screen, where it lives.
        ui::drop_in("banner-in", div()
            .size_full()
            .flex()
            .items_center()
            .gap(px(10.))
            .px(px(14.))
            .bg(rgb(0x1d2027))
            .border_1()
            .border_color(rgb(0x343a46))
            .child(ui::dot(ui::RED))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .text_size(px(13.))
                    .text_color(rgb(ui::TEXT))
                    .truncate()
                    .child(format!("{who} is viewing this computer")),
            )
            .child(ui::button("banner-stop", "Disconnect", true).on_click(cx.listener(|this, _, _, cx| {
                let _ = this.home.update(cx, |home, cx| home.disconnect_viewer(cx));
            }))))

    }
}

pub(super) fn open_banner(name: String, user: String, home: WeakEntity<Home>, cx: &mut App) -> Option<WindowHandle<Banner>> {
    let display = cx.primary_display()?;
    let area = display.bounds();
    let w = px(560.);
    let origin = point(area.origin.x + (area.size.width - w) / 2., area.origin.y + px(12.));
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds { origin, size: size(w, px(50.)) })),
        titlebar: None,
        kind: WindowKind::PopUp,
        focus: false,
        is_resizable: false,
        is_minimizable: false,
        window_background: WindowBackgroundAppearance::Opaque,
        app_id: Some("deskbridge".into()),
        ..Default::default()
    };
    cx.open_window(options, |_, cx| cx.new(|_| Banner { name, user, home })).ok()
}
