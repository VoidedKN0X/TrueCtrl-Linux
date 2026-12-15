// SPDX-License-Identifier: GPL-3.0-only
//! You (YouScreen.kt): the server you're connected to, servers and read-only mode, what the sign-in
//! may do, Settings, and About with the support links. Opened from the profile picture on any tab.

use adw::prelude::*;

use crate::data::servers::{self, AuthMethod, Server};
use crate::data::session;
use crate::i18n::{f, t};
use crate::ui::widgets::{self, Group};
use crate::ui::window::Window;

const SPONSOR_URL: &str = "https://github.com/sponsors/VoidedKN0X";
const REPO_URL: &str = "https://github.com/VoidedKN0X/TrueCtrl-Linux";
const ISSUES_URL: &str = "https://github.com/VoidedKN0X/TrueCtrl-Linux/issues";
const LICENCE_URL: &str = "https://www.gnu.org/licenses/gpl-3.0.html";

pub fn open(win: &Window) {
    let holder = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let fill = {
        let (holder, win) = (holder.clone(), win.clone());
        move || {
            while let Some(c) = holder.first_child() {
                holder.remove(&c);
                crate::ui::release::removed(&c);
            }
            holder.append(&content(&win));
        }
    };
    fill();
    let f2 = fill.clone();
    session::watch_access(&holder, move || f2());
    let f3 = fill.clone();
    servers::watch(&holder, move || f3());
    // A square close button and the page label in the middle, like the Ctrl profile render.
    let header = adw::HeaderBar::builder().show_back_button(false).show_start_title_buttons(false).show_end_title_buttons(false).css_classes(["ctrl-backbar"]).build();
    let close = gtk::Button::builder().icon_name("window-close-symbolic").tooltip_text(t("Close")).css_classes(["square-button"]).valign(gtk::Align::Center).build();
    close.set_action_name(Some("navigation.pop"));
    header.pack_start(&close);
    header.set_title_widget(Some(&gtk::Label::builder().label(t("You")).css_classes(["ctrl-label"]).build()));
    header.pack_end(&gtk::Box::builder().width_request(44).build());
    let tv = adw::ToolbarView::new();
    tv.add_top_bar(&header);
    tv.set_content(Some(&widgets::scroll(&holder)));
    let page = adw::NavigationPage::builder().title(t("You")).tag("you").child(&tv).build();
    win.push(&page);
}

fn content(win: &Window) -> gtk::Box {
    let body = widgets::column();
    let server = session::active();
    let access = session::access();

    // Profile header: a square accent tile with the server's first letter.
    let head = gtk::Box::new(gtk::Orientation::Horizontal, 16);
    head.set_margin_start(22);
    head.set_margin_end(22);
    head.set_margin_top(14);
    head.set_margin_bottom(18);
    let tile = gtk::Label::builder().css_classes(["hero", "title-1"]).width_request(68).height_request(68).build();
    tile.set_label(&server.as_ref().map(|s| s.initial()).unwrap_or_else(|| "·".into()));
    tile.set_valign(gtk::Align::Center);
    head.append(&tile);
    let texts = gtk::Box::new(gtk::Orientation::Vertical, 4);
    texts.set_hexpand(true);
    texts.set_valign(gtk::Align::Center);
    texts.append(&gtk::Label::builder().label(server.as_ref().map(|s| s.name.clone()).unwrap_or_else(|| t("Not connected").into())).xalign(0.0).wrap(true).lines(2).ellipsize(gtk::pango::EllipsizeMode::End).css_classes(["title-2"]).build());
    match &server {
        Some(s) => {
            texts.append(&gtk::Label::builder().label(s.host()).xalign(0.0).ellipsize(gtk::pango::EllipsizeMode::End).css_classes(["mono", "dim-label"]).build());
            if s.is_plain_http() {
                texts.append(&widgets::text(t("Not encrypted (HTTP)"), &["warning-text", "caption"]));
            }
            let v = access.caps.as_ref().and_then(|c| c.version.as_ref().map(|v| v.label.clone())).unwrap_or_else(|| s.tn_version.clone());
            let mut lines = vec![];
            if !v.is_empty() {
                lines.push(f("TrueNAS {a0}", &[("a0", &v)]));
            }
            lines.push(auth_summary(s));
            texts.append(&widgets::text(&lines.join("\n"), &["dim-label", "caption"]));
        }
        None => texts.append(&widgets::text(t("Add your TrueNAS server to get started."), &["dim-label", "caption"])),
    }
    head.append(&texts);
    body.append(&head);

    if let Some(s) = &server {
        let g = Group::new(None);
        let w = win.clone();
        g.add(&widgets::nav_row(t("Servers"), Some(t("Switch, add or remove TrueNAS servers")), Some("network-server-symbolic"), move || crate::ui::settings::open_servers(&w)));
        let id = s.id.clone();
        let w = win.clone();
        g.add(&widgets::switch_row(t("Read-only mode"), Some(t("Hide every action that changes something on this server")), Some("view-reveal-symbolic"), s.read_only, move |on| {
            if let Err(e) = servers::update(&id, |s| s.read_only = on) {
                w.toast(&crate::ui::util::humanize(&e));
            }
        }));
        body.append(&g.root);
        if let Some(caps) = &access.caps {
            body.append(&crate::ui::setup::access_summary(caps));
        }
    }

    let g = Group::new(None);
    let w = win.clone();
    g.add(&widgets::nav_row(t("Settings"), Some(t("Notifications, warnings and app lock")), Some("emblem-system-symbolic"), move || crate::ui::settings::open(&w)));
    body.append(&g.root);

    let g = Group::new(Some(t("About")));
    for (title, sub, icon, url) in [
        (t("Report a bug"), t("Found a problem or have an idea? Open an issue on GitHub"), "dialog-warning-symbolic", ISSUES_URL),
        (t("Source code"), "github.com/VoidedKN0X/TrueCtrl-Linux", "text-x-generic-symbolic", REPO_URL),
        (t("Licence"), t("GNU General Public License v3.0"), "help-about-symbolic", LICENCE_URL),
    ] {
        let w = win.clone();
        g.add(&widgets::nav_row(title, Some(sub), Some(icon), move || widgets::open_url(&w, url)));
    }
    body.append(&g.root);

    // Support is the accent button at the bottom, as in every Ctrl app.
    let foot = gtk::Box::new(gtk::Orientation::Vertical, 14);
    foot.set_margin_start(12);
    foot.set_margin_end(12);
    foot.set_margin_top(12);
    let w = win.clone();
    foot.append(&widgets::cta(t("Support TrueCtrl"), Some("starred-symbolic"), move |_| widgets::open_url(&w, SPONSOR_URL)));
    let center = |s: &str, css: &[&str]| {
        let l = widgets::text(s, css);
        l.set_xalign(0.5);
        l.set_justify(gtk::Justification::Center);
        l
    };
    foot.append(&center(t("TrueCtrl is free and open source. Sponsor development on GitHub"), &["dim-label", "caption"]));
    foot.append(&center(&format!("TrueCtrl {} · VKNXWorks", env!("CARGO_PKG_VERSION")), &["mono", "dim-label", "caption"]));
    foot.append(&center(&t("Google-free · Telemetry-free · ARM64").to_uppercase(), &["lock-brand"]));
    body.append(&foot);
    body
}

/// How a server is signed in to, for subtitles (authSummary).
pub fn auth_summary(s: &Server) -> String {
    match s.auth {
        AuthMethod::ApiKey => f("{a0} with API key", &[("a0", &s.username)]),
        AuthMethod::Password if s.uses_otp => f("{a0} with password and two-factor", &[("a0", &s.username)]),
        AuthMethod::Password => f("{a0} with password", &[("a0", &s.username)]),
    }
}
