//! The app's own windows: the welcome steps (Tailscale, permissions), the home window (this
//! computer's sharing, and the computers you can connect to), the "allow?" question when
//! someone connects, and the banner while someone is viewing this computer.

use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures::StreamExt;
use gpui::prelude::FluentBuilder;
use gpui::{
    App, AppContext, Application, Bounds, Context, Entity, FontWeight, InteractiveElement, IntoElement, Menu, MenuItem,
    ParentElement, Render, StatefulInteractiveElement, Styled, TitlebarOptions, WeakEntity, Window,
    WindowBackgroundAppearance, WindowBounds, WindowHandle, WindowKind, WindowOptions, actions, div, point, px, rgb,
    rgba, size,
};
use proto::Os;

use crate::host::{self, Decision, Request, Service};
use crate::settings::Settings;
use crate::tailscale::{self, Peer, State as Ts};
use crate::ui;

actions!(deskbridge, [Quit, About, Hide]);

const REPO: &str = "https://github.com/TrygveDev/deskbridge";

/// Onboarding steps, in order. Permissions only on macOS.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Step {
    Welcome,
    Tailscale,
    Permissions,
    Sharing,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Page {
    Onboarding(Step),
    Home,
    About,
}

/// What background threads share with the UI.
struct Watch {
    ts: Mutex<Ts>,
    waker: futures::channel::mpsc::UnboundedSender<()>,
}

impl Watch {
    fn wake(&self) {
        let _ = self.waker.unbounded_send(());
    }
}

struct Home {
    settings: Settings,
    page: Page,
    watch: Arc<Watch>,
    ts: Ts,
    service: Option<Service>,
    service_error: Option<(String, Instant)>,
    /// macOS: screen recording, accessibility.
    permissions: (bool, bool),
    approval: Option<(u64, WindowHandle<Approval>)>,
    banner: Option<WindowHandle<Banner>>,
    menu_open: bool,
    /// Connecting to (the host we started a viewer for, and when), to show feedback.
    launched: Option<(String, Instant)>,
}

fn os_icon(os: &str) -> &'static str {
    match os.to_ascii_lowercase().as_str() {
        "macos" => "laptop",
        "windows" => "monitor",
        "linux" => "server",
        "ios" | "android" => "phone",
        _ => "monitor",
    }
}

fn os_label(os: &str) -> String {
    match os.to_ascii_lowercase().as_str() {
        "macos" => "macOS".into(),
        "windows" => "Windows".into(),
        "linux" => "Linux".into(),
        "ios" => "iOS".into(),
        "android" => "Android".into(),
        "" => "Unknown".into(),
        o => o.to_string(),
    }
}

impl Home {
    fn steps() -> Vec<Step> {
        let mut s = vec![Step::Welcome, Step::Tailscale];
        if cfg!(target_os = "macos") {
            s.push(Step::Permissions);
        }
        s.push(Step::Sharing);
        s
    }

    fn next_step(&mut self, cx: &mut Context<Self>) {
        let steps = Self::steps();
        if let Page::Onboarding(cur) = self.page {
            let i = steps.iter().position(|s| *s == cur).unwrap_or(0);
            self.page = match steps.get(i + 1) {
                Some(s) => Page::Onboarding(*s),
                None => {
                    self.settings.onboarded = true;
                    self.settings.save();
                    Page::Home
                }
            };
        }
        cx.notify();
    }

    fn prev_step(&mut self, cx: &mut Context<Self>) {
        let steps = Self::steps();
        if let Page::Onboarding(cur) = self.page {
            let i = steps.iter().position(|s| *s == cur).unwrap_or(0);
            if i > 0 {
                self.page = Page::Onboarding(steps[i - 1]);
            }
        }
        cx.notify();
    }

    /// Every half second: Tailscale's state, starting or stopping sharing, questions to ask.
    fn tick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ts = self.watch.ts.lock().unwrap().clone();
        let mut changed = ts != self.ts;
        self.ts = ts;
        #[cfg(target_os = "macos")]
        {
            let p = host::macos::permissions();
            changed |= p != self.permissions;
            self.permissions = p;
        }
        // Sharing runs while it's on and Tailscale is connected (after a failure, retry now and then).
        let want = self.settings.sharing && matches!(self.ts, Ts::Running(_)) && self.settings.onboarded;
        if want && self.service.is_none() && self.service_error.as_ref().is_none_or(|(_, at)| at.elapsed() > Duration::from_secs(10)) {
            let watch = self.watch.clone();
            match Service::start(&self.settings, Box::new(move || watch.wake())) {
                Ok(s) => {
                    self.service = Some(s);
                    self.service_error = None;
                }
                Err(e) => self.service_error = Some((e, Instant::now())),
            }
            changed = true;
        }
        if !want && self.service.is_some() {
            self.service = None;
            #[cfg(target_os = "macos")]
            host::macos::stopped();
            changed = true;
        }
        self.sync_windows(window, cx);
        if changed {
            cx.notify();
        }
    }

    /// Opens or closes the question and the banner to match the service.
    fn sync_windows(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let pending = self.service.as_ref().and_then(|s| s.pending());
        match (&pending, &self.approval) {
            (Some(req), None) => {
                let me = cx.entity().downgrade();
                if let Some(h) = open_approval(req.clone(), me, cx) {
                    self.approval = Some((req.id, h));
                }
            }
            (Some(req), Some((id, _))) if *id != req.id => {
                if let Some((_, h)) = self.approval.take() {
                    let _ = h.update(cx, |_, w, _| w.remove_window());
                }
            }
            (None, Some(_)) => {
                if let Some((_, h)) = self.approval.take() {
                    let _ = h.update(cx, |_, w, _| w.remove_window());
                }
            }
            _ => {}
        }
        let viewing = match self.service.as_ref().map(|s| s.state()) {
            Some(host::State::Viewing { name, user }) => Some((name, user)),
            _ => None,
        };
        match (&viewing, &self.banner) {
            (Some((name, user)), None) => {
                let me = cx.entity().downgrade();
                self.banner = open_banner(name.clone(), user.clone(), me, cx);
            }
            (None, Some(_)) => {
                if let Some(h) = self.banner.take() {
                    let _ = h.update(cx, |_, w, _| w.remove_window());
                }
            }
            _ => {}
        }
    }

    fn decide(&mut self, id: u64, d: Decision, cx: &mut Context<Self>) {
        if let Some(s) = &self.service {
            let mut on_disk = Settings::load();
            s.decide(id, d, &mut on_disk);
            on_disk.save();
            self.settings.trusted = on_disk.trusted;
        }
        if let Some((_, h)) = self.approval.take() {
            let _ = h.update(cx, |_, w, _| w.remove_window());
        }
        cx.notify();
    }

    fn disconnect_viewer(&mut self, cx: &mut Context<Self>) {
        if let Some(s) = &self.service {
            s.disconnect();
        }
        cx.notify();
    }

    fn set_sharing(&mut self, on: bool, cx: &mut Context<Self>) {
        self.settings.sharing = on;
        let mut on_disk = Settings::load();
        on_disk.sharing = on;
        on_disk.save();
        self.service_error = None;
        cx.notify();
    }

    fn untrust(&mut self, node_id: String, cx: &mut Context<Self>) {
        let mut on_disk = Settings::load();
        on_disk.trusted.retain(|t| t.node_id != node_id);
        on_disk.save();
        self.settings.trusted = on_disk.trusted.clone();
        if let Some(s) = &self.service {
            s.set_trusted(&self.settings.trusted);
        }
        cx.notify();
    }

    /// Opens a viewer for `host`, as a process of its own.
    fn connect(&mut self, host: String, cx: &mut Context<Self>) {
        if let Ok(exe) = std::env::current_exe() {
            let mut c = Command::new(exe);
            c.args(["--view", &host]);
            if let Err(e) = c.spawn() {
                eprintln!("couldn't open a viewer: {e}");
            }
        }
        self.launched = Some((host, Instant::now()));
        cx.notify();
    }

    // Pages

    fn render_onboarding(&mut self, step: Step, cx: &mut Context<Self>) -> gpui::Div {
        let steps = Self::steps();
        let index = steps.iter().position(|s| *s == step).unwrap_or(0);
        let dots = div().flex().gap(px(6.)).children(steps.iter().enumerate().map(|(i, _)| {
            div().w(px(if i == index { 18. } else { 6. })).h(px(6.)).rounded_full().bg(if i <= index {
                rgb(ui::ACCENT)
            } else {
                rgba(0xffffff26)
            })
        }));
        let (content, can_continue, next_label): (gpui::Div, bool, &str) = match step {
            Step::Welcome => (self.step_welcome(), true, "Get started"),
            Step::Tailscale => {
                let ok = matches!(self.ts, Ts::Running(_));
                (self.step_tailscale(cx), ok, "Continue")
            }
            Step::Permissions => (self.step_permissions(cx), true, "Continue"),
            Step::Sharing => (self.step_sharing(cx), true, "Finish"),
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .p(px(32.))
            .child(
                div()
                    .w(px(520.))
                    .flex()
                    .flex_col()
                    .gap(px(22.))
                    .child(content)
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
                                    .child(
                                        ui::button("next", next_label, true)
                                            .when(!can_continue, |d| d.opacity(0.4))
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
        div()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(14.))
            .child(ui::logo(96.))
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
                    .child(feature("lock", "Private by design", "Computers connect over Tailscale, your own encrypted network. Nothing goes through our servers; there aren't any."))
                    .child(feature("shield", "You decide who's in", "Nobody can see or control this computer unless you allow it, each time, or trust their device."))
                    .child(feature("cast", "Fast", "Built for low latency: hardware video, a direct connection, and the pointer drawn locally.")),
            )
    }

    fn step_tailscale(&self, cx: &mut Context<Self>) -> gpui::Div {
        let (icon, color, headline, detail): (&'static str, u32, String, String) = match &self.ts {
            Ts::NotInstalled => (
                "warning",
                ui::AMBER,
                "Tailscale isn't installed".into(),
                "Install it, sign in with Google, Microsoft, GitHub or Apple, and come back. It's free for personal use.".into(),
            ),
            Ts::Stopped => ("warning", ui::AMBER, "Tailscale isn't running".into(), "Start the Tailscale app.".into()),
            Ts::NeedsLogin { .. } => (
                "user",
                ui::AMBER,
                "Sign in to Tailscale".into(),
                "Sign in with the same account on every computer you want to use together.".into(),
            ),
            Ts::Running(s) => (
                "check",
                ui::GREEN,
                format!("Connected as {}", if s.user.is_empty() { s.me.name.clone() } else { s.user.clone() }),
                format!(
                    "This computer is \"{}\" on {}. {} other device{} on your tailnet.",
                    s.me.name,
                    if s.tailnet.is_empty() { "your tailnet".to_string() } else { s.tailnet.clone() },
                    s.peers.len(),
                    if s.peers.len() == 1 { "" } else { "s" }
                ),
            ),
        };
        let action = match &self.ts {
            Ts::NotInstalled => Some(ui::button("install-ts", "Download Tailscale", true).on_click(cx.listener(|_, _, _, cx| {
                cx.open_url(tailscale::download_url());
            }))),
            Ts::Stopped => Some(ui::button("start-ts", "Open Tailscale", true).on_click(cx.listener(|_, _, _, _| {
                tailscale::sign_in();
            }))),
            Ts::NeedsLogin { url } => {
                let url = url.clone();
                Some(ui::button("login-ts", "Sign in", true).on_click(cx.listener(move |_, _, _, cx| match &url {
                    Some(u) => cx.open_url(u),
                    None => tailscale::sign_in(),
                })))
            }
            Ts::Running(_) => None,
        };
        div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(ui::title("Connect your computers"))
            .child(ui::body(
                "Deskbridge runs over Tailscale: a private network between your own devices, encrypted end to end. \
                 Only devices signed in to your tailnet (or ones you share with) can reach this computer.",
            ))
            .child(
                ui::card()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(12.))
                            .child(ui::tile(icon, color))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .child(ui::subtitle(headline))
                                    .child(ui::body(detail)),
                            ),
                    )
                    .children(action.map(|a| div().flex().gap(px(8.)).child(a)))
                    .when(!matches!(self.ts, Ts::Running(_)), |d| {
                        d.child(div().text_size(px(12.)).text_color(rgb(ui::MUTED)).child("This updates by itself once Tailscale is connected."))
                    }),
            )
    }

    fn step_permissions(&self, cx: &mut Context<Self>) -> gpui::Div {
        let (screen, access) = self.permissions;
        let row = |id: &'static str, name: &'static str, what: &'static str, ok: bool, url: &'static str| {
            div()
                .flex()
                .items_center()
                .gap(px(12.))
                .child(ui::tile(if ok { "check" } else { "lock" }, if ok { ui::GREEN } else { ui::AMBER }))
                .child(div().flex().flex_col().flex_1().min_w(px(0.)).child(ui::subtitle(name)).child(ui::body(what)))
                .when(!ok, |d| {
                    d.child(ui::button(id, "Open Settings", false).on_click(cx.listener(move |_, _, _, cx| {
                        #[cfg(target_os = "macos")]
                        host::macos::request_permissions();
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
                "To show this Mac's screen to your other computers and take their keyboard and mouse, macOS needs two \
                 permissions for Deskbridge. You can skip this if you only want to use other computers from this Mac.",
            ))
            .child(
                ui::card()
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
            .child(ui::body("After allowing Screen Recording, macOS may ask you to reopen Deskbridge."))
    }

    fn step_sharing(&self, cx: &mut Context<Self>) -> gpui::Div {
        div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(ui::title("Can others use this computer?"))
            .child(ui::body(
                "With remote control allowed, your other devices can ask to see and control this computer. \
                 You're asked every time, and can trust a device so it isn't asked again.",
            ))
            .child(
                ui::card().child(ui::setting_row(
                    "Allow remote control",
                    Some(sharing_note()),
                    ui::toggle("share-toggle", self.settings.sharing)
                        .on_click(cx.listener(|this, _, _, cx| this.set_sharing(!this.settings.sharing, cx))),
                )),
            )
    }

    fn render_home(&mut self, cx: &mut Context<Self>) -> gpui::Div {
        div()
            .size_full()
            .flex()
            .gap(px(16.))
            .p(px(16.))
            .child(div().w(px(310.)).flex_none().flex().flex_col().gap(px(16.)).child(self.this_computer(cx)))
            .child(div().flex_1().min_w(px(0.)).flex().flex_col().child(self.devices(cx)))
    }

    fn this_computer(&mut self, cx: &mut Context<Self>) -> gpui::Div {
        let me = match &self.ts {
            Ts::Running(s) => Some(s.me.clone()),
            _ => None,
        };
        let name = me.as_ref().map(|m| m.name.clone()).unwrap_or_else(tailscale::this_device_name);
        let (dot, state): (u32, String) = match (&self.service, &self.service_error, &self.ts) {
            (_, _, Ts::NotInstalled) | (_, _, Ts::Stopped) | (_, _, Ts::NeedsLogin { .. }) => {
                (ui::AMBER, "Tailscale isn't connected".into())
            }
            (Some(s), _, _) => match s.state() {
                host::State::Viewing { name, .. } => (ui::ACCENT, format!("{name} is viewing")),
                _ => (ui::GREEN, "Ready for remote control".into()),
            },
            (None, Some((e, _)), _) if self.settings.sharing => (ui::RED, e.clone()),
            _ => (0x9aa1ad, "Remote control is off".into()),
        };
        let mut card = ui::card()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .child(ui::tile(os_icon(Os::this().name()), ui::ACCENT))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .min_w(px(0.))
                            .child(div().text_size(px(11.)).text_color(rgb(ui::MUTED)).child("THIS COMPUTER"))
                            .child(ui::subtitle(name)),
                    ),
            )
            .child(div().flex().items_center().gap(px(8.)).child(ui::dot(dot)).child(ui::body(state)))
            .child(div().h(px(1.)).bg(rgb(ui::LINE)))
            .child(ui::setting_row(
                "Allow remote control",
                Some("You're asked before anyone connects.".into()),
                ui::toggle("share", self.settings.sharing).on_click(cx.listener(|this, _, _, cx| this.set_sharing(!this.settings.sharing, cx))),
            ));
        if let Some(host::State::Viewing { .. }) = self.service.as_ref().map(|s| s.state()) {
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
                        .child(ui::button("fix-perms", "Fix", false).on_click(cx.listener(|this, _, _, cx| {
                            this.page = Page::Onboarding(Step::Permissions);
                            cx.notify();
                        }))),
                );
            }
        }
        let mut trusted = ui::card().child(ui::subtitle("Trusted devices")).child(ui::body(
            "These can connect without asking. Remove one to be asked again.",
        ));
        if self.settings.trusted.is_empty() {
            trusted = trusted.child(div().text_size(px(12.)).text_color(rgba(0xffffff59)).child("None yet."));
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
                            .p(px(4.))
                            .rounded(px(5.))
                            .hover(|s| s.bg(rgba(0xffffff1a)))
                            .child(ui::icon("close", 13.).text_color(rgb(ui::MUTED)))
                            .on_click(cx.listener(move |this, _, _, cx| this.untrust(id.clone(), cx))),
                    ),
            );
        }
        div().flex().flex_col().gap(px(16.)).child(card).child(trusted)
    }

    fn devices(&mut self, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let mut list = div().id("devices").flex().flex_col().gap(px(8.)).overflow_y_scroll().flex_1();
        let header = div()
            .flex()
            .items_center()
            .justify_between()
            .pb(px(8.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w(px(0.))
                    .child(ui::subtitle("Connect to a computer"))
                    .child(ui::body("Your devices on Tailscale. Deskbridge must be running on the other one.")),
            );
        let peers: Vec<Peer> = match &self.ts {
            Ts::Running(s) => s.peers.clone(),
            _ => Vec::new(),
        };
        if !matches!(self.ts, Ts::Running(_)) {
            list = list.child(
                ui::card()
                    .child(ui::subtitle("Tailscale isn't connected"))
                    .child(ui::body("Connect Tailscale to see your computers."))
                    .child(div().flex().child(ui::button("setup-ts", "Set up Tailscale", true).on_click(cx.listener(|this, _, _, cx| {
                        this.page = Page::Onboarding(Step::Tailscale);
                        cx.notify();
                    })))),
            );
        } else if peers.iter().all(|p| !p.is_computer()) {
            list = list.child(ui::card().child(ui::subtitle("No other computers yet")).child(ui::body(
                "Install Tailscale and Deskbridge on another computer and sign in with the same account. It shows up here.",
            )));
        }
        let launched = self.launched.clone().filter(|(_, at)| at.elapsed() < Duration::from_secs(4));
        for (i, p) in peers.into_iter().filter(|p| p.is_computer()).enumerate() {
            let host = p.host();
            let opening = launched.as_ref().is_some_and(|(h, _)| *h == host);
            let mut detail = os_label(&p.os);
            if !p.user.is_empty() && matches!(&self.ts, Ts::Running(s) if s.user != p.user) {
                detail.push_str(&format!(" · shared by {}", p.user));
            }
            let online = p.online;
            list = list.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .p(px(12.))
                    .rounded(px(10.))
                    .bg(rgb(ui::CARD))
                    .border_1()
                    .border_color(rgb(ui::LINE))
                    .when(!online, |d| d.opacity(0.55))
                    .child(ui::tile(os_icon(&p.os), if online { ui::ACCENT } else { 0x9aa1ad }))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w(px(0.))
                            .child(div().text_size(px(14.)).font_weight(FontWeight::MEDIUM).text_color(rgb(ui::TEXT)).child(p.name.clone()))
                            .child(div().text_size(px(12.)).text_color(rgb(ui::MUTED)).child(detail)),
                    )
                    .child(ui::badge(if online { "Online" } else { "Offline" }, if online { ui::GREEN } else { 0x9aa1ad }))
                    .child(
                        ui::button(("connect", i), if opening { "Opening…" } else { "Connect" }, online)
                            .when(!online, |d| d.opacity(0.5))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if online {
                                    this.connect(host.clone(), cx)
                                }
                            })),
                    ),
            );
        }
        div().flex().flex_col().flex_1().min_h(px(0.)).child(header).child(list).id("devices-col")
    }

    fn render_about(&self, cx: &mut Context<Self>) -> gpui::Div {
        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(12.))
            .child(ui::logo(88.))
            .child(ui::title("Deskbridge"))
            .child(ui::body(format!("Version {}", env!("CARGO_PKG_VERSION"))))
            .child(ui::body("Use your other computers from this one, over Tailscale.").text_center())
            .child(
                div()
                    .flex()
                    .gap(px(8.))
                    .child(ui::button("about-site", "Website", false).on_click(cx.listener(|_, _, _, cx| cx.open_url(REPO))))
                    .child(ui::button("about-updates", "Check for updates", false).on_click(cx.listener(|_, _, _, cx| {
                        cx.open_url(&format!("{REPO}/releases/latest"))
                    })))
                    .child(ui::button("about-back", "Back", true).on_click(cx.listener(|this, _, _, cx| {
                        this.page = Page::Home;
                        cx.notify();
                    }))),
            )
            .child(div().text_size(px(11.)).text_color(rgba(0xffffff4d)).child("MIT licensed · Not affiliated with Tailscale Inc."))
    }

    fn top_bar(&self, cx: &mut Context<Self>) -> gpui::Div {
        let account = match &self.ts {
            Ts::Running(s) => format!("{} · {}", s.user, if s.tailnet.is_empty() { "tailnet" } else { &s.tailnet }),
            _ => "Tailscale not connected".into(),
        };
        div()
            .h(px(52.))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(10.))
            .px(px(16.))
            .border_b_1()
            .border_color(rgb(ui::LINE))
            .child(ui::logo(24.))
            .child(div().text_size(px(15.)).font_weight(FontWeight::SEMIBOLD).text_color(rgb(ui::TEXT)).child("Deskbridge"))
            .child(div().flex_1())
            .child(div().text_size(px(12.)).text_color(rgb(ui::MUTED)).child(account))
            .child(
                div()
                    .id("menu")
                    .relative()
                    .child(ui::icon_button("menu-button", "menu").on_click(cx.listener(|this, _, _, cx| {
                        this.menu_open = !this.menu_open;
                        cx.notify();
                    })))
                    .when(self.menu_open, |d| {
                        d.child(
                            div()
                                .absolute()
                                .top(px(36.))
                                .right_0()
                                .w(px(220.))
                                .p(px(4.))
                                .rounded(px(10.))
                                .bg(rgb(0x1d2027))
                                .border_1()
                                .border_color(rgb(ui::LINE))
                                .flex()
                                .flex_col()
                                .child(menu_row("m-ts", "Tailscale setup").on_click(cx.listener(|this, _, _, cx| {
                                    this.menu_open = false;
                                    this.page = Page::Onboarding(Step::Tailscale);
                                    cx.notify();
                                })))
                                .child(menu_row("m-welcome", "Show welcome again").on_click(cx.listener(|this, _, _, cx| {
                                    this.menu_open = false;
                                    this.page = Page::Onboarding(Step::Welcome);
                                    cx.notify();
                                })))
                                .child(menu_row("m-help", "Help").on_click(cx.listener(|this, _, _, cx| {
                                    this.menu_open = false;
                                    cx.open_url(&format!("{REPO}#readme"));
                                    cx.notify();
                                })))
                                .child(menu_row("m-about", "About Deskbridge").on_click(cx.listener(|this, _, _, cx| {
                                    this.menu_open = false;
                                    this.page = Page::About;
                                    cx.notify();
                                })))
                                .child(div().h(px(1.)).my(px(4.)).bg(rgb(ui::LINE)))
                                .child(menu_row("m-quit", "Quit Deskbridge").on_click(cx.listener(|_, _, _, cx| cx.quit()))),
                        )
                    }),
            )
    }
}

fn sharing_note() -> String {
    match Os::this() {
        Os::Linux => "Sharing a Linux computer comes in a later version; you can still connect to others.".into(),
        _ => "Your other devices can ask to see and control this computer.".into(),
    }
}

fn feature(icon: &'static str, title: &'static str, text: &'static str) -> gpui::Div {
    div()
        .flex()
        .gap(px(12.))
        .child(ui::tile(icon, ui::ACCENT))
        .child(div().flex().flex_col().flex_1().min_w(px(0.)).child(ui::subtitle(title)).child(ui::body(text)))
}

fn menu_row(id: &'static str, text: &'static str) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .px(px(10.))
        .py(px(7.))
        .rounded(px(6.))
        .cursor_pointer()
        .text_size(px(13.))
        .text_color(rgb(ui::TEXT))
        .hover(|s| s.bg(rgba(0xffffff14)))
        .child(text)
}

impl Render for Home {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let page = match self.page {
            Page::Onboarding(step) => self.render_onboarding(step, cx),
            Page::Home => self.render_home(cx),
            Page::About => self.render_about(cx),
        };
        let onboarding = matches!(self.page, Page::Onboarding(_));
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(ui::PAGE))
            .text_color(rgb(ui::TEXT))
            .when(!onboarding, |d| d.child(self.top_bar(cx)))
            .child(div().flex_1().min_h(px(0.)).child(page))
    }
}

// The question: someone wants to connect.

struct Approval {
    req: Request,
    home: WeakEntity<Home>,
}

impl Approval {
    fn answer(&mut self, d: Decision, cx: &mut Context<Self>) {
        let id = self.req.id;
        let _ = self.home.update(cx, |home, cx| home.decide(id, d, cx));
    }
}

impl Render for Approval {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let who = &self.req.who;
        let name = if who.name.is_empty() { self.req.name.clone() } else { who.name.clone() };
        let owner = if who.user.is_empty() { String::new() } else { format!(" ({})", who.user) };
        let os = if who.os.is_empty() { self.req.os.name().to_string() } else { os_label(&who.os) };
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap(px(14.))
            .p(px(20.))
            .bg(rgb(ui::PAGE))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .child(ui::tile("shield", ui::AMBER))
                    .child(div().flex().flex_col().flex_1().min_w(px(0.)).child(ui::subtitle("Allow remote control?")).child(ui::body(format!("{name} · {os}")))),
            )
            .child(ui::body(format!(
                "{name}{owner} wants to see this screen and control the keyboard and mouse. Only allow devices you recognise."
            )))
            .child(
                div()
                    .flex()
                    .gap(px(8.))
                    .justify_end()
                    .child(ui::button("deny", "Deny", false).on_click(cx.listener(|this, _, _, cx| this.answer(Decision::Deny, cx))))
                    .child(ui::button("always", "Always allow", false).on_click(cx.listener(|this, _, _, cx| this.answer(Decision::AlwaysAllow, cx))))
                    .child(ui::button("once", "Allow", true).on_click(cx.listener(|this, _, _, cx| this.answer(Decision::AllowOnce, cx)))),
            )
    }
}

fn open_approval(req: Request, home: WeakEntity<Home>, cx: &mut App) -> Option<WindowHandle<Approval>> {
    let bounds = Bounds::centered(None, size(px(440.), px(200.)), cx);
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
    let h = cx.open_window(options, |_, cx| cx.new(|_| Approval { req, home })).ok()?;
    let _ = h.update(cx, |_, w, _| w.activate_window());
    Some(h)
}

// The banner: someone is viewing this computer.

struct Banner {
    name: String,
    user: String,
    home: WeakEntity<Home>,
}

impl Render for Banner {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let who = if self.user.is_empty() { self.name.clone() } else { format!("{} ({})", self.name, self.user) };
        div()
            .size_full()
            .flex()
            .items_center()
            .gap(px(10.))
            .px(px(14.))
            .bg(rgb(0x1d2027))
            .child(ui::dot(ui::RED))
            .child(div().flex_1().text_size(px(13.)).text_color(rgb(ui::TEXT)).child(format!("{who} is viewing this computer")))
            .child(ui::button("banner-stop", "Disconnect", true).on_click(cx.listener(|this, _, _, cx| {
                let _ = this.home.update(cx, |home, cx| home.disconnect_viewer(cx));
            })))
    }
}

fn open_banner(name: String, user: String, home: WeakEntity<Home>, cx: &mut App) -> Option<WindowHandle<Banner>> {
    let display = cx.primary_display()?;
    let area = display.bounds();
    let w = px(460.);
    let origin = point(area.origin.x + (area.size.width - w) / 2., area.origin.y + px(12.));
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds { origin, size: size(w, px(48.)) })),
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

/// Watches Tailscale on a thread of its own (the CLI takes a moment): faster while setting up.
fn watch_tailscale(watch: Arc<Watch>, fast: Arc<std::sync::atomic::AtomicBool>) {
    std::thread::Builder::new()
        .name("tailscale".into())
        .spawn(move || {
            loop {
                let ts = tailscale::state();
                let changed = {
                    let mut cur = watch.ts.lock().unwrap();
                    let changed = *cur != ts;
                    *cur = ts;
                    changed
                };
                if changed {
                    watch.wake();
                }
                let fast = fast.load(std::sync::atomic::Ordering::Relaxed);
                std::thread::sleep(if fast { Duration::from_millis(1500) } else { Duration::from_secs(5) });
            }
        })
        .expect("spawn tailscale");
}

/// Runs the app: the home window (or the welcome steps), sharing, and the menus.
pub fn run() {
    let settings = Settings::load();
    let (waker, mut woken) = futures::channel::mpsc::unbounded::<()>();
    let watch = Arc::new(Watch { ts: Mutex::new(tailscale::state()), waker });
    let fast = Arc::new(std::sync::atomic::AtomicBool::new(!settings.onboarded));
    watch_tailscale(watch.clone(), fast.clone());

    Application::new().with_assets(ui::Assets).run(move |cx: &mut App| {
        cx.on_action(|_: &Quit, cx| cx.quit());
        cx.set_menus(vec![
            Menu {
                name: "Deskbridge".into(),
                items: vec![MenuItem::action("About Deskbridge", About), MenuItem::separator(), MenuItem::action("Quit Deskbridge", Quit)],
            },
            Menu { name: "Window".into(), items: vec![MenuItem::action("Minimize", Hide)] },
        ]);
        let bounds = Bounds::centered(None, size(px(960.), px(620.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions { title: Some("Deskbridge".into()), appears_transparent: false, traffic_light_position: None }),
            window_min_size: Some(size(px(760.), px(500.))),
            window_background: WindowBackgroundAppearance::Opaque,
            app_id: Some("deskbridge".into()),
            ..Default::default()
        };
        let watch = watch.clone();
        let fast = fast.clone();
        let window = cx
            .open_window(options, |window, cx| {
                cx.new(|cx| {
                    cx.spawn(async move |this, cx| {
                        while woken.next().await.is_some() {
                            if this.update(cx, |_: &mut Home, cx| cx.notify()).is_err() {
                                break;
                            }
                        }
                    })
                    .detach();
                    cx.spawn_in(window, async move |this, cx| {
                        let mut last = Instant::now();
                        loop {
                            // macOS: the sharing's main-thread work wants a short beat; else twice a second.
                            let beat = if cfg!(target_os = "macos") { Duration::from_millis(8) } else { Duration::from_millis(500) };
                            cx.background_executor().timer(beat).await;
                            #[cfg(target_os = "macos")]
                            host::macos::tick();
                            if last.elapsed() < Duration::from_millis(400) {
                                continue;
                            }
                            last = Instant::now();
                            if this.update_in(cx, |this, window, cx| this.tick(window, cx)).is_err() {
                                break;
                            }
                        }
                    })
                    .detach();
                    let ts = watch.ts.lock().unwrap().clone();
                    let onboarded = settings.onboarded && matches!(ts, Ts::Running(_));
                    fast.store(!onboarded, std::sync::atomic::Ordering::Relaxed);
                    Home {
                        settings: settings.clone(),
                        page: if onboarded { Page::Home } else { Page::Onboarding(if settings.onboarded { Step::Tailscale } else { Step::Welcome }) },
                        watch: watch.clone(),
                        ts,
                        service: None,
                        service_error: None,
                        permissions: (false, false),
                        approval: None,
                        banner: None,
                        menu_open: false,
                        launched: None,
                    }
                })
            })
            .expect("open window");
        let about = window;
        cx.on_action(move |_: &About, cx| {
            let _ = about.update(cx, |home: &mut Home, _, cx| {
                home.page = Page::About;
                cx.notify();
            });
        });
        cx.on_action(move |_: &Hide, cx| {
            let _ = about.update(cx, |_, window, _| window.minimize_window());
        });
        let _ = window.update(cx, |_, _, _| {});
        cx.on_window_closed(|cx| {
            // Closing the home window quits (and stops sharing), unless a viewer question is up.
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        cx.activate(true);
    });
}

#[allow(dead_code)]
fn keep_types(_: Entity<Home>) {}
