//! The home window: this computer (sharing on or off, who's viewing, trusted devices) on the
//! left, the computers you can connect to on the right, the menu at the top.

use gpui::prelude::FluentBuilder;
use gpui::{
    Context, FontWeight, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement, Styled, div, px, rgb,
    rgba,
};

use super::{Home, Page, Step, os_icon, os_label, this_os};
use crate::host;
use crate::tailscale::{self, Peer, State as Ts};
use crate::ui;

impl Home {
    pub(super) fn render_home(&mut self, cx: &mut Context<Self>) -> gpui::Div {
        div()
            .size_full()
            .flex()
            .gap(px(16.))
            .p(px(16.))
            .child(ui::appear("left", 0, div().w(px(320.)).flex_none().flex().flex_col().gap(px(16.)).child(self.this_computer(cx))))
            .child(div().flex_1().min_w(px(0.)).flex().flex_col().child(self.devices(cx)))
    }

    fn this_computer(&mut self, cx: &mut Context<Self>) -> gpui::Div {
        let name = match &self.ts {
            Ts::Running(s) => s.me.name.clone(),
            _ => tailscale::this_device_name(),
        };
        let viewing = match self.service.as_ref().map(|s| s.state()) {
            Some(host::State::Viewing { name, user }) => Some((name, user)),
            _ => None,
        };
        let (dot, state, live): (u32, String, bool) = match (&self.service, &self.service_error, &self.ts) {
            (_, _, Ts::NotInstalled | Ts::Stopped | Ts::NeedsLogin { .. }) => (ui::AMBER, "Tailscale isn't connected".into(), false),
            (Some(_), _, _) if viewing.is_some() => (ui::ACCENT, format!("{} is viewing", viewing.as_ref().unwrap().0), true),
            (Some(_), _, _) => (ui::GREEN, "Ready for remote control".into(), true),
            (None, Some((e, _)), _) if self.settings.sharing => (ui::RED, e.clone(), false),
            _ => (ui::MUTED, "Remote control is off".into(), false),
        };
        let linux = cfg!(target_os = "linux");
        let mut card = ui::card()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .child(ui::tile(os_icon(this_os()), ui::ACCENT))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .min_w(px(0.))
                            .child(div().text_size(px(11.)).font_weight(FontWeight::SEMIBOLD).text_color(rgb(ui::MUTED)).child("THIS COMPUTER"))
                            .child(ui::subtitle(name)),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(if live { ui::pulse_dot("status-dot", dot).into_any_element() } else { ui::dot(dot).into_any_element() })
                    .child(ui::body(state).flex_1().min_w(px(0.))),
            );
        if !linux {
            card = card
                .child(div().h(px(1.)).bg(rgb(ui::LINE)))
                .child(ui::setting_row(
                    "Allow remote control",
                    Some("You're asked before anyone connects.".into()),
                    ui::toggle("share", self.settings.sharing).on_click(cx.listener(|this, _, _, cx| this.set_sharing(!this.settings.sharing, cx))),
                ))
                .child(ui::setting_row(
                    "Open when I sign in",
                    Some("So this computer is ready whenever you need it.".into()),
                    ui::toggle("autostart", self.autostart).on_click(cx.listener(|this, _, _, cx| this.set_autostart(!this.autostart, cx))),
                ))
                .child(ui::setting_row(
                    "Let my own devices in",
                    Some("Without asking, when signed in to your Tailscale account.".into()),
                    ui::toggle("trust-own", self.settings.trust_own_devices)
                        .on_click(cx.listener(|this, _, _, cx| this.set_trust_own(!this.settings.trust_own_devices, cx))),
                ));
        }
        if viewing.is_some() {
            card = card.child(ui::button("kick", "Disconnect", false).on_click(cx.listener(|this, _, _, cx| this.disconnect_viewer(cx))));
        }
        #[cfg(target_os = "macos")]
        {
            let (screen, access) = self.permissions;
            if self.settings.sharing && !(screen && access) {
                card = card.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(ui::icon("warning", 14.).text_color(rgb(ui::AMBER)))
                        .child(ui::body("macOS permissions are missing.").flex_1())
                        .child(ui::button("fix-perms", "Fix", false).on_click(cx.listener(|this, _, _, cx| this.go(Page::Onboarding(Step::Permissions), cx)))),
                );
            }
        }
        let mut trusted = ui::card()
            .child(ui::subtitle("Trusted devices"))
            .child(ui::body("These connect without asking. Remove one to be asked again."));
        if self.settings.trusted.is_empty() {
            trusted = trusted.child(div().text_size(px(12.)).text_color(rgba(0xffffff59)).child("None yet: choose “Always allow” when one connects."));
        }
        for (i, t) in self.settings.trusted.clone().into_iter().enumerate() {
            let id = t.node_id.clone();
            trusted = trusted.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(ui::icon("shield", 14.).text_color(rgb(ui::GREEN)))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w(px(0.))
                            .child(div().text_size(px(13.)).text_color(rgb(ui::TEXT)).child(t.name.clone()))
                            .when(!t.user.is_empty(), |d| d.child(div().text_size(px(11.)).text_color(rgb(ui::MUTED)).child(t.user.clone()))),
                    )
                    .child(
                        div()
                            .id(("untrust", i))
                            .cursor_pointer()
                            .p(px(5.))
                            .rounded(px(5.))
                            .hover(|s| s.bg(rgba(0xffffff1a)))
                            .child(ui::icon("close", 13.).text_color(rgb(ui::MUTED)))
                            .on_click(cx.listener(move |this, _, _, cx| this.untrust(id.clone(), cx))),
                    ),
            );
        }
        div().flex().flex_col().gap(px(16.)).child(card).when(!linux, |d| d.child(trusted))
    }

    fn devices(&mut self, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let mut list = div().id("devices").flex().flex_col().gap(px(8.)).overflow_y_scroll().flex_1().pr(px(2.));
        let header = div()
            .flex()
            .items_center()
            .gap(px(12.))
            .pb(px(10.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w(px(0.))
                    .child(ui::title("Connect to a computer").text_size(px(19.)))
                    .child(ui::body("Your computers on Tailscale. Deskbridge has to be running on the other one.")),
            );
        let (peers, me) = match &self.ts {
            Ts::Running(s) => (s.peers.clone(), s.user.clone()),
            _ => (Vec::new(), String::new()),
        };
        if !matches!(self.ts, Ts::Running(_)) {
            list = list.child(
                ui::card()
                    .child(ui::subtitle("Tailscale isn't connected"))
                    .child(ui::body("Deskbridge finds your computers through Tailscale."))
                    .child(div().flex().child(ui::button("setup-ts", "Set up Tailscale", true).on_click(cx.listener(|this, _, _, cx| this.go(Page::Onboarding(Step::Tailscale), cx))))),
            );
        } else if peers.iter().all(|p| !p.is_computer()) {
            list = list.child(
                ui::card()
                    .child(ui::subtitle("No other computers yet"))
                    .child(ui::body("Install Tailscale and Deskbridge on another computer and sign in with the same account. It shows up here."))
                    .child(div().flex().child(ui::button("how", "Show me how", false).on_click(cx.listener(|this, _, _, cx| this.go(Page::Onboarding(Step::Computers), cx))))),
            );
        }
        let computers: Vec<Peer> = peers.into_iter().filter(|p| p.is_computer()).collect();
        for (i, p) in computers.into_iter().enumerate() {
            let host = p.host();
            let name = p.name.clone();
            let online = p.online;
            let mut detail = os_label(&p.os);
            if !p.user.is_empty() && p.user != me {
                detail.push_str(&format!(" · shared by {}", p.user));
            }
            if online && !p.direct && !p.relay.is_empty() {
                detail.push_str(" · via relay");
            }
            let row = div()
                .id(("device", i))
                .flex()
                .items_center()
                .gap(px(12.))
                .p(px(12.))
                .rounded(px(10.))
                .bg(rgb(ui::CARD))
                .border_1()
                .border_color(rgb(ui::LINE))
                .when(online, |d| d.hover(|s| s.border_color(rgb(0x3a4252)).bg(rgb(0x1c2028))))
                .when(!online, |d| d.opacity(0.5))
                .child(ui::tile(os_icon(&p.os), if online { ui::ACCENT } else { ui::MUTED }))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w(px(0.))
                        .child(div().text_size(px(14.)).font_weight(FontWeight::MEDIUM).text_color(rgb(ui::TEXT)).child(p.name.clone()))
                        .child(div().text_size(px(12.)).text_color(rgb(ui::MUTED)).child(detail)),
                )
                .child(ui::badge(if online { "Online" } else { "Offline" }, if online { ui::GREEN } else { ui::MUTED }))
                .when(online, |d| {
                    let (host, name) = (host.clone(), name.clone());
                    d.child(ui::button(("connect", i), "Connect", true).on_click(cx.listener(move |this, _, _, cx| this.connect(host.clone(), name.clone(), cx))))
                });
            list = list.child(ui::appear(("device-in", i), i as u64 * 60, row));
        }
        div().id("devices-col").flex().flex_col().flex_1().min_h(px(0.)).child(header).child(list)
    }

    pub(super) fn render_about(&self, cx: &mut Context<Self>) -> gpui::Div {
        let repo = super::REPO;
        div().size_full().flex().flex_col().items_center().justify_center().gap(px(12.)).child(ui::pop("about-logo", ui::logo(92.))).child(
            ui::appear(
                "about-text",
                120,
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(10.))
                    .child(ui::title("Deskbridge"))
                    .child(ui::body(format!("Version {}", env!("CARGO_PKG_VERSION"))))
                    .child(ui::body("Use your other computers from this one, over Tailscale.").text_center())
                    .child(
                        div()
                            .flex()
                            .gap(px(8.))
                            .child(ui::button("about-site", "Website", false).on_click(cx.listener(move |_, _, _, cx| cx.open_url(repo))))
                            .child(ui::button("about-updates", "Check for updates", false).on_click(cx.listener(move |_, _, _, cx| {
                                cx.open_url(&format!("{repo}/releases/latest"))
                            })))
                            .child(ui::button("about-back", "Back", true).on_click(cx.listener(|this, _, _, cx| this.go(Page::Home, cx)))),
                    )
                    .child(div().text_size(px(11.)).text_color(rgba(0xffffff4d)).child("MIT licensed · Not affiliated with Tailscale Inc.")),
            ),
        )
    }

    pub(super) fn top_bar(&self, cx: &mut Context<Self>) -> gpui::Div {
        let account = match &self.ts {
            Ts::Running(s) => s.user.clone(),
            _ => "Tailscale not connected".into(),
        };
        let back = !matches!(self.page, Page::Home);
        div()
            .h(px(52.))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(10.))
            .px(px(16.))
            .border_b_1()
            .border_color(rgb(ui::LINE))
            .when(back, |d| d.child(ui::icon_button("back-home", "chevron-left").on_click(cx.listener(|this, _, _, cx| this.go(Page::Home, cx)))))
            .child(ui::logo(24.))
            .child(div().text_size(px(15.)).font_weight(FontWeight::SEMIBOLD).text_color(rgb(ui::TEXT)).child("Deskbridge"))
            .child(div().flex_1())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .px(px(10.))
                    .py(px(5.))
                    .rounded(px(7.))
                    .bg(rgba(0xffffff0a))
                    .child(ui::icon("user", 13.).text_color(rgb(ui::MUTED)))
                    .child(div().text_size(px(12.)).text_color(rgb(ui::MUTED)).child(account)),
            )
            .child(ui::icon_button("help-button", "info").on_click(cx.listener(|this, _, _, cx| this.go(Page::Help, cx))))
            .child(
                div()
                    .id("menu")
                    .relative()
                    .child(ui::icon_button("menu-button", "menu").on_click(cx.listener(|this, _, _, cx| {
                        this.menu_open = !this.menu_open;
                        cx.notify();
                    })))
                    .when(self.menu_open, |d| {
                        d.child(ui::appear(
                            "menu-panel",
                            0,
                            div()
                                .absolute()
                                .top(px(38.))
                                .right_0()
                                .w(px(230.))
                                .p(px(4.))
                                .rounded(px(10.))
                                .bg(rgb(0x1d2027))
                                .border_1()
                                .border_color(rgb(ui::LINE))
                                .flex()
                                .flex_col()
                                .child(menu_row("m-help", "info", "Help & shortcuts").on_click(cx.listener(|this, _, _, cx| this.go(Page::Help, cx))))
                                .child(menu_row("m-ts", "link", "Tailscale setup").on_click(cx.listener(|this, _, _, cx| this.go(Page::Onboarding(Step::Tailscale), cx))))
                                .child(menu_row("m-welcome", "refresh", "Show the welcome again").on_click(cx.listener(|this, _, _, cx| this.go(Page::Onboarding(Step::Welcome), cx))))
                                .child(menu_row("m-about", "info", "About Deskbridge").on_click(cx.listener(|this, _, _, cx| this.go(Page::About, cx))))
                                .child(div().h(px(1.)).my(px(4.)).bg(rgb(ui::LINE)))
                                .child(menu_row("m-quit", "power", "Quit Deskbridge").on_click(cx.listener(|_, _, _, cx| cx.quit()))),
                        ))
                    }),
            )
    }
}

fn menu_row(id: &'static str, icon: &'static str, text: &'static str) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .gap(px(9.))
        .px(px(10.))
        .py(px(7.))
        .rounded(px(6.))
        .cursor_pointer()
        .text_size(px(13.))
        .text_color(rgb(ui::TEXT))
        .hover(|s| s.bg(rgba(0xffffff14)))
        .child(ui::icon(icon, 14.).text_color(rgb(ui::MUTED)))
        .child(text)
}
