//! The home window: this computer (sharing on or off, who's viewing, trusted devices) on the
//! left, the computers you can connect to on the right, the menu at the top.

use gpui::prelude::FluentBuilder;
use gpui::{
    Context, FontWeight, InteractiveElement, ParentElement, StatefulInteractiveElement, Styled, div, px, rgb,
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
            .child(div().w(px(320.)).flex_none().flex().flex_col().gap(px(16.)).child(self.this_computer(cx)))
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
        let (dot, state): (u32, String) = match (&self.service, &self.service_error, &self.ts) {
            (_, _, Ts::NotInstalled | Ts::Stopped | Ts::NeedsLogin { .. }) => (ui::AMBER, "Tailscale isn't connected".into()),
            (Some(_), _, _) if viewing.is_some() => (ui::RED, format!("{} is viewing this computer", viewing.as_ref().unwrap().0)),
            (Some(_), _, _) => (ui::GREEN, "Ready: your devices can ask to connect".into()),
            (None, _, _) if super::demo() && self.settings.sharing && self.settings.onboarded => {
                (ui::GREEN, "Ready: your devices can ask to connect".into())
            }
            (None, Some((e, _)), _) if self.settings.sharing => (ui::RED, e.clone()),
            (None, None, _) if self.settings.sharing && !self.settings.onboarded => {
                (ui::AMBER, "Finish the welcome steps to start sharing".into())
            }
            (None, None, _) if self.settings.sharing => (ui::AMBER, "Starting…".into()),
            _ => (ui::MUTED, "Remote control is off".into()),
        };
        // Ready, but the firewall would keep others out: not quite ready.
        let walled = matches!(
            self.firewall.lock().unwrap().state,
            Some(crate::firewall::Firewall::Missing | crate::firewall::Firewall::Blocked)
        );
        let (dot, state) =
            if dot == ui::GREEN && walled { (ui::AMBER, "Sharing is on, but the firewall may keep others out".to_string()) } else { (dot, state) };
        let linux = cfg!(target_os = "linux");
        let mut card = ui::card()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .child(ui::tile(os_icon(this_os()), ui::TEXT))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .min_w(px(0.))
                            .child(div().text_size(px(12.)).text_color(rgb(ui::MUTED)).child("This computer"))
                            .child(ui::subtitle(name)),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(ui::dot(dot))
                    .child(ui::body(state).flex_1().min_w(px(0.))),
            )
            .children(self.firewall_notice(cx));
        if !linux {
            card = card
                .child(div().h(px(1.)).bg(rgb(ui::LINE)))
                .child(ui::setting_row(
                    "Allow remote control",
                    Some("You're asked before anyone connects.".into()),
                    self.control("share", ui::toggle("share", self.settings.sharing), cx, |this, _, cx| this.set_sharing(!this.settings.sharing, cx)),
                ))
                .child(ui::setting_row(
                    "Open when I sign in",
                    Some("So this computer is ready whenever you need it.".into()),
                    self.control("autostart", ui::toggle("autostart", self.autostart), cx, |this, _, cx| this.set_autostart(!this.autostart, cx)),
                ))
                .child(ui::setting_row(
                    "Let my own devices in",
                    Some("Without asking, when signed in to your Tailscale account.".into()),
                    self.control("trust-own", ui::toggle("trust-own", self.settings.trust_own_devices), cx, |this, _, cx| this.set_trust_own(!this.settings.trust_own_devices, cx)),
                ));
        }
        if viewing.is_some() {
            card = card.child(self.control("kick", ui::button("kick", "Disconnect", false), cx, |this, _, cx| this.disconnect_viewer(cx)));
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
                        .child(self.control("fix-perms", ui::button("fix-perms", "Fix", false), cx, |this, _, cx| this.go(Page::Onboarding(Step::Permissions), cx))),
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
                        self.control(format!("untrust-{}", i), div()
                            .id(("untrust", i))
                            .cursor_pointer()
                            .p(px(5.))
                            .rounded(px(5.))
                            .hover(|s| s.bg(rgba(0xffffff1a)))
                            .child(ui::icon("close", 13.).text_color(rgb(ui::MUTED))).border_1().border_color(gpui::transparent_black()), cx, move |this, _, cx| this.untrust(id.clone(), cx)),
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
                    .child(div().flex().child(self.control("setup-ts", ui::button("setup-ts", "Set up Tailscale", true), cx, |this, _, cx| this.go(Page::Onboarding(Step::Tailscale), cx)))),
            );
        } else if peers.iter().all(|p| !p.is_computer()) {
            list = list.child(
                ui::card()
                    .child(ui::subtitle("No other computers yet"))
                    .child(ui::body("Install Tailscale and Deskbridge on another computer and sign in with the same account. It shows up here."))
                    .child(div().flex().child(self.control("how", ui::button("how", "Show me how", false), cx, |this, _, cx| this.go(Page::Onboarding(Step::Computers), cx)))),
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
                .child(ui::tile(os_icon(&p.os), if online { ui::TEXT } else { ui::MUTED }))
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
                    d.child(self.control(format!("connect-{}", i), ui::button(("connect", i), "Connect", false), cx, move |this, _, cx| this.connect(host.clone(), name.clone(), cx)))
                });
            list = list.child(ui::appear(("device-in", i), i as u64 * 60, row));
        }
        div().id("devices-col").flex().flex_col().flex_1().min_h(px(0.)).child(header).child(list)
    }

    pub(super) fn render_about(&mut self, cx: &mut Context<Self>) -> gpui::Div {
        let repo = super::REPO;
        div().size_full().flex().flex_col().items_center().justify_center().gap(px(12.)).child(ui::logo(88.)).child(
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
                            .child(self.control("about-site", ui::button("about-site", "Website", false), cx, move |_, _, cx| cx.open_url(repo)))
                            .child(self.control("about-notes", ui::button("about-notes", "Release notes", false), cx, move |_, _, cx| {
                                cx.open_url(&format!("{repo}/releases"))
                            }))
                            .child(self.control("about-back", ui::button("about-back", "Back", false), cx, |this, _, cx| this.go(Page::Home, cx))),
                    )
                    .child(div().pt(px(6.)).child(self.update_section(cx)))
                    .child(div().text_size(px(11.)).text_color(rgba(0xffffff4d)).child("MIT licensed · Not affiliated with Tailscale Inc.")),
            ),
        )
    }

    pub(super) fn top_bar(&mut self, cx: &mut Context<Self>) -> gpui::Div {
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
            .when(back, |d| d.child(self.control("back-home", ui::icon_button("back-home", "chevron-left"), cx, |this, _, cx| this.go(Page::Home, cx))))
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
            .child(self.control("help-button", ui::icon_button("help-button", "info"), cx, |this, _, cx| this.go(Page::Help, cx)))
            .child(
                div()
                    .id("menu")
                    .relative()
                    .child(self.control("menu-button", ui::icon_button("menu-button", "menu"), cx, |this, _, cx| {
                        this.menu_open = !this.menu_open;
                        cx.notify();
                    }))
                    .when(self.menu_open, |d| {
                        d.child(ui::drop_in(
                            "menu-panel",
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
                                .child(self.control("m-help", menu_row("m-help", "info", "Help & shortcuts"), cx, |this, _, cx| this.go(Page::Help, cx)))
                                .child(self.control("m-ts", menu_row("m-ts", "link", "Tailscale setup"), cx, |this, _, cx| this.go(Page::Onboarding(Step::Tailscale), cx)))
                                .child(self.control("m-welcome", menu_row("m-welcome", "refresh", "Show the welcome again"), cx, |this, _, cx| this.go(Page::Onboarding(Step::Welcome), cx)))
                                .child(self.control("m-about", menu_row("m-about", "info", "About Deskbridge"), cx, |this, _, cx| this.go(Page::About, cx)))
                                .child(self.control("m-update", menu_row("m-update", "refresh", "Check for updates"), cx, |this, _, cx| this.open_updates(cx)))
                                .child(div().h(px(1.)).my(px(4.)).bg(rgb(ui::LINE)))
                                .child(self.control("m-quit", menu_row("m-quit", "power", "Quit Deskbridge"), cx, |_, _, cx| cx.quit())),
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

impl Home {
    /// Checks Windows Firewall in the background (Windows, sharing on; not in demo mode).
    pub(super) fn tap_firewall(self) -> Self {
        self.check_firewall();
        self
    }

    fn check_firewall(&self) {
        if std::env::var("DESKBRIDGE_DEMO").as_deref() == Ok("firewall") {
            self.firewall.lock().unwrap().state = Some(crate::firewall::Firewall::Missing);
        }
        if !cfg!(windows) || super::demo() {
            return;
        }
        let fw = self.firewall.clone();
        let watch = self.watch.clone();
        std::thread::spawn(move || {
            let state = crate::firewall::check();
            fw.lock().unwrap().state = state;
            watch.wake();
        });
    }

    fn allow_firewall(&mut self, cx: &mut Context<Self>) {
        {
            let mut fw = self.firewall.lock().unwrap();
            if fw.busy {
                return;
            }
            fw.busy = true;
            fw.error = None;
        }
        let fw = self.firewall.clone();
        let watch = self.watch.clone();
        std::thread::spawn(move || {
            let result = crate::firewall::allow();
            let state = crate::firewall::check();
            let mut f = fw.lock().unwrap();
            f.busy = false;
            f.error = result.err();
            f.state = state;
            drop(f);
            watch.wake();
        });
        cx.notify();
    }

    /// Under the status line: Windows Firewall would keep others out, and the fix.
    fn firewall_notice(&mut self, cx: &mut Context<Self>) -> Option<gpui::Div> {
        use crate::firewall::Firewall;
        use gpui::IntoElement;
        if !self.settings.sharing {
            return None;
        }
        let (state, busy, error) = {
            let f = self.firewall.lock().unwrap();
            (f.state, f.busy, f.error.clone())
        };
        let text = match state {
            Some(Firewall::Missing) => "Windows Firewall may stop your devices from connecting.",
            Some(Firewall::Blocked) => "Windows Firewall is blocking connections to Deskbridge.",
            _ => return None,
        };
        Some(
            div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .p(px(12.))
                .rounded(px(8.))
                .bg(rgba(0xffb0201a))
                .border_1()
                .border_color(rgba(0xffb02040))
                .child(
                    div()
                        .flex()
                        .gap(px(8.))
                        .child(ui::icon("warning", 14.).text_color(rgb(ui::AMBER)).mt(px(2.)))
                        .child(ui::body(text).text_color(rgb(ui::TEXT)).flex_1().min_w(px(0.))),
                )
                .child(ui::body("One rule lets in Deskbridge from Tailscale addresses only. Windows asks for an administrator's OK."))
                .children(error.map(|e| ui::body(e).text_color(rgb(ui::AMBER))))
                .child(div().flex().child(if busy {
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .h(px(34.))
                        .child(ui::spinner("fw-spin", 14., ui::MUTED))
                        .child(ui::body("Waiting for Windows…"))
                        .into_any_element()
                } else {
                    self.control("fw-allow", ui::button("fw-allow", "Allow through firewall", false), cx, |this, _, cx| this.allow_firewall(cx))
                        .into_any_element()
                })),
        )
    }
}
