//! Updates in the app: a strip under the top bar when a new version is on its way or ready,
//! and the update section of the About page.

use gpui::prelude::FluentBuilder;
use gpui::{AnyElement, Context, IntoElement, ParentElement, Styled, div, px, relative, rgb, rgba};

use super::{Home, Page, Toast};
use crate::update::{self, Status, Updater};
use crate::ui;

/// "42%" of a download.
fn percent(done: u64, total: u64) -> String {
    if total == 0 { String::new() } else { format!("{}%", (done * 100 / total).min(100)) }
}

/// A thin bar that fills as the download goes.
fn progress(done: u64, total: u64, width: f32) -> gpui::Div {
    let f = if total == 0 { 0.0 } else { (done as f32 / total as f32).clamp(0.0, 1.0) };
    div()
        .w(px(width))
        .h(px(4.))
        .flex_none()
        .rounded_full()
        .bg(rgba(0xffffff1a))
        .child(div().h_full().rounded_full().bg(rgb(ui::ACCENT)).w(relative(f)))
}

impl Home {
    /// Shows that Deskbridge was just updated (`--updated`).
    pub(super) fn tap_updated(mut self, updated: bool) -> Self {
        if updated {
            self.toasts += 1;
            self.toast = Some(Toast {
                text: format!("Updated to Deskbridge {}.", update::current()),
                at: std::time::Instant::now(),
                serial: self.toasts,
            });
        }
        self
    }

    /// Looks for an update now (the About page's button): downloads it too, since you asked.
    pub(super) fn check_for_updates(&mut self, cx: &mut Context<Self>) {
        self.updater.check(true);
        self.next_check = std::time::Instant::now() + update::EVERY;
        cx.notify();
    }

    pub(super) fn set_auto_update(&mut self, on: bool, cx: &mut Context<Self>) {
        self.settings.auto_update = on;
        self.save(|s, v| s.auto_update = v.auto_update);
        if on && matches!(self.updater.status(), Status::Available(_)) {
            self.updater.download();
        }
        cx.notify();
    }

    /// The strip under the top bar, while there's something to say about an update.
    pub(super) fn update_bar(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        // The About page says it all itself.
        if self.page == Page::About {
            return None;
        }
        let status = self.updater.status();
        let manual = !Updater::can_install();
        let (text, detail, right): (String, Option<String>, AnyElement) = match &status {
            Status::Available(r) => {
                let page = r.page.clone();
                let button = if manual {
                    self.control("upd-get", ui::button("upd-get", "Download", true), cx, move |_, _, cx| cx.open_url(&page))
                        .into_any_element()
                } else {
                    self.control("upd-get", ui::button("upd-get", "Download", true), cx, |this, _, cx| {
                        this.updater.download();
                        cx.notify();
                    })
                    .into_any_element()
                };
                (format!("Deskbridge {} is available.", r.version), None, button)
            }
            Status::Downloading { release, done, total } => (
                format!("Downloading Deskbridge {}…", release.version),
                None,
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(progress(*done, *total, 140.))
                    .child(div().w(px(36.)).text_size(px(12.)).text_color(rgb(ui::MUTED)).child(percent(*done, *total)))
                    .into_any_element(),
            ),
            Status::Ready { release, .. } => (
                format!("Deskbridge {} is ready.", release.version),
                Some(if cfg!(windows) {
                    "Restarting closes any open viewer windows.".to_string()
                } else {
                    "It installs when Deskbridge restarts.".to_string()
                }),
                self.control("upd-restart", ui::button("upd-restart", "Restart to update", true), cx, |this, _, cx| {
                    this.updater.install();
                    cx.notify();
                })
                .into_any_element(),
            ),
            Status::Installing(r) => (
                format!("Installing Deskbridge {}…", r.version),
                None,
                ui::spinner("upd-spin", 14., ui::MUTED).into_any_element(),
            ),
            _ => return None,
        };
        let notes = match &status {
            Status::Available(r) | Status::Downloading { release: r, .. } | Status::Ready { release: r, .. } => Some(r.page.clone()),
            _ => None,
        };
        Some(
            ui::appear(
                "update-bar",
                0,
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .px(px(16.))
                    .py(px(10.))
                    .bg(rgb(ui::CARD))
                    .border_b_1()
                    .border_color(rgb(ui::LINE))
                    .child(ui::icon("refresh", 15.).text_color(rgb(ui::MUTED)))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w(px(0.))
                            .child(div().text_size(px(13.)).text_color(rgb(ui::TEXT)).child(text))
                            .children(detail.map(|d| div().text_size(px(12.)).text_color(rgb(ui::MUTED)).child(d))),
                    )
                    .children(notes.map(|page| {
                        self.control("upd-notes", ui::button("upd-notes", "What's new", false), cx, move |_, _, cx| cx.open_url(&page))
                    }))
                    .child(right),
            )
            .into_any_element(),
        )
    }

    /// About: this version, whether there's a newer one, and the automatic-download switch.
    pub(super) fn update_section(&mut self, cx: &mut Context<Self>) -> gpui::Div {
        let status = self.updater.status();
        let (icon, color, line): (Option<&'static str>, u32, String) = match &status {
            Status::Idle => (None, ui::MUTED, "Not checked yet.".into()),
            Status::Checking => (None, ui::MUTED, "Checking for updates…".into()),
            Status::UpToDate => (Some("check"), ui::GREEN, "You have the latest version.".into()),
            Status::Available(r) => (Some("refresh"), ui::MUTED, format!("Deskbridge {} is available.", r.version)),
            Status::Downloading { release, done, total } => {
                (None, ui::MUTED, format!("Downloading Deskbridge {}… {}", release.version, percent(*done, *total)))
            }
            Status::Ready { release, .. } => (Some("refresh"), ui::MUTED, format!("Deskbridge {} is ready to install.", release.version)),
            Status::Installing(r) => (None, ui::MUTED, format!("Installing Deskbridge {}…", r.version)),
            Status::Restarting => (None, ui::MUTED, "Restarting…".into()),
            Status::Failed(e) => (Some("warning"), ui::AMBER, e.clone()),
        };
        let busy = matches!(status, Status::Checking | Status::Downloading { .. } | Status::Installing(_) | Status::Restarting);
        let ready = matches!(status, Status::Ready { .. });
        let manual = !Updater::can_install();
        div()
            .w(px(420.))
            .flex()
            .flex_col()
            .gap(px(10.))
            .p(px(16.))
            .rounded(px(10.))
            .bg(rgb(ui::CARD))
            .border_1()
            .border_color(rgb(ui::LINE))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .min_h(px(34.))
                    .when(busy, |d| d.child(ui::spinner("about-upd-spin", 14., ui::MUTED)))
                    .children(icon.map(|i| ui::icon(i, 14.).text_color(rgb(color))))
                    .child(div().flex_1().min_w(px(0.)).text_size(px(13.)).text_color(rgb(ui::TEXT)).child(line))
                    .when(ready, |d| {
                        d.child(self.control("about-restart", ui::button("about-restart", "Restart to update", true), cx, |this, _, cx| {
                            this.updater.install();
                            cx.notify();
                        }))
                    })
                    .when(!ready && !busy, |d| {
                        d.child(self.control("about-check", ui::button("about-check", "Check for updates", false), cx, |this, _, cx| {
                            this.check_for_updates(cx)
                        }))
                    }),
            )
            .child(div().h(px(1.)).bg(rgb(ui::LINE)))
            .child(if manual {
                ui::body("This copy wasn't installed with the installer, so new versions open their download page instead.")
            } else {
                ui::setting_row(
                    "Download updates automatically",
                    Some("They install when you restart Deskbridge.".into()),
                    self.control("auto-update", ui::toggle("auto-update", self.settings.auto_update), cx, |this, _, cx| {
                        this.set_auto_update(!this.settings.auto_update, cx)
                    }),
                )
            })
    }

    pub(super) fn open_updates(&mut self, cx: &mut Context<Self>) {
        self.go(Page::About, cx);
        if !matches!(self.updater.status(), Status::Ready { .. } | Status::Downloading { .. } | Status::Installing(_)) {
            self.check_for_updates(cx);
        }
    }
}
