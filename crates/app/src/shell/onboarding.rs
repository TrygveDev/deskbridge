//! The welcome steps: what Deskbridge is, getting Tailscale installed and signed in (done for
//! you where the OS allows, else step by step), your other computers, macOS permissions,
//! and whether this computer can be shared.

use gpui::prelude::FluentBuilder;
use gpui::{Context, FontWeight, IntoElement, ParentElement, Styled, div, px, rgb, rgba};

use super::{Home, Step, os_icon, os_label};
use crate::tailscale::{self, State as Ts};
use crate::tailscale_setup::Progress;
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
        let progress = self.ts_installer.progress();
        let waiting_login = self.signing_in.is_some() && matches!(self.ts, Ts::NeedsLogin { .. });
        // Where things stand, in one line, with a mark that says whether it's done.
        let (done, headline, detail): (bool, String, String) = match (&self.ts, &progress) {
            (Ts::Running(s), _) => (
                true,
                format!("Connected as {}", if s.user.is_empty() { &s.me.name } else { &s.user }),
                format!("This computer is \"{}\" on {}.", s.me.name, if s.tailnet.is_empty() { "your tailnet" } else { &s.tailnet }),
            ),
            (Ts::NotInstalled, Progress::Downloading { done, total }) => (
                false,
                "Downloading Tailscale…".into(),
                if *total > 0 { format!("{} of {} MB", done / 1_000_000, total / 1_000_000) } else { "From tailscale.com".into() },
            ),
            (Ts::NotInstalled, Progress::Installing) => (false, "Installing Tailscale…".into(), installing_hint().into()),
            (Ts::NotInstalled, Progress::Done) if cfg!(target_os = "macos") => {
                (false, "Finish in the installer window".into(), "Then come back here. This page moves on by itself.".into())
            }
            (Ts::NotInstalled, Progress::Done) => (false, "Almost there…".into(), "Waiting for Tailscale to start.".into()),
            (Ts::NotInstalled, _) => (false, "Tailscale isn't on this computer yet".into(), "It's free for personal use.".into()),
            (Ts::Stopped, _) => (false, "Tailscale is installed, but not running".into(), "Open it, and Deskbridge takes it from there.".into()),
            (Ts::NeedsLogin { .. }, _) if waiting_login => (
                false,
                "Finish signing in, in your browser".into(),
                "Pick Google, Microsoft, Apple or GitHub. This page moves on by itself.".into(),
            ),
            (Ts::NeedsLogin { .. }, _) => (false, "Sign in to Tailscale".into(), "Use the same account on every computer you want to use together.".into()),
        };
        let busy = matches!(progress, Progress::Downloading { .. } | Progress::Installing) || waiting_login;
        let mark = if done {
            ui::tile("check", ui::GREEN).into_any_element()
        } else if busy {
            div().size(px(36.)).flex().flex_none().items_center().justify_center().rounded(px(9.)).bg(rgba(0xffffff0f)).child(ui::spinner("ts-wait", 18., ui::MUTED)).into_any_element()
        } else {
            ui::tile("link", ui::MUTED).into_any_element()
        };
        let status = div()
            .flex()
            .items_center()
            .gap(px(12.))
            .child(mark)
            .child(div().flex().flex_col().flex_1().min_w(px(0.)).child(ui::subtitle(headline)).child(ui::body(detail)));
        let bar = match progress {
            Progress::Downloading { done, total } if total > 0 => Some(
                div().h(px(4.)).w_full().rounded_full().bg(rgba(0xffffff1a)).child(
                    div().h_full().rounded_full().bg(rgb(ui::ACCENT)).w(gpui::relative((done as f32 / total as f32).clamp(0.0, 1.0))),
                ),
            ),
            _ => None,
        };
        let failed = match &progress {
            Progress::Failed(e) if !matches!(self.ts, Ts::Running(_)) => Some(ui::body(e.clone()).text_color(rgb(ui::AMBER))),
            _ => None,
        };
        let actions = self.tailscale_actions(cx);
        let guide = (!done).then(|| self.tailscale_guide());
        div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(ui::title("Connect your computers"))
            .child(ui::body(
                "Deskbridge uses Tailscale, a free app that links your own computers privately, wherever they are. \
                 You set it up once on each computer. Only your devices can reach each other.",
            ))
            .child(ui::card().gap(px(14.)).child(status).children(bar).children(failed).children(actions))
            .children(guide)
    }

    /// The whole way through, numbered, so nothing comes as a surprise.
    fn tailscale_guide(&self) -> gpui::Div {
        let mut steps: Vec<String> = Vec::new();
        let one_click = crate::tailscale_setup::can_install();
        match &self.ts {
            Ts::NotInstalled if one_click => {
                steps.push(format!("Click Install Tailscale. {}", crate::tailscale_setup::how()));
            }
            Ts::NotInstalled if cfg!(target_os = "linux") => steps.push("Run the two commands above in a terminal.".into()),
            Ts::NotInstalled => steps.push("Download Tailscale, open the file you get, and follow its steps.".into()),
            Ts::Stopped if cfg!(target_os = "linux") => steps.push("Click Start Tailscale, and enter your password when asked.".into()),
            Ts::Stopped => steps.push("Click Open Tailscale.".into()),
            _ => {}
        }
        if cfg!(target_os = "macos") && matches!(self.ts, Ts::NotInstalled | Ts::Stopped) {
            steps.push("When the Mac asks to allow a VPN configuration or a system extension, click Allow. That's Tailscale's private network.".into());
        }
        steps.push(
            "Your browser opens Tailscale's sign-in. Sign in with Google, Microsoft, Apple or GitHub. No Tailscale account yet? \
             Signing in makes one, free."
                .into(),
        );
        steps.push("Come back here. This page notices by itself and moves on.".into());
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .px(px(4.))
            .child(div().text_size(px(12.)).font_weight(FontWeight::MEDIUM).text_color(rgb(ui::MUTED)).child("What happens"))
            .children(steps.into_iter().enumerate().map(|(i, t)| {
                div()
                    .flex()
                    .gap(px(8.))
                    .child(div().w(px(16.)).flex_none().text_size(px(13.)).text_color(rgb(ui::MUTED)).child(format!("{}.", i + 1)))
                    .child(ui::body(t).flex_1().min_w(px(0.)))
            }))
    }

    /// What to do next about Tailscale, for this OS.
    fn tailscale_actions(&mut self, cx: &mut Context<Self>) -> Option<gpui::Div> {
        let row = || div().flex().flex_wrap().gap(px(8.));
        let busy = self.ts_installer.busy();
        let one_click = crate::tailscale_setup::can_install();
        match &self.ts {
            Ts::Running(_) => None,
            Ts::NotInstalled if busy => None,
            Ts::NotInstalled if cfg!(target_os = "linux") && !one_click => Some(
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
                let again = matches!(self.ts_installer.progress(), Progress::Failed(_));
                let mut r = row().child(self.control("ts-install", ui::button("ts-install", if again { "Try again" } else { "Install Tailscale" }, true), cx, |this, _, cx| this.install_tailscale(cx)));
                if cfg!(target_os = "macos") {
                    r = r.child(self.control("ts-store", ui::button("ts-store", "Use the App Store instead", false), cx, |_, _, cx| cx.open_url(tailscale::APP_STORE)));
                } else {
                    r = r.child(self.control("ts-dl", ui::button("ts-dl", "Download it myself", false), cx, |_, _, cx| cx.open_url(tailscale::download_url())));
                }
                Some(r)
            }
            Ts::Stopped if cfg!(target_os = "linux") && !tailscale::can_sign_in() => Some(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(ui::body("Start its service:"))
                    .child(self.copyable("cmd-start", "sudo systemctl enable --now tailscaled", cx)),
            ),
            Ts::Stopped => {
                let label = if cfg!(target_os = "linux") { "Start Tailscale" } else { "Open Tailscale" };
                Some(row().child(self.control("ts-open", ui::button("ts-open", label, true), cx, |this, _, _| {
                    tailscale::open_app();
                    // Once it's running, sign in without another click.
                    this.after_install = super::AfterInstall::SignIn;
                })))
            }
            Ts::NeedsLogin { .. } if cfg!(target_os = "linux") && !tailscale::can_sign_in() => Some(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(ui::body("Sign in from a terminal (this also lets Deskbridge manage Tailscale without sudo):"))
                    .child(self.copyable("cmd-up", LINUX_UP, cx)),
            ),
            Ts::NeedsLogin { .. } => {
                let label = if self.signing_in.is_some() { "Open the sign-in page again" } else { "Sign in" };
                let primary = self.signing_in.is_none();
                Some(row().child(self.control("ts-login", ui::button("ts-login", label, primary), cx, |this, _, cx| this.sign_in(cx))))
            }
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
        for (i, p) in computers.iter().take(3).enumerate() {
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
        // A few are enough to show it works; the home page lists them all.
        if computers.len() > 3 {
            list = list.child(ui::body(format!("and {} more", computers.len() - 3)).pl(px(46.)));
        }
        let link = format!("{}/releases/latest", super::REPO);
        let account = match &self.ts {
            Ts::Running(s) => s.user.clone(),
            _ => String::new(),
        };
        let same = if account.is_empty() { "the same account".to_string() } else { format!("the same account ({account})") };
        // A message to yourself with the link, opened in your mail app: then just click it there.
        let mail = format!(
            "mailto:{}?subject={}&body={}",
            percent(&account),
            percent("Deskbridge for my other computer"),
            percent(&format!(
                "Open this on the other computer to download Deskbridge:\n{link}\n\nThen install it, open it, and sign in to Tailscale with {same}."
            ))
        );
        div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(ui::title("Your other computers"))
            .child(ui::body("Every computer you want to use together needs Tailscale and Deskbridge. They show up here as soon as they're set up."))
            .child(ui::card().child(list))
            .child(
                ui::card()
                    .gap(px(12.))
                    .child(ui::subtitle("Set up another computer"))
                    .child(
                        div().flex().flex_col().gap(px(6.)).children(
                            [
                                "On the other computer, open the download link. Email it to yourself, or copy it.".to_string(),
                                "Download Deskbridge for that computer, install it and open it.".to_string(),
                                format!("Follow the same steps there, and sign in to Tailscale with {same}."),
                            ]
                            .into_iter()
                            .enumerate()
                            .map(|(i, t)| {
                                div()
                                    .flex()
                                    .gap(px(8.))
                                    .child(div().w(px(16.)).flex_none().text_size(px(13.)).text_color(rgb(ui::MUTED)).child(format!("{}.", i + 1)))
                                    .child(ui::body(t).flex_1().min_w(px(0.)))
                            }),
                        ),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(8.))
                            .child(self.control("mail-link", ui::button("mail-link", "Email me the link", false), cx, move |_, _, cx| cx.open_url(&mail)))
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

/// While Tailscale's installer runs: what you might be asked.
fn installing_hint() -> &'static str {
    if cfg!(windows) {
        "If Windows asks whether to allow changes, click Yes."
    } else if cfg!(target_os = "macos") {
        "Follow the installer window: Continue, Install, then your Mac's password."
    } else {
        "Enter your password when your computer asks."
    }
}

/// For a mailto: link.
fn percent(text: &str) -> String {
    text.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'@' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}
