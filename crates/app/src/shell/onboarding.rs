//! The welcome steps: what Deskbridge is, getting Tailscale installed and signed in (done for
//! you where the OS allows, else step by step), your other computers, macOS permissions,
//! and whether this computer can be shared.

use gpui::prelude::FluentBuilder;
use gpui::{Context, FontWeight, IntoElement, ParentElement, Styled, div, px, rgb, rgba};

use super::{Home, Step, os_icon, os_label};
use crate::tailscale::{self, State as Ts};
use crate::ui;

const LINUX_INSTALL: &str = "curl -fsSL https://tailscale.com/install.sh | sh";
const LINUX_UP: &str = "sudo tailscale up --operator=$USER";

impl Home {
    /// Enter on a welcome step: on, if this step is done.
    pub(super) fn continue_step(&mut self, cx: &mut Context<Self>) {
        let done = !matches!(self.page, super::Page::Onboarding(Step::Tailscale)) || matches!(self.ts, Ts::Running(_));
        if done {
            self.next_step(cx);
        }
    }

    pub(super) fn render_onboarding(&mut self, step: Step, cx: &mut Context<Self>) -> gpui::Div {
        let steps = Step::all();
        let index = steps.iter().position(|s| *s == step).unwrap_or(0);
        let dots = div().flex().gap(px(6.)).children(steps.iter().enumerate().map(|(i, _)| {
            div().h(px(6.)).rounded_full().w(px(if i == index { 22. } else { 6. })).bg(if i <= index {
                rgb(ui::TEXT)
            } else {
                rgba(0xffffff26)
            })
        }));
        let (content, can_continue, next_label): (gpui::AnyElement, bool, &str) = match step {
            Step::Welcome => (self.step_welcome().into_any_element(), true, "Set up this computer"),
            Step::Tailscale => (self.step_tailscale(cx).into_any_element(), matches!(self.ts, Ts::Running(_)), "Continue"),
            Step::Computers => (self.step_computers(cx).into_any_element(), true, "Continue"),
            Step::Permissions => (self.step_permissions(cx).into_any_element(), true, "Continue"),
            Step::Sharing => (self.step_sharing(cx).into_any_element(), true, "Finish"),
        };
        let id: &'static str = match step {
            Step::Welcome => "page-welcome",
            Step::Tailscale => "page-tailscale",
            Step::Computers => "page-computers",
            Step::Permissions => "page-permissions",
            Step::Sharing => "page-sharing",
        };
        div().size_full().flex().flex_col().items_center().justify_center().p(px(32.)).child(
            div()
                .w(px(560.))
                .flex()
                .flex_col()
                .gap(px(24.))
                .child(ui::slide_in(id, self.back, div().flex().flex_col().child(content)))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(dots)
                        .child(
                            div()
                                .flex()
                                .gap(px(8.))
                                .when(index > 0, |d| {
                                    d.child(self.control("back", ui::button("back", "Back", false), cx, |this, _, cx| this.prev_step(cx)))
                                })
                                .when(step == Step::Tailscale && !can_continue, |d| {
                                    d.child(self.control("skip", ui::button("skip", "Skip for now", false), cx, |this, _, cx| this.next_step(cx)))
                                })
                                .child(
                                    self.control("next", ui::button("next", next_label, true)
                                        .when(!can_continue, |d| d.opacity(0.35)), cx, move |this, _, cx| {
                                            if can_continue {
                                                this.next_step(cx)
                                            }
                                        }),
                                ),
                        ),
                ),
        )
    }

    fn step_welcome(&self) -> gpui::Div {
        div()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(16.))
            .child(ui::logo(88.))
            .child(ui::title("Use your other computers from this one").text_center())
            .child(
                ui::body(
                    "See another computer's screen in a window here, and use it with this keyboard, mouse and \
                     headset. Copy on one, paste on the other.",
                )
                .text_center(),
            )
            .child(
                div()
                    .mt(px(8.))
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .text_size(px(12.5))
                    .text_color(rgb(ui::MUTED))
                    .text_center()
                    .child("Windows and Mac computers can be shared. Any of them, Linux included, can connect.")
                    .child("It runs over Tailscale, a private network between your own devices. There's no Deskbridge server in between."),
            )
    }

    fn step_tailscale(&mut self, cx: &mut Context<Self>) -> gpui::Div {
        let installing = self.installing.is_some();
        let status: gpui::AnyElement = match &self.ts {
            Ts::Running(s) => div()
                .flex()
                .items_center()
                .gap(px(12.))
                .child(ui::tile("check", ui::GREEN))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w(px(0.))
                        .child(ui::subtitle(format!("Connected as {}", if s.user.is_empty() { &s.me.name } else { &s.user })))
                        .child(ui::body(format!(
                            "This computer is \"{}\" on {}.",
                            s.me.name,
                            if s.tailnet.is_empty() { "your tailnet" } else { &s.tailnet }
                        ))),
                )
                .into_any_element(),
            other => {
                let (headline, detail): (&str, String) = match other {
                    Ts::NotInstalled if installing => ("Installing Tailscale…", "Windows may ask for permission. This takes a minute.".into()),
                    Ts::NotInstalled => ("Install Tailscale", "Free for personal use. Sign in with Google, Microsoft, GitHub or Apple.".into()),
                    Ts::Stopped => ("Start Tailscale", "It's installed but not running.".into()),
                    _ => ("Sign in to Tailscale", "Use the same account on every computer you want to use together.".into()),
                };
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .child(div().size(px(36.)).flex().items_center().justify_center().rounded(px(9.)).bg(rgba(0xf5a52422)).child(ui::spinner("ts-wait", 18., ui::AMBER)))
                    .child(div().flex().flex_col().flex_1().min_w(px(0.)).child(ui::subtitle(headline)).child(ui::body(detail)))
                    .into_any_element()
            }
        };
        let actions = self.tailscale_actions(cx);
        div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(ui::title("Connect your computers"))
            .child(ui::body(
                "Deskbridge runs over Tailscale: a private network between your own devices, encrypted end to end. \
                 Only devices signed in to your tailnet (or ones you share with) can ever reach this computer.",
            ))
            .child(ui::card().gap(px(14.)).child(status).children(actions))
            .when(!matches!(self.ts, Ts::Running(_)), |d| {
                d.child(div().text_size(px(12.)).text_color(rgb(ui::MUTED)).child("This page updates by itself once Tailscale is connected."))
            })
    }

    /// What to do next about Tailscale, for this OS.
    fn tailscale_actions(&mut self, cx: &mut Context<Self>) -> Option<gpui::Div> {
        let row = || div().flex().flex_wrap().gap(px(8.));
        match &self.ts {
            Ts::Running(_) => None,
            Ts::NotInstalled if cfg!(target_os = "linux") => Some(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(ui::body("Run these in a terminal, then come back:"))
                    .child(self.copyable("cmd-install", LINUX_INSTALL, cx))
                    .child(self.copyable("cmd-up", LINUX_UP, cx))
                    .child(row().child(self.control("ts-dl", ui::button("ts-dl", "Other ways to install", false), cx, |_, _, cx| cx.open_url(tailscale::download_url())))),
            ),
            Ts::NotInstalled => {
                let mut r = row();
                if cfg!(target_os = "macos") {
                    r = r
                        .child(self.control("ts-store", ui::button("ts-store", "Get it from the App Store", true), cx, |_, _, cx| cx.open_url(tailscale::APP_STORE)))
                        .child(self.control("ts-dl", ui::button("ts-dl", "Download", false), cx, |_, _, cx| cx.open_url(tailscale::download_url())));
                } else if self.installing.is_none() {
                    r = r
                        .child(self.control("ts-install", ui::button("ts-install", "Install Tailscale", true), cx, |this, _, cx| this.install_tailscale(cx)))
                        .child(self.control("ts-dl", ui::button("ts-dl", "Download instead", false), cx, |_, _, cx| cx.open_url(tailscale::download_url())));
                }
                Some(r)
            }
            Ts::Stopped if cfg!(target_os = "linux") => Some(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(ui::body("Start its service:"))
                    .child(self.copyable("cmd-start", "sudo systemctl enable --now tailscaled", cx)),
            ),
            Ts::Stopped => Some(row().child(self.control("ts-open", ui::button("ts-open", "Open Tailscale", true), cx, |_, _, _| tailscale::open_app()))),
            Ts::NeedsLogin { .. } if cfg!(target_os = "linux") => Some(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(ui::body("Sign in from a terminal (this also lets Deskbridge manage Tailscale without sudo):"))
                    .child(self.copyable("cmd-up", LINUX_UP, cx)),
            ),
            Ts::NeedsLogin { .. } => Some(row().child(self.control("ts-login", ui::button("ts-login", "Sign in", true), cx, |this, _, cx| this.sign_in(cx)))),
        }
    }

    fn copyable(&mut self, id: &'static str, text: &'static str, cx: &mut Context<Self>) -> gpui::Div {
        div().flex().gap(px(8.)).child(ui::command(text).flex_1()).child(
            self.control(id, ui::button(id, "Copy", false), cx, move |this, _, cx| this.copy(text, cx)),
        )
    }

    fn step_computers(&mut self, cx: &mut Context<Self>) -> gpui::Div {
        let computers: Vec<tailscale::Peer> = match &self.ts {
            Ts::Running(s) => s.peers.iter().filter(|p| p.is_computer()).cloned().collect(),
            _ => Vec::new(),
        };
        let mut list = div().flex().flex_col().gap(px(8.));
        if computers.is_empty() {
            list = list.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(ui::spinner("waiting-peers", 16., ui::MUTED))
                    .child(ui::body("No other computers on your tailnet yet. They show up here as soon as they're signed in.")),
            );
        }
        for (i, p) in computers.iter().take(6).enumerate() {
            list = list.child(ui::appear(
                ("peer-in", i),
                i as u64 * 90,
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(ui::tile(os_icon(&p.os), if p.online { ui::TEXT } else { ui::MUTED }))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w(px(0.))
                            .child(div().text_size(px(13.)).font_weight(FontWeight::MEDIUM).child(p.name.clone()))
                            .child(div().text_size(px(12.)).text_color(rgb(ui::MUTED)).child(os_label(&p.os))),
                    )
                    .child(ui::badge(if p.online { "Online" } else { "Offline" }, if p.online { ui::GREEN } else { ui::MUTED })),
            ));
        }
        let link = format!("{}/releases/latest", super::REPO);
        div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(ui::title("Your other computers"))
            .child(ui::body(
                "Install Tailscale and Deskbridge on each computer you want to use, and sign in to Tailscale with \
                 the same account. They appear here by themselves.",
            ))
            .child(ui::card().child(list))
            .child(
                ui::card().child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(12.))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .flex_1()
                                .min_w(px(0.))
                                .child(ui::subtitle("Get Deskbridge on another computer"))
                                .child(ui::body("Windows, macOS and Ubuntu, from the releases page.")),
                        )
                        .child(self.control("copy-link", ui::button("copy-link", "Copy link", false), cx, move |this, _, cx| this.copy(&link, cx))),
                ),
            )
    }

    fn step_permissions(&mut self, cx: &mut Context<Self>) -> gpui::Div {
        let (screen, access) = self.permissions;
        let mut row = |id: &'static str, name: &'static str, what: &'static str, ok: bool, url: &'static str| {
            div()
                .flex()
                .items_center()
                .gap(px(12.))
                .child(if ok { ui::tile("check", ui::GREEN) } else { ui::tile("lock", ui::AMBER) })
                .child(div().flex().flex_col().flex_1().min_w(px(0.)).child(ui::subtitle(name)).child(ui::body(what)))
                .when(!ok, |d| {
                    d.child(self.control(id, ui::button(id, "Allow…", true), cx, move |_, _, cx| {
                        #[cfg(target_os = "macos")]
                        crate::host::macos::request_permissions();
                        cx.open_url(url);
                    }))
                })
        };
        div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(ui::title("Allow sharing this Mac"))
            .child(ui::body(
                "To show this Mac to your other computers and take their keyboard and mouse, macOS needs two \
                 permissions for Deskbridge. Skip this if you only want to use other computers from this Mac.",
            ))
            .child(
                ui::card()
                    .gap(px(14.))
                    .child(row(
                        "perm-screen",
                        "Screen & System Audio Recording",
                        "To send the picture and the sound.",
                        screen,
                        "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture",
                    ))
                    .child(row(
                        "perm-access",
                        "Accessibility",
                        "To move the pointer and type for the computer controlling this one.",
                        access,
                        "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility",
                    )),
            )
            .child(ui::body("In System Settings, switch Deskbridge on in the list. macOS may ask you to reopen Deskbridge after allowing Screen Recording."))
    }

    fn step_sharing(&mut self, cx: &mut Context<Self>) -> gpui::Div {
        let linux = cfg!(target_os = "linux");
        div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(ui::title("Can your other computers use this one?"))
            .child(ui::body(if linux {
                "Sharing a Linux computer comes in a later version. You can already use your other computers from this one."
            } else {
                "With remote control allowed, your other devices can ask to see and control this computer. \
                 You're asked every time, unless you trust the device."
            }))
            .when(!linux, |d| {
                d.child(
                    ui::card()
                        .child(ui::setting_row(
                            "Allow remote control",
                            Some("Others on your tailnet can ask to connect.".into()),
                            self.control("share-toggle", ui::toggle("share-toggle", self.settings.sharing), cx, |this, _, cx| this.set_sharing(!this.settings.sharing, cx)),
                        ))
                        .child(div().h(px(1.)).bg(rgb(ui::LINE)))
                        .child(ui::setting_row(
                            "Open Deskbridge when I sign in",
                            Some("So this computer can be reached whenever it's on.".into()),
                            self.control("autostart", ui::toggle("autostart", self.autostart), cx, |this, _, cx| this.set_autostart(!this.autostart, cx)),
                        ))
                        .child(div().h(px(1.)).bg(rgb(ui::LINE)))
                        .child(ui::setting_row(
                            "Let my own devices in without asking",
                            Some("Devices signed in to your Tailscale account. Others are always asked.".into()),
                            self.control("trust-own", ui::toggle("trust-own", self.settings.trust_own_devices), cx, |this, _, cx| this.set_trust_own(!this.settings.trust_own_devices, cx)),
                        )),
                )
            })
    }
}
