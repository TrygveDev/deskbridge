//! `latency-probe show`: on the remote computer, a window that draws this computer's clock
//! as a time code at every display refresh, and answers clock pings.

use std::time::Duration;

use gpui::{
    App, AppContext, Application, Bounds, Context, FocusHandle, InteractiveElement, IntoElement,
    KeyDownEvent, ParentElement, Render, Styled, TitlebarOptions, Window,
    WindowBackgroundAppearance, WindowBounds, WindowOptions, div, px, rgb, size,
};

use crate::clock;
use crate::code::{self, MODULES, QUIET};

pub struct Options {
    pub bind: std::net::IpAddr,
    pub port: u16,
    pub fullscreen: bool,
    /// Close by itself after this long.
    pub seconds: Option<f64>,
}

struct Show {
    focus: FocusHandle,
    port: u16,
    frames: u32,
    fps: u32,
    second: u64,
}

impl Render for Show {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Draw again at the next refresh, forever.
        window.request_animation_frame();
        let now = clock::now_ms();
        let value = (now as u64 & code::VALUE_MASK as u64) as u32;
        if now as u64 / 1000 != self.second {
            self.second = now as u64 / 1000;
            self.fps = self.frames;
            self.frames = 0;
        }
        self.frames += 1;

        // Work in physical pixels so module edges land on pixel edges.
        let scale = window.scale_factor();
        let view = window.viewport_size();
        let (w, h) = (
            f32::from(view.width) * scale,
            f32::from(view.height) * scale,
        );
        let module = ((w / (MODULES + 2 * QUIET + 4) as f32).floor()).clamp(8.0, 96.0);
        let code_w = module * (MODULES + 2 * QUIET) as f32;
        let code_h = (module * 3.0).max(72.0);
        let x0 = ((w - code_w) / 2.0).floor();
        let y0 = ((h - code_h) / 2.0 - module).floor().max(0.0);
        let lp = |v: f32| px(v / scale);

        let mut bars = Vec::new();
        let m = code::modules(value);
        let mut k = 0;
        while k < MODULES {
            if !m[k] {
                k += 1;
                continue;
            }
            let start = k;
            while k < MODULES && m[k] {
                k += 1;
            }
            let x = x0 + (QUIET + start) as f32 * module;
            bars.push(
                div()
                    .absolute()
                    .left(lp(x))
                    .top(lp(y0))
                    .w(lp((k - start) as f32 * module))
                    .h(lp(code_h))
                    .bg(rgb(0x000000)),
            );
        }

        let small = module < 24.0;
        let hint = if small {
            format!(
                "Too small for video: blocks are {module} px, want 24+. Make the window wider or press F for fullscreen."
            )
        } else {
            format!(
                "{} renders/s · {module} px blocks · clock on UDP {} · F: fullscreen · Esc/Q: quit",
                self.fps, self.port
            )
        };
        div()
            .id("root")
            .track_focus(&self.focus)
            .size_full()
            .relative()
            .bg(rgb(0xffffff))
            .on_key_down(cx.listener(|_, e: &KeyDownEvent, window, cx| {
                match e.keystroke.key.as_str() {
                    "f" | "f11" => window.toggle_fullscreen(),
                    "escape" if window.is_fullscreen() => window.toggle_fullscreen(),
                    "escape" | "q" => cx.quit(),
                    _ => {}
                }
            }))
            .children(bars)
            .child(
                div()
                    .absolute()
                    .left(px(0.))
                    .w_full()
                    .top(lp(y0 + code_h + module * 0.6))
                    .flex()
                    .justify_center()
                    .text_size(lp((module * 0.9).max(20.0)))
                    .text_color(rgb(0x111111))
                    .child(format!("{:.0} ms", now.floor())),
            )
            .child(
                div()
                    .absolute()
                    .left(px(0.))
                    .w_full()
                    .bottom(px(12.))
                    .flex()
                    .justify_center()
                    .text_size(px(13.))
                    .text_color(if small { rgb(0xc62828) } else { rgb(0x6b7280) })
                    .child(hint),
            )
    }
}

pub fn main(opts: Options) -> anyhow::Result<()> {
    clock::serve(opts.bind, opts.port)?;
    println!(
        "latency-probe show: answering clock pings on UDP {}",
        opts.port
    );
    Application::new().run(move |cx: &mut App| {
        let display = cx.primary_display().map(|d| d.bounds().size);
        let width = display.map_or(1400.0, |s| (f32::from(s.width) * 0.9).min(1800.0));
        let bounds = Bounds::centered(None, size(px(width), px(460.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions {
                title: Some("latency-probe show".into()),
                appears_transparent: false,
                traffic_light_position: None,
            }),
            window_background: WindowBackgroundAppearance::Opaque,
            app_id: Some("latency-probe".into()),
            ..Default::default()
        };
        let fullscreen = opts.fullscreen;
        let port = opts.port;
        cx.open_window(options, |window, cx| {
            let focus = cx.focus_handle();
            window.focus(&focus);
            if fullscreen {
                window.toggle_fullscreen();
            }
            cx.new(|_| Show {
                focus,
                port,
                frames: 0,
                fps: 0,
                second: 0,
            })
        })
        .expect("open window");
        cx.activate(true);
        if let Some(seconds) = opts.seconds {
            cx.spawn(async move |cx| {
                cx.background_executor()
                    .timer(Duration::from_secs_f64(seconds))
                    .await;
                let _ = cx.update(|cx| cx.quit());
            })
            .detach();
        }
    });
    Ok(())
}
