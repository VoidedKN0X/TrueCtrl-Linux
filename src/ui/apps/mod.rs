// SPDX-License-Identifier: GPL-3.0-only
//! Apps: the installed apps (AppsScreen.kt) with their container logs, Update all apps
//! (AppUpdatesScreen.kt), the app catalog (CatalogScreen.kt) and installing (AppInstallScreen.kt).
//!
//! Targets ([open_target], also for `TRUECTRL_PAGE`):
//! - `apps`: the installed apps
//! - `app/<name>`: the installed apps with that app's actions open
//! - `app-settings/<name>`: the form of an installed app
//! - `app-logs/<app>/<container id>[/<service>]`: one container's live log
//! - `app-updates`: Update all apps
//! - `catalog`: the app catalog
//! - `catalog/<train>/<name>`: one catalog app's page
//! - `install/<train>/<name>`: installing a catalog app

mod apps;
mod catalog;
mod edit;
mod form;
mod image;
mod install;
mod logs;
mod updates;

use adw::prelude::*;

use crate::i18n::t;
use crate::ui::window::Window;

/// Opens one of these screens from a target like "apps"; false when it isn't one of them.
pub fn open_target(win: &Window, parts: &[&str]) -> bool {
    match parts {
        ["apps"] => open_apps(win),
        ["app", name] => apps::open(win, Some(name.to_string())),
        ["app-settings", name] => edit::open(win, name),
        ["app-logs", app, container] => logs::open(win, app, container, ""),
        ["app-logs", app, container, service] => logs::open(win, app, container, service),
        ["app-updates"] => open_app_updates(win),
        ["catalog"] => open_catalog(win),
        ["catalog", train, name] => catalog::open_app(win, name, train),
        ["install", train, name] => install::open(win, name, train),
        _ => return false,
    }
    true
}

/// The apps list (AppsScreen.kt).
pub fn open_apps(win: &Window) {
    apps::open(win, None);
}

/// Update all apps (AppUpdatesScreen.kt).
pub fn open_app_updates(win: &Window) {
    updates::open(win);
}

/// The app catalog (CatalogScreen.kt).
pub fn open_catalog(win: &Window) {
    catalog::open(win);
}

/// An app state in words.
fn state_label(state: &str) -> String {
    match state {
        "RUNNING" => t("app|Running").into(),
        "STOPPED" => t("app|Stopped").into(),
        "DEPLOYING" => t("Deploying").into(),
        "STOPPING" => t("Stopping").into(),
        "CRASHED" => t("Crashed").into(),
        other => {
            let low = other.to_lowercase();
            let mut c = low.chars();
            c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
        }
    }
}

/// The row class that colours an app's name by its state.
fn state_class(state: &str) -> Option<&'static str> {
    match state {
        "CRASHED" => Some("apps-title-critical"),
        "DEPLOYING" | "STOPPING" => Some("apps-title-warning"),
        "STOPPED" => Some("apps-title-muted"),
        _ => None,
    }
}

/// The footer for a user who can't change apps: read-only mode, or `role_text` (translated) for a
/// missing role.
fn role_hint(role_text: &'static str) -> &'static str {
    if crate::data::session::active().is_some_and(|s| s.read_only) {
        t("Read-only mode is on for this server, so changes are hidden. Turn it off in Servers to make changes.")
    } else {
        role_text
    }
}

/// A small spinner for a row's end.
fn row_spinner() -> adw::Spinner {
    let s = adw::Spinner::new();
    s.set_size_request(20, 20);
    s.set_valign(gtk::Align::Center);
    s
}

/// A muted, wrapped text under a group or button (the hints and footers between groups).
fn hint(text: &str, css: &str) -> gtk::Label {
    let l = crate::ui::widgets::text(text, &["caption"]);
    l.add_css_class(if css.is_empty() { "dim-label" } else { css });
    l.set_margin_start(22);
    l.set_margin_end(22);
    l.set_margin_top(6);
    l.set_margin_bottom(6);
    l
}

/// The first scrolled window inside `w` (depth first).
fn find_scroll(w: &gtk::Widget) -> Option<gtk::ScrolledWindow> {
    if let Some(s) = w.downcast_ref::<gtk::ScrolledWindow>() {
        return Some(s.clone());
    }
    let mut c = w.first_child();
    while let Some(child) = c {
        if let Some(s) = find_scroll(&child) {
            return Some(s);
        }
        c = child.next_sibling();
    }
    None
}

/// Empties `holder` for new content and returns a function that, once the new content is in, scrolls
/// it back to where the old content was (so a refresh doesn't jump to the top).
fn clear_keep_scroll(holder: &gtk::Box) -> impl FnOnce() + use<> {
    let pos = find_scroll(holder.upcast_ref()).map(|s| s.vadjustment().value());
    while let Some(c) = holder.first_child() {
        holder.remove(&c);
        crate::ui::release::removed(&c);
    }
    let holder = holder.clone();
    move || {
        let Some(v) = pos.filter(|v| *v > 0.0) else { return };
        if let Some(s) = find_scroll(holder.upcast_ref()) {
            let adj = s.vadjustment();
            adj.set_value(v);
            // The new content isn't measured yet: follow its size until it's tall enough (or 2 s).
            let id: std::rc::Rc<std::cell::RefCell<Option<gtk::glib::SignalHandlerId>>> = Default::default();
            let id2 = id.clone();
            let h = adj.connect_changed(move |a| {
                a.set_value(v);
                if a.upper() - a.page_size() >= v {
                    if let Some(h) = id2.borrow_mut().take() {
                        a.disconnect(h);
                    }
                }
            });
            id.replace(Some(h));
            gtk::glib::timeout_add_local_once(std::time::Duration::from_secs(2), move || {
                if let Some(h) = id.borrow_mut().take() {
                    adj.disconnect(h);
                }
            });
        }
    }
}
