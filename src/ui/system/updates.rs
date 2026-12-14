// SPDX-License-Identifier: GPL-3.0-only
//! The TrueNAS version, whether a newer one is out, and installing it (UpdatesScreen.kt). 25.04 uses
//! the trains API (update.check_available, update.update), 25.10 and later the profiles API
//! (update.status, update.run): [crate::api::Capabilities::update_api] picks.

use std::rc::Rc;

use adw::prelude::*;
use serde_json::json;

use super::load::{Load, tint_row};
use crate::api::system::{self, UpdateStatus};
use crate::data::session;
use crate::i18n::{f, t};
use crate::ui::{parts, widgets, window::Window};

const ICON: &str = "software-update-available-symbolic";

struct Data {
    status: Result<Option<UpdateStatus>, anyhow::Error>,
    reboot_reasons: Vec<String>,
}

/// A toast with a button (a snackbar with an action).
pub(super) fn toast_action(win: &Window, text: &str, label: &str, on: impl Fn() + 'static) {
    let Some(overlay) = win.nav().parent().and_downcast::<adw::ToastOverlay>() else {
        win.toast(text);
        return;
    };
    let toast = adw::Toast::builder().title(gtk::glib::markup_escape_text(text)).button_label(label).timeout(6).build();
    toast.connect_button_clicked(move |_| on());
    overlay.add_toast(toast);
}

pub fn open(win: &Window) {
    Load::open(
        win,
        t("Updates"),
        ICON,
        t("Couldn't check for updates"),
        3600,
        || {
            let (c, caps) = (session::require(), session::caps());
            async move {
                let c = c?;
                let Some(caps) = caps else { return Ok(Data { status: Ok(None), reboot_reasons: vec![] }) };
                let status = system::update_status(&c, &caps).await.map_err(anyhow::Error::new);
                let reboot_reasons = if caps.has("system.reboot.info") {
                    c.call("system.reboot.info", json!([])).await.map(|r| system::reboot_reasons(&r)).unwrap_or_default()
                } else {
                    vec![]
                };
                Ok(Data { status, reboot_reasons })
            }
        },
        show,
    );
}

fn show(l: &Rc<Load<Data>>, body: &gtk::Box, d: Data) {
    let server = session::active();
    let caps = session::caps();
    let info = super::system_info();
    let g = widgets::Group::new(None);
    let s = d.status.as_ref().ok().and_then(|s| s.clone());
    let current = s.as_ref().and_then(|s| s.current.clone()).or_else(|| info.map(|i| i.version)).unwrap_or_default();
    g.add(&widgets::row(t("Installed version"), Some(&current), None));
    let none = None::<fn()>;
    match &d.status {
        Err(e) => g.add(&tint_row(t("Couldn't check for updates"), Some(&crate::ui::util::humanize(e)), Some("dialog-error-symbolic"), "error", false, none)),
        Ok(None) => g.add(&tint_row(t("Checking for updates…"), None, Some(ICON), "accent", false, none)),
        Ok(Some(s)) => {
            if let Some(err) = &s.error {
                g.add(&tint_row(t("Couldn't check for updates"), Some(err), Some("dialog-error-symbolic"), "error", false, none));
            } else if s.reboot_required || !d.reboot_reasons.is_empty() {
                let text = if d.reboot_reasons.is_empty() { t("Reboot to finish the update.").to_string() } else { d.reboot_reasons.join("\n") };
                g.add(&tint_row(t("Reboot pending"), Some(&text), Some(ICON), "warning", false, none));
            } else if let Some(v) = &s.new_version {
                g.add(&tint_row(&f("TrueNAS {a0} is available", &[("a0", v)]), Some(t("A newer TrueNAS version is available for your update profile.")), Some(ICON), "warning", false, none));
            } else {
                g.add(&tint_row(t("Up to date"), None, Some("object-select-symbolic"), "ok", false, none));
            }
        }
    }
    // Only web addresses: the server decides what this link is.
    if let Some(url) = s.as_ref().and_then(|s| s.release_notes_url.clone()).filter(|u| web_url(u)) {
        let (w, u) = (l.win.clone(), url.clone());
        g.add(&tint_row(t("Release notes"), Some(&url), Some("x-office-document-symbolic"), "accent", false, Some(move || widgets::open_url(&w, &u))));
    }
    body.append(&g.root);
    if let Some(pct) = s.as_ref().and_then(|s| s.download_percent) {
        let g = widgets::Group::new(Some(t("Downloading")));
        let bar = widgets::progress(pct / 100.0, "accent");
        bar.set_margin_start(16);
        bar.set_margin_end(16);
        bar.set_margin_top(16);
        bar.set_margin_bottom(16);
        let row = gtk::ListBoxRow::builder().activatable(false).child(&bar).build();
        g.add(&row);
        body.append(&g.root);
    }
    if let Some(version) = s.as_ref().and_then(|s| s.new_version.clone()) {
        let can_update = caps.as_ref().is_some_and(|c| system::update_method(c).is_some()) && session::can_write(&["SYSTEM_UPDATE_WRITE"]);
        if can_update {
            let w = l.win.clone();
            let b = widgets::cta(t("Install update"), Some(ICON), move |_| confirm(&w, &version));
            b.set_halign(gtk::Align::Center);
            b.set_margin_top(12);
            b.set_margin_bottom(12);
            body.append(&b);
        } else {
            let hint = if server.is_some_and(|s| s.read_only) {
                t("Read-only mode is on for this server, so changes are hidden. Turn it off in Servers to make changes.")
            } else {
                t("Installing updates needs the System Update Write role.")
            };
            body.append(&widgets::text(hint, &["sys-hint"]));
        }
    }
}

/// An http(s) address with a host.
fn web_url(u: &str) -> bool {
    url::Url::parse(u.trim()).is_ok_and(|u| matches!(u.scheme(), "http" | "https") && u.host_str().is_some_and(|h| !h.is_empty()))
}

/// Confirms installing `version`: type the hostname, and choose whether TrueNAS reboots right after.
fn confirm(win: &Window, version: &str) {
    let hostname = super::hostname();
    let w = win.clone();
    parts::typed_confirm(
        win,
        &f("Install TrueNAS {a0}?", &[("a0", &version)]),
        t("TrueNAS downloads and installs the update as a new boot environment, so you can go back to the current version from the TrueNAS web UI. The new version runs after a reboot; shares, apps and VMs are unavailable while it reboots."),
        &hostname,
        t("Install update"),
        vec![(t("Reboot automatically when it's installed").to_string(), true)],
        move |checks| {
            let reboot = checks.first().copied().unwrap_or(true);
            let (c, caps) = (session::require(), session::caps());
            let w2 = w.clone();
            widgets::spawn(
                &w,
                async move {
                    let caps = caps.ok_or_else(|| anyhow::Error::new(crate::api::TnError::Unreachable("no connection".into())))?;
                    system::run_update(&c?, &caps, reboot).await?;
                    Ok(())
                },
                move |_| {
                    let w3 = w2.clone();
                    toast_action(
                        &w2,
                        if reboot { t("Update started. TrueNAS reboots when it's installed.") } else { t("Update started. It runs after the next reboot.") },
                        t("Jobs"),
                        move || super::jobs::open(&w3),
                    );
                },
            );
        },
    );
}

#[cfg(test)]
mod tests {
    #[test]
    fn web_only() {
        assert!(super::web_url("https://www.truenas.com/docs/"));
        assert!(!super::web_url("javascript:alert(1)"));
        assert!(!super::web_url("file:///etc/passwd"));
    }
}
