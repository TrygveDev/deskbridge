//! The app's own windows: the welcome steps (Tailscale, your computers, permissions,
//! sharing), the home window (this computer's sharing, and the computers you can connect to),
//! help, the "allow?" question when someone connects, and the banner while someone is viewing.

mod help;
mod home;
mod onboarding;
mod prompts;
mod updates;

use std::collections::HashMap;
use std::process::Command;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures::StreamExt;
use gpui::prelude::FluentBuilder;
use gpui::{
    App, AppContext, Application, Bounds, ClipboardItem, Context, FocusHandle, InteractiveElement, IntoElement, KeyDownEvent,
    Menu, MenuItem, ParentElement, Render, Stateful, StatefulInteractiveElement, Styled, TitlebarOptions, Window,
    WindowBackgroundAppearance, WindowBounds, WindowHandle, WindowOptions, actions, div, px, rgb, size,
};
use proto::Os;

use crate::host::{self, Decision, Service};
use crate::settings::Settings;
use crate::tailscale::{self, State as Ts};
use crate::ui;
use crate::update::{self, Updater};
use prompts::{Approval, Banner};

actions!(deskbridge, [Quit, About, Hide]);

pub const REPO: &str = "https://github.com/TrygveDev/deskbridge";

/// Onboarding steps, in order. Permissions only on macOS.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Step {
    Welcome,
    Tailscale,
    Computers,
    Permissions,
    Sharing,
}

impl Step {
    fn all() -> Vec<Step> {
        let mut s = vec![Step::Welcome, Step::Tailscale, Step::Computers];
        if cfg!(target_os = "macos") {
            s.push(Step::Permissions);
        }
        s.push(Step::Sharing);
        s
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Page {
    Onboarding(Step),
    Home,
    Help,
    About,
}

/// What background threads share with the UI.
struct Watch {
    ts: Mutex<Ts>,
    waker: futures::channel::mpsc::UnboundedSender<()>,
    /// The home window is in front: look at Tailscale often. Behind other windows or
    /// minimized, rarely (each look runs the tailscale CLI).
    attentive: std::sync::atomic::AtomicBool,
    /// Look now (the window just came to the front).
    nudge: (Mutex<bool>, std::sync::Condvar),
}

impl Watch {
    fn wake(&self) {
        let _ = self.waker.unbounded_send(());
    }

    fn nudge(&self) {
        *self.nudge.0.lock().unwrap() = true;
        self.nudge.1.notify_one();
    }
}

/// After installing Tailscale for you: what's still to do, done as soon as it can be.
#[derive(Clone, Copy, PartialEq, Debug)]
enum AfterInstall {
    Nothing,
    /// The installer is running.
    Waiting,
    /// Installed: start the app if it isn't running.
    Open,
    /// Started: sign in once it asks.
    SignIn,
}

/// A short message at the bottom of the window.
struct Toast {
    text: String,
    at: Instant,
    serial: u64,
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
    /// Tailscale being installed for you, and what's left to do after (open it, sign in).
    ts_installer: crate::tailscale_setup::Installer,
    after_install: AfterInstall,
    /// When we asked to sign in.
    signing_in: Option<Instant>,
    opened_login: bool,
    toast: Option<Toast>,
    toasts: u64,
    /// Opens when you sign in to this computer.
    autostart: bool,
    /// The last move went back (pages slide in from the side you're moving toward).
    back: bool,
    /// Keyboard focus: the window's own, and one per control the keyboard can reach.
    root_focus: FocusHandle,
    focus: HashMap<String, FocusHandle>,
    /// Updates from GitHub Releases, and when to look next.
    updater: Updater,
    next_check: Instant,
    /// Windows Firewall and Deskbridge (Windows; checked in the background).
    firewall: Arc<Mutex<FirewallState>>,
}

#[derive(Default)]
struct FirewallState {
    state: Option<crate::firewall::Firewall>,
    /// Waiting for the administrator's OK.
    busy: bool,
    error: Option<String>,
}

impl Home {
    /// A control the keyboard can reach: Tab to it (a ring shows), Enter or Space presses it,
    /// as a click does. `key` names it, so it keeps its focus across redraws.
    fn control(
        &mut self,
        key: impl Into<String>,
        el: Stateful<gpui::Div>,
        cx: &mut Context<Self>,
        action: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> Stateful<gpui::Div> {
        let handle = self.focus.entry(key.into()).or_insert_with(|| cx.focus_handle().tab_stop(true)).clone();
        let action = Rc::new(action);
        let by_key = action.clone();
        el.track_focus(&handle)
            .focus(|s| s.border_color(rgb(ui::FOCUS)))
            .on_click(cx.listener(move |this, _, window, cx| action(this, window, cx)))
            .on_key_down(cx.listener(move |this, e: &KeyDownEvent, window, cx| {
                if matches!(e.keystroke.key.as_str(), "enter" | "space") {
                    by_key(this, window, cx);
                    cx.stop_propagation();
                }
            }))
    }

    /// Keys for the whole window: Tab and Shift+Tab move between controls, Escape steps back
    /// (closes the menu, goes back a step or to the home page), Enter continues a welcome step.
    fn on_key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        match e.keystroke.key.as_str() {
            "tab" if e.keystroke.modifiers.shift => window.focus_prev(),
            "tab" => window.focus_next(),
            "escape" if self.menu_open => {
                self.menu_open = false;
                cx.notify();
            }
            "escape" => match self.page {
                Page::Onboarding(_) => self.prev_step(cx),
                Page::Help | Page::About => self.go(Page::Home, cx),
                Page::Home => {}
            },
            "enter" if matches!(self.page, Page::Onboarding(_)) => self.continue_step(cx),
            _ => {}
        }
    }

    fn go(&mut self, page: Page, cx: &mut Context<Self>) {
        self.back = false;
        self.page = page;
        self.menu_open = false;
        cx.notify();
    }

    fn next_step(&mut self, cx: &mut Context<Self>) {
        let steps = Step::all();
        if let Page::Onboarding(cur) = self.page {
            let i = steps.iter().position(|s| *s == cur).unwrap_or(0);
            match steps.get(i + 1) {
                Some(s) => self.go(Page::Onboarding(*s), cx),
                None => {
                    self.settings.onboarded = true;
                    self.save(|s, v| s.onboarded = v.onboarded);
                    self.go(Page::Home, cx);
                    self.toast("You're all set. Pick a computer to connect to.", cx);
                }
            }
        }
    }

    fn prev_step(&mut self, cx: &mut Context<Self>) {
        let steps = Step::all();
        if let Page::Onboarding(cur) = self.page {
            let i = steps.iter().position(|s| *s == cur).unwrap_or(0);
            if i > 0 {
                self.go(Page::Onboarding(steps[i - 1]), cx);
                self.back = true;
            }
        }
    }

    fn toast(&mut self, text: impl Into<String>, cx: &mut Context<Self>) {
        self.toasts += 1;
        self.toast = Some(Toast { text: text.into(), at: Instant::now(), serial: self.toasts });
        cx.notify();
    }

    /// Saves one setting: the file is shared with the viewers, so read it fresh and change just that.
    fn save(&self, f: impl FnOnce(&mut Settings, &Settings)) {
        let mut on_disk = Settings::load();
        f(&mut on_disk, &self.settings);
        on_disk.save();
    }

    fn me(&self) -> String {
        match &self.ts {
            Ts::Running(s) => s.user.clone(),
            _ => String::new(),
        }
    }

    /// Twice a second: Tailscale's state, starting or stopping sharing, questions to ask.
    fn tick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // In front: Tailscale is looked at often, and right away when the window comes forward.
        let active = window.is_window_active();
        if self.watch.attentive.swap(active, std::sync::atomic::Ordering::Relaxed) != active && active {
            self.watch.nudge();
        }
        let ts = self.watch.ts.lock().unwrap().clone();
        let mut changed = ts != self.ts;
        self.ts = ts;
        #[cfg(target_os = "macos")]
        {
            let p = host::macos::permissions();
            changed |= p != self.permissions;
            self.permissions = p;
        }
        // Tailscale just installed: look at it now, then open it and sign in without more clicks.
        if self.after_install == AfterInstall::Waiting && self.ts_installer.progress() == crate::tailscale_setup::Progress::Done {
            self.after_install = AfterInstall::Open;
            self.watch.nudge();
        }
        match (self.after_install, &self.ts) {
            (AfterInstall::Open, Ts::Stopped) => {
                tailscale::open_app();
                self.after_install = AfterInstall::SignIn;
            }
            (AfterInstall::Open | AfterInstall::SignIn, Ts::NeedsLogin { .. }) => {
                self.after_install = AfterInstall::Nothing;
                self.sign_in(cx);
            }
            (_, Ts::Running(_)) => self.after_install = AfterInstall::Nothing,
            _ => {}
        }
        // Asked to sign in: open the sign-in page once Tailscale has one.
        if let (Some(at), Ts::NeedsLogin { url: Some(url) }) = (self.signing_in, &self.ts)
            && !self.opened_login
            && at.elapsed() < Duration::from_secs(120)
        {
            cx.open_url(url);
            self.opened_login = true;
        }
        if matches!(self.ts, Ts::Running(_)) {
            self.signing_in = None;
        }
        // Sharing runs while it's on and Tailscale is connected (after a failure, retry now and then).
        // Demo mode (screenshots) never listens for real.
        let want = self.settings.sharing && matches!(self.ts, Ts::Running(_)) && self.settings.onboarded && !demo();
        if want
            && self.service.is_none()
            && self.service_error.as_ref().is_none_or(|(_, at)| at.elapsed() > Duration::from_secs(10))
        {
            let watch = self.watch.clone();
            match Service::start(&self.settings, &self.me(), Box::new(move || watch.wake())) {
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
        // Look for updates now and then (downloading them too, if that's on).
        // (Not in demo mode, unless it's pointed at a test feed.)
        if Instant::now() >= self.next_check && (!demo() || std::env::var_os("DESKBRIDGE_UPDATE_FEED").is_some()) {
            self.next_check = Instant::now() + update::EVERY;
            self.updater.check(self.settings.auto_update);
        }
        // An update is installing: get out of its way; the new version starts by itself.
        if self.updater.status() == update::Status::Restarting {
            self.service = None;
            cx.quit();
            return;
        }
        if self.toast.as_ref().is_some_and(|t| t.at.elapsed() > Duration::from_secs(4)) {
            self.toast = None;
            changed = true;
        }
        self.sync_windows(window, cx);
        if changed {
            cx.notify();
        }
    }

    /// Opens or closes the question and the banner to match the service.
    fn sync_windows(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let demo = std::env::var("DESKBRIDGE_DEMO").unwrap_or_default();
        let pending =
            self.service.as_ref().and_then(|s| s.pending()).or_else(|| (demo == "prompt").then(prompts::demo_request));
        match (&pending, &self.approval) {
            (Some(req), None) => {
                let me = cx.entity().downgrade();
                if let Some(h) = prompts::open_approval(req.clone(), me, cx) {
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
            _ if demo == "banner" => Some(("Studio Mac".to_string(), "you@example.com".to_string())),
            _ => None,
        };
        match (&viewing, &self.banner) {
            (Some((name, user)), None) => {
                let me = cx.entity().downgrade();
                self.banner = prompts::open_banner(name.clone(), user.clone(), me, cx);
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
        if d == Decision::AlwaysAllow {
            self.toast("Trusted: it can connect without asking from now on.", cx);
        }
        cx.notify();
    }

    fn disconnect_viewer(&mut self, cx: &mut Context<Self>) {
        if let Some(s) = &self.service {
            s.disconnect();
        }
        self.toast("Disconnected.", cx);
    }

    fn set_sharing(&mut self, on: bool, cx: &mut Context<Self>) {
        self.settings.sharing = on;
        self.save(|s, v| s.sharing = v.sharing);
        self.service_error = None;
        cx.notify();
    }

    fn set_trust_own(&mut self, on: bool, cx: &mut Context<Self>) {
        self.settings.trust_own_devices = on;
        self.save(|s, v| s.trust_own_devices = v.trust_own_devices);
        let me = self.me();
        if let Some(s) = &self.service {
            s.set_own_user((on && !me.is_empty()).then_some(me));
        }
        cx.notify();
    }

    fn set_autostart(&mut self, on: bool, cx: &mut Context<Self>) {
        match crate::autostart::set(on) {
            Ok(()) => self.autostart = on,
            Err(e) => self.toast(format!("Couldn't change that: {e}"), cx),
        }
        cx.notify();
    }

    fn untrust(&mut self, node_id: String, cx: &mut Context<Self>) {
        self.settings.trusted.retain(|t| t.node_id != node_id);
        self.save(|s, v| s.trusted = v.trusted.clone());
        if let Some(s) = &self.service {
            s.set_trusted(&self.settings.trusted);
        }
        cx.notify();
    }

    /// Opens a viewer for `host`, as a process of its own.
    fn connect(&mut self, host: String, name: String, cx: &mut Context<Self>) {
        match std::env::current_exe().and_then(|exe| Command::new(exe).args(["--view", &host]).spawn()) {
            Ok(_) => self.toast(format!("Opening {name}…"), cx),
            Err(e) => self.toast(format!("Couldn't open a viewer: {e}"), cx),
        }
    }

    // Tailscale setup actions.

    fn install_tailscale(&mut self, cx: &mut Context<Self>) {
        if crate::tailscale_setup::can_install() {
            self.ts_installer.start();
            self.after_install = AfterInstall::Waiting;
            cx.notify();
        } else {
            cx.open_url(tailscale::download_url());
        }
    }

    fn sign_in(&mut self, cx: &mut Context<Self>) {
        if let Ts::NeedsLogin { url: Some(url) } = &self.ts {
            cx.open_url(url);
            self.opened_login = true;
        } else {
            tailscale::sign_in();
            self.opened_login = false;
        }
        self.signing_in = Some(Instant::now());
        cx.notify();
    }

    fn copy(&mut self, text: &str, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text.to_string()));
        self.toast("Copied.", cx);
    }
}

impl Render for Home {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let onboarding = matches!(self.page, Page::Onboarding(_));
        let page = match self.page {
            Page::Onboarding(step) => self.render_onboarding(step, cx).into_any_element(),
            Page::Home => self.render_home(cx).into_any_element(),
            Page::Help => self.render_help(cx).into_any_element(),
            Page::About => self.render_about(cx).into_any_element(),
        };
        let toast = self.toast.as_ref().map(|t| {
            div().absolute().bottom(px(18.)).left_0().right_0().flex().justify_center().child(ui::appear(
                ("toast", t.serial as usize),
                0,
                div()
                    .px(px(14.))
                    .py(px(9.))
                    .rounded(px(9.))
                    .bg(rgb(0x262b35))
                    .border_1()
                    .border_color(rgb(0x343a46))
                    .text_size(px(13.))
                    .text_color(rgb(ui::TEXT))
                    .child(t.text.clone()),
            ))
        });
        div()
            .id("home-root")
            .track_focus(&self.root_focus)
            .on_key_down(cx.listener(Self::on_key))
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(ui::PAGE))
            .text_color(rgb(ui::TEXT))
            .when(!onboarding, |d| d.child(self.top_bar(cx)).children(self.update_bar(cx)))
            .child(div().flex_1().min_h(px(0.)).child(page))
            .children(toast)
    }
}

/// Watches Tailscale on a thread of its own (the CLI takes a moment): faster while setting up.
fn watch_tailscale(watch: Arc<Watch>) {
    std::thread::Builder::new()
        .name("tailscale".into())
        .spawn(move || {
            loop {
                let ts = tailscale::state();
                let connected = matches!(ts, Ts::Running(_));
                let changed = {
                    let mut cur = watch.ts.lock().unwrap();
                    let changed = *cur != ts;
                    *cur = ts;
                    changed
                };
                if changed {
                    watch.wake();
                }
                // Often while you're looking (setting up, picking a computer); rarely otherwise.
                let attentive = watch.attentive.load(std::sync::atomic::Ordering::Relaxed);
                let wait = match (connected, attentive) {
                    (false, true) => Duration::from_millis(1500),
                    (true, true) => Duration::from_secs(4),
                    (false, false) => Duration::from_secs(15),
                    (true, false) => Duration::from_secs(60),
                };
                let (lock, cvar) = &watch.nudge;
                let nudged = lock.lock().unwrap();
                let (mut nudged, _) = cvar.wait_timeout_while(nudged, wait, |n| !*n).unwrap();
                *nudged = false;
            }
        })
        .expect("spawn tailscale");
}

/// Runs the app: the home window (or the welcome steps), sharing, and the menus.
pub fn run(minimized: bool, updated: bool) {
    // Behind other apps' windows, the home window redraws 10 times a second at most rather than
    // at every refresh (our gpui patch; set before any other thread starts).
    // SAFETY: nothing else runs yet that could read the environment.
    unsafe { std::env::set_var("GPUI_BACKGROUND_FPS", "10") };
    let settings = Settings::load();
    let (waker, mut woken) = futures::channel::mpsc::unbounded::<()>();
    let watch = Arc::new(Watch {
        ts: Mutex::new(tailscale::state()),
        waker,
        attentive: std::sync::atomic::AtomicBool::new(!minimized),
        nudge: (Mutex::new(false), std::sync::Condvar::new()),
    });
    watch_tailscale(watch.clone());

    ui::set_reduce_motion(!crate::platform::animations_enabled());
    Application::new().with_assets(ui::Assets).run(move |cx: &mut App| {
        cx.on_action(|_: &Quit, cx| cx.quit());
        cx.set_menus(vec![
            Menu {
                name: "Deskbridge".into(),
                items: vec![
                    MenuItem::action("About Deskbridge", About),
                    MenuItem::separator(),
                    MenuItem::action("Quit Deskbridge", Quit),
                ],
            },
            Menu { name: "Window".into(), items: vec![MenuItem::action("Minimize", Hide)] },
        ]);
        let bounds = Bounds::centered(None, size(px(980.), px(640.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions {
                title: Some("Deskbridge".into()),
                appears_transparent: false,
                traffic_light_position: None,
            }),
            window_min_size: Some(size(px(780.), px(540.))),
            window_background: WindowBackgroundAppearance::Opaque,
            app_id: Some("deskbridge".into()),
            ..Default::default()
        };
        let watch = watch.clone();
        let window = cx
            .open_window(options, |window, cx| {
                // Closing the home window quits: sharing stops with it.
                window.on_window_should_close(cx, |_, cx| {
                    cx.quit();
                    true
                });
                cx.new(|cx| {
                    // Something changed (Tailscale, someone asking to connect, an update): look now.
                    cx.spawn_in(window, async move |this, cx| {
                        while woken.next().await.is_some() {
                            if this
                                .update_in(cx, |this: &mut Home, window, cx| {
                                    this.tick(window, cx);
                                    cx.notify();
                                })
                                .is_err()
                            {
                                break;
                            }
                        }
                    })
                    .detach();
                    let attentive_watch = watch.clone();
                    cx.spawn_in(window, async move |this, cx| {
                        let mut last = Instant::now();
                        loop {
                            // Changes arrive by `woken` above; this beat is for timeouts and the
                            // like: twice a second while you're looking, every 2 s otherwise.
                            let attentive = attentive_watch.attentive.load(std::sync::atomic::Ordering::Relaxed);
                            let every = if attentive { Duration::from_millis(500) } else { Duration::from_secs(2) };
                            // macOS: while someone views this Mac, its main-thread work wants a short beat.
                            #[cfg(target_os = "macos")]
                            let beat = if host::macos::streaming() { Duration::from_millis(8) } else { every };
                            #[cfg(not(target_os = "macos"))]
                            let beat = every;
                            cx.background_executor().timer(beat).await;
                            #[cfg(target_os = "macos")]
                            host::macos::tick();
                            if last.elapsed() < every.mul_f32(0.8) {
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
                    let ready = settings.onboarded && matches!(ts, Ts::Running(_));
                    // For development and screenshots: start on a given page.
                    let forced = match std::env::var("DESKBRIDGE_PAGE").unwrap_or_default().as_str() {
                        "welcome" => Some(Page::Onboarding(Step::Welcome)),
                        "tailscale" => Some(Page::Onboarding(Step::Tailscale)),
                        "computers" => Some(Page::Onboarding(Step::Computers)),
                        "permissions" => Some(Page::Onboarding(Step::Permissions)),
                        "sharing" => Some(Page::Onboarding(Step::Sharing)),
                        "home" => Some(Page::Home),
                        "help" => Some(Page::Help),
                        "about" => Some(Page::About),
                        _ => None,
                    };
                    Home {
                        settings: settings.clone(),
                        page: forced.unwrap_or(if ready {
                            Page::Home
                        } else {
                            Page::Onboarding(if settings.onboarded { Step::Tailscale } else { Step::Welcome })
                        }),
                        watch: watch.clone(),
                        ts,
                        service: None,
                        service_error: None,
                        permissions: (false, false),
                        approval: None,
                        banner: None,
                        menu_open: false,
                        ts_installer: {
                            let watch = watch.clone();
                            crate::tailscale_setup::Installer::new(Arc::new(move || watch.wake()))
                        },
                        after_install: AfterInstall::Nothing,
                        signing_in: None,
                        opened_login: false,
                        toast: None,
                        toasts: 0,
                        autostart: crate::autostart::enabled(),
                        back: false,
                        root_focus: {
                            let h = cx.focus_handle();
                            window.focus(&h);
                            h
                        },
                        focus: HashMap::new(),
                        updater: {
                            let watch = watch.clone();
                            Updater::new(Arc::new(move || watch.wake()))
                        },
                        // The first look a few seconds in, once the window is up.
                        next_check: Instant::now() + Duration::from_secs(5),
                        firewall: Default::default(),
                    }
                    .tap_firewall()
                    .tap_updated(updated)
                })
            })
            .expect("open window");
        if minimized {
            let _ = window.update(cx, |_, window, _| window.minimize_window());
        }
        cx.on_action(move |_: &About, cx| {
            let _ = window.update(cx, |home: &mut Home, _, cx| home.go(Page::About, cx));
        });
        cx.on_action(move |_: &Hide, cx| {
            let _ = window.update(cx, |_, window, _| window.minimize_window());
        });
        cx.activate(true);
    });
}

/// "macOS", "Windows"… for Tailscale's OS names.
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

fn os_icon(os: &str) -> &'static str {
    match os.to_ascii_lowercase().as_str() {
        "macos" => "laptop",
        "windows" => "monitor",
        "linux" => "server",
        "ios" | "android" => "phone",
        _ => "monitor",
    }
}

fn this_os() -> &'static str {
    Os::this().name()
}

/// Made-up devices and states for screenshots (`DESKBRIDGE_DEMO`); nothing real is shared.
fn demo() -> bool {
    std::env::var_os("DESKBRIDGE_DEMO").is_some()
}
