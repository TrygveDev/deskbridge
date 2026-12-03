//! The welcome steps: what Deskbridge is, getting Tailscale installed and signed in (done for
//! you where the OS allows, else step by step), your other computers, macOS permissions,
//! and whether this computer can be shared.

use gpui::prelude::FluentBuilder;
use gpui::{Context, FontWeight, IntoElement, ParentElement, StatefulInteractiveElement, Styled, div, px, rgb, rgba};

use super::{Home, Step, os_icon, os_label};
use crate::tailscale::{self, State as Ts};
use crate::ui;

const LINUX_INSTALL: &str = "curl -fsSL https://tailscale.com/install.sh | sh";
const LINUX_UP: &str = "sudo tailscale up --operator=$USER";

impl Home {
    pub(super) fn render_onboarding(&mut self, step: Step, cx: &mut Context<Self>) -> gpui::Div {
        let steps = Step::all();
        let index = steps.iter().position(|s| *s == step).unwrap_or(0);
        let dots = div().flex().gap(px(6.)).children(steps.iter().enumerate().map(|(i, _)| {
            div().h(px(6.)).rounded_full().w(px(if i == index { 22. } else { 6. })).bg(if i <= index {
                rgb(ui::ACCENT)
            } else {
                rgba(0xffffff26)
            })
        }));
        let (content, can_continue, next_label): (gpui::AnyElement, bool, &str) = match step {
            Step::Welcome => (self.step_welcome().into_any_element(), true, "Get started"),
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
                .child(ui::slide_in(id, div().flex().flex_col().child(content)))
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
                                    d.child(ui::button("back", "Back", false).on_click(cx.listener(|this, _, _, cx| this.prev_step(cx))))
                                })
                                .when(step == Step::Tailscale && !can_continue, |d| {
                                    d.child(ui::button("skip", "Skip for now", false).on_click(cx.listener(|this, _, _, cx| this.next_step(cx))))
                                })
                                .child(
                                    ui::button("next", next_label, true)
                                        .when(!can_continue, |d| d.opacity(0.35))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if can_continue {
                                                this.next_step(cx)
                                            }
                                        })),
                                ),
                        ),
                ),
        )
    }

    fn step_welcome(&self) -> gpui::Div {
        let feature = |i: u64, icon: &'static str, title: &'static str, text: &'static str| {
            ui::appear(
                ("feature", i as usize),
                180 + i * 110,
                div()
                    .flex()
                    .gap(px(12.))
                    .child(ui::tile(icon, ui::ACCENT))
                    .child(div().flex().flex_col().flex_1().min_w(px(0.)).child(ui::subtitle(title)).child(ui::body(text))),
            )
        };
        div()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(14.))
            .child(ui::pop("logo", ui::logo(104.)))
            .child(ui::title("Welcome to Deskbridge"))
            .child(
                ui::body(
                    "Use your other computers from this one: their screen, with your keyboard, mouse and sound, \
                     and copy and paste between them. Mac, Windows and Linux, any way round.",
                )
                .text_center(),
            )
            .child(
                ui::card()
                    .w_full()
                    .gap(px(14.))
                    .child(feature(0, "lock", "Private by design", "Computers connect over Tailscale, your own encrypted network. Nothing goes through our servers; there aren't any."))
                    .child(feature(1, "shield", "You decide who's in", "Nobody can see or control this computer unless you allow it, each time, or trust their device."))
                    .child(feature(2, "cast", "Fast", "Hardware video, a direct connection, and your own pointer: built to feel like the other computer is right here.")),
            )
    }

    fn step_tailscale(&self, cx: &mut Context<Self>) -> gpui::Div {
        let installing = self.installing.is_some();
        let status: gpui::AnyElement = match &self.ts {
            Ts::Running(s) => div()
                .flex()
                .items_center()
                .gap(px(12.))
                .child(ui::pop("ts-ok", ui::tile("check", ui::GREEN)))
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
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(ui::pulse_dot("ts-live", ui::AMBER))
                        .child(div().text_size(px(12.)).text_color(rgb(ui::MUTED)).child("Watching for Tailscale: this page moves on by itself once it's connected.")),
                )
            })
    }

    /// What to do next about Tailscale, for this OS.
    fn tailscale_actions(&self, cx: &mut Context<Self>) -> Option<gpui::Div> {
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
                    .child(row().child(ui::button("ts-dl", "Other ways to install", false).on_click(cx.listener(|_, _, _, cx| cx.open_url(tailscale::download_url()))))),
            ),
            Ts::NotInstalled => {
                let mut r = row();
                if cfg!(target_os = "macos") {
                    r = r
                        .child(ui::button("ts-store", "Get it from the App Store", true).on_click(cx.listener(|_, _, _, cx| cx.open_url(tailscale::APP_STORE))))
                        .child(ui::button("ts-dl", "Download", false).on_click(cx.listener(|_, _, _, cx| cx.open_url(tailscale::download_url()))));
                } else if self.installing.is_none() {
                    r = r
                        .child(ui::button("ts-install", "Install Tailscale", true).on_click(cx.listener(|this, _, _, cx| this.install_tailscale(cx))))
                        .child(ui::button("ts-dl", "Download instead", false).on_click(cx.listener(|_, _, _, cx| cx.open_url(tailscale::download_url()))));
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
            Ts::Stopped => Some(row().child(ui::button("ts-open", "Open Tailscale", true).on_click(cx.listener(|_, _, _, _| tailscale::open_app())))),
            Ts::NeedsLogin { .. } if cfg!(target_os = "linux") => Some(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(ui::body("Sign in from a terminal (this also lets Deskbridge manage Tailscale without sudo):"))
                    .child(self.copyable("cmd-up", LINUX_UP, cx)),
            ),
            Ts::NeedsLogin { .. } => Some(row().child(ui::button("ts-login", "Sign in", true).on_click(cx.listener(|this, _, _, cx| this.sign_in(cx))))),
        }
    }

    fn copyable(&self, id: &'static str, text: &'static str, cx: &mut Context<Self>) -> gpui::Div {
        div().flex().gap(px(8.)).child(ui::command(text).flex_1()).child(
            ui::button(id, "Copy", false).on_click(cx.listener(move |this, _, _, cx| this.copy(text, cx))),
        )
    }

    fn step_computers(&self, cx: &mut Context<Self>) -> gpui::Div {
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
                    .child(ui::tile(os_icon(&p.os), if p.online { ui::ACCENT } else { ui::MUTED }))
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
                        .child(ui::tile("link", ui::ACCENT))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .flex_1()
                                .min_w(px(0.))
                                .child(ui::subtitle("Get Deskbridge on another computer"))
                                .child(ui::body("Windows, macOS and Ubuntu, from the releases page.")),
                        )
                        .child(ui::button("copy-link", "Copy link", false).on_click(cx.listener(move |this, _, _, cx| this.copy(&link, cx)))),
                ),
            )
    }

    fn step_permissions(&self, cx: &mut Context<Self>) -> gpui::Div {
        let (screen, access) = self.permissions;
        let row = |id: &'static str, name: &'static str, what: &'static str, ok: bool, url: &'static str| {
            div()
                .flex()
                .items_center()
                .gap(px(12.))
                .child(if ok { ui::pop(id, ui::tile("check", ui::GREEN)).into_any_element() } else { ui::tile("lock", ui::AMBER).into_any_element() })
                .child(div().flex().flex_col().flex_1().min_w(px(0.)).child(ui::subtitle(name)).child(ui::body(what)))
                .when(!ok, |d| {
                    d.child(ui::button(id, "Allow…", true).on_click(cx.listener(move |_, _, _, cx| {
                        #[cfg(target_os = "macos")]
                        crate::host::macos::request_permissions();
                        cx.open_url(url);
                    })))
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

    fn step_sharing(&self, cx: &mut Context<Self>) -> gpui::Div {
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
                            ui::toggle("share-toggle", self.settings.sharing)
                                .on_click(cx.listener(|this, _, _, cx| this.set_sharing(!this.settings.sharing, cx))),
                        ))
                        .child(div().h(px(1.)).bg(rgb(ui::LINE)))
                        .child(ui::setting_row(
                            "Open Deskbridge when I sign in",
                            Some("So this computer can be reached whenever it's on.".into()),
                            ui::toggle("autostart", self.autostart).on_click(cx.listener(|this, _, _, cx| this.set_autostart(!this.autostart, cx))),
                        ))
                        .child(div().h(px(1.)).bg(rgb(ui::LINE)))
                        .child(ui::setting_row(
                            "Let my own devices in without asking",
                            Some("Devices signed in to your Tailscale account. Others are always asked.".into()),
                            ui::toggle("trust-own", self.settings.trust_own_devices)
                                .on_click(cx.listener(|this, _, _, cx| this.set_trust_own(!this.settings.trust_own_devices, cx))),
                        )),
                )
            })
    }
}
