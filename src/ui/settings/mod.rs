// SPDX-License-Identifier: GPL-3.0-only
//! Settings (SettingsScreen.kt): notifications, appearance, privacy and security (the app lock),
//! warning limits and the settings file (SettingsFile.kt); and the server list (ServersScreen.kt).

pub mod file;

use std::rc::Rc;

use adw::prelude::*;

use crate::data::{lock, prefs, servers, session};
use crate::i18n::{f, p, t};
use crate::rt;
use crate::ui::lock as lock_ui;
use crate::ui::widgets::{self, Group};
use crate::ui::window::Window;

/// Testing hooks: "settings", "servers".
pub fn open_target(win: &Window, parts: &[&str]) -> bool {
    match parts[0] {
        #[cfg(feature = "testhooks")]
        "toast" => win.toast("A message that is long enough to wrap over two lines"),
        "settings" => open(win),
        "servers" => open_servers(win),
        _ => return false,
    }
    true
}

pub fn open(win: &Window) {
    let holder = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let fill: Rc<dyn Fn()> = {
        let (holder, win) = (holder.clone(), win.clone());
        Rc::new(move || {
            while let Some(c) = holder.first_child() {
                holder.remove(&c);
                crate::ui::release::removed(&c);
            }
            holder.append(&content(&win));
        })
    };
    fill();
    let (page, _) = widgets::page(t("Settings"), &widgets::scroll(&holder));
    // The lock may have been turned on or off on a PIN screen: show it as it is now.
    let f2 = fill.clone();
    page.connect_showing(move |_| f2());
    win.push(&page);
}

/// The lock-again choices (LockTimeout).
pub fn lock_timeouts() -> Vec<(String, String)> {
    vec![
        ("IMMEDIATELY".to_string(), t("As soon as you leave the app").to_string()),
        ("MINUTE_1".into(), t("After 1 minute away").into()),
        ("MINUTES_5".into(), t("After 5 minutes away").into()),
        ("MINUTES_15".into(), t("After 15 minutes away").into()),
        ("HOUR_1".into(), t("After 1 hour away").into()),
        ("RESTART".into(), t("Only when the app restarts").into()),
    ]
}

pub fn backup_age(days: u32) -> String {
    p("{n} day", "{n} days", days as i64, &[])
}

fn content(win: &Window) -> gtk::Box {
    let body = widgets::column();
    let s = prefs::load();

    let g = Group::new(Some(t("Notifications")));
    let w = win.clone();
    let blocked = s.needs_background_sign_in() && !crate::notify::can_post();
    g.add(&widgets::nav_row(
        t("Notifications"),
        Some(if blocked { t("Notifications are blocked: tap to allow them") } else { t("Background checks, push from TrueNAS, what to notify about") }),
        Some("preferences-system-notifications-symbolic"),
        move || crate::ui::notifications::open(&w),
    ));
    body.append(&g.root);

    let g = Group::new(Some(t("Appearance")));
    g.add(&widgets::choice_row(
        win,
        t("Theme"),
        Some("weather-clear-night-symbolic"),
        vec![("system".to_string(), t("Follow system").to_string()), ("light".into(), t("Light").into()), ("dark".into(), t("Dark").into()), ("black".into(), t("Pure black").into())],
        s.theme.clone(),
        |v| {
            prefs::update(|p| p.theme = v.clone());
            crate::theme::apply(&v);
        },
    ));
    g.add(&widgets::switch_row(t("Colour from wallpaper"), Some(t("Use your wallpaper's colour as the accent instead of this app's own")), None, s.wallpaper_colour, |on| {
        let p = prefs::update(|p| p.wallpaper_colour = on);
        crate::theme::set_options(p.wallpaper_colour, p.reduce_transparency);
    }));
    g.add(&widgets::switch_row(t("Reduce transparency"), Some(t("Solid panels instead of glass, nothing blurred")), None, s.reduce_transparency, |on| {
        let p = prefs::update(|p| p.reduce_transparency = on);
        crate::theme::set_options(p.wallpaper_colour, p.reduce_transparency);
    }));
    body.append(&g.root);

    let lock_on = lock::enabled();
    let footer = if lock_on && s.needs_background_sign_in() {
        t("Background checks for notifications are on, so they can still sign in while TrueCtrl is locked: your API keys and passwords are then only encrypted with a key in your keyring, as without the app lock. Turn off background checks, push and disk health in Notifications to keep them sealed with your PIN too.")
    } else {
        t("While TrueCtrl is locked, your saved API keys and passwords stay encrypted with your PIN and the connection to TrueNAS is closed.")
    };
    let g = Group::new(Some(t("Privacy and security"))).with_footer(footer);
    let w = win.clone();
    let sw = widgets::switch_row(t("App lock"), Some(t("Ask for an app PIN (and optionally your fingerprint) to open TrueCtrl. Separate from your phone's PIN")), Some("system-lock-screen-symbolic"), lock_on, move |on| {
        if on == lock::enabled() {
            return;
        }
        lock_ui::pin_request(&w, if on { lock_ui::Request::Enable } else { lock_ui::Request::Disable }, || {});
    });
    g.add(&sw);
    // Back on Settings without finishing the PIN screen: the switch shows the real state.
    sw.connect_map(|r| r.set_active(lock::enabled()));
    if lock_on {
        let w = win.clone();
        g.add(&widgets::nav_row(t("Change app PIN"), Some(&f("At least {a0} digits, separate from your phone's PIN", &[("a0", &lock::PIN_MIN)])), Some("dialog-password-symbolic"), move || lock_ui::pin_request(&w, lock_ui::Request::Change, || {})));
        let w = win.clone();
        let bio = widgets::switch_row(t("Unlock with fingerprint"), Some(t("Your fingerprint, checked by the phone itself. The PIN is still needed after a restart and every 72 hours")), Some("auth-fingerprint-symbolic"), lock::biometric_enabled(), move |on| {
            if on == lock::biometric_enabled() {
                return;
            }
            if !on {
                lock::disable_biometric();
                return;
            }
            let w2 = w.clone();
            lock_ui::turn_on_finger(&w, move |_| {
                // (Settings was built again when the PIN page closed: this once more, with the switch as it is.)
                if let Some(p) = w2.nav().visible_page() {
                    p.emit_by_name::<()>("showing", &[]);
                }
            });
        });
        // Left without the PIN: the switch shows the real state again.
        bio.connect_map(|r| r.set_active(lock::biometric_enabled()));
        g.add(&bio);
        // Without a reader or an enrolled finger, say so.
        let b2 = bio.clone();
        rt::spawn_local(async move {
            if !crate::data::fprint::available().await && !lock::biometric_enabled() {
                b2.set_subtitle(t("Set up a fingerprint on this phone first"));
            }
        });
        g.add(&widgets::choice_row(win, t("Lock again"), Some("alarm-symbolic"), lock_timeouts(), s.lock_timeout.clone(), |v| {
            prefs::update(|p| p.lock_timeout = v);
        }));
    }
    body.append(&g.root);

    let g = Group::new(Some(t("Warnings")));
    g.add(&widgets::choice_row(win, t("Pool usage warning"), Some("drive-harddisk-symbolic"), [70u32, 75, 80, 85, 90, 95].iter().map(|v| (*v, f("From {a0}% full", &[("a0", v)]))).collect(), s.pool_warn_percent, |v| {
        prefs::update(|p| p.pool_warn_percent = v);
    }));
    g.add(&widgets::choice_row(win, t("Warn when a backup is older than"), Some("document-open-recent-symbolic"), [1u32, 2, 3, 7, 14, 30].iter().map(|v| (*v, backup_age(*v))).collect(), s.backup_max_age_days, |v| {
        prefs::update(|p| p.backup_max_age_days = v);
    }));
    body.append(&g.root);

    body.append(&file::group(win));
    body
}

/// What a saved server is like, for its subtitle: how it signs in, its version and its certificate.
fn server_summary(s: &servers::Server) -> String {
    let mut sub = vec![crate::ui::you::auth_summary(s)];
    if !s.tn_version.is_empty() {
        sub.push(f("TrueNAS {a0}", &[("a0", &s.tn_version)]));
    }
    // The sign-in travels unencrypted: say so where the server is shown.
    sub.push(if s.is_plain_http() {
        t("Not encrypted (HTTP)").into()
    } else if s.cert_pin.is_empty() {
        t("Certificate trusted by your phone").into()
    } else {
        t("Pinned certificate").into()
    });
    sub.join("  ·  ")
}

/// All saved servers: switch between them, change one, set read-only mode, or remove one.
pub fn open_servers(win: &Window) {
    let holder = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let fill: Rc<dyn Fn()> = {
        let (holder, win) = (holder.clone(), win.clone());
        Rc::new(move || {
            while let Some(c) = holder.first_child() {
                holder.remove(&c);
                crate::ui::release::removed(&c);
            }
            holder.append(&servers_content(&win));
        })
    };
    fill();
    let f2 = fill.clone();
    servers::watch(&holder, move || f2());
    let f3 = fill.clone();
    session::watch_active(&holder, move || f3());
    let (page, _) = widgets::page(t("Servers"), &widgets::scroll(&holder));
    win.push(&page);
}

fn servers_content(win: &Window) -> gtk::Box {
    let body = widgets::column();
    let active = session::active().map(|s| s.id).unwrap_or_default();
    for s in servers::all() {
        let is_active = s.id == active;
        let g = Group::new(Some(&s.name));
        let r = widgets::row(s.url.trim_start_matches("https://"), Some(&server_summary(&s)), Some("drive-multidisk-symbolic"));
        if is_active {
            let i = gtk::Image::from_icon_name("object-select-symbolic");
            i.add_css_class("accent-text");
            i.set_tooltip_text(Some(t("In use")));
            r.add_suffix(&i);
        }
        g.add(&r);
        if !is_active {
            let id = s.id.clone();
            g.add(&widgets::button_row(t("Switch to this server"), None, Some("view-refresh-symbolic"), move || session::switch_to(&id)));
        }
        let (id, w) = (s.id.clone(), win.clone());
        g.add(&widgets::switch_row(t("Read-only mode"), Some(t("Hide every action that changes something on this server")), Some("view-reveal-symbolic"), s.read_only, move |on| {
            if let Err(e) = servers::update(&id, |s| s.read_only = on) {
                w.toast(&crate::ui::util::humanize(&e));
            }
        }));
        let (id, w) = (s.id.clone(), win.clone());
        g.add(&widgets::nav_row(t("Change address or sign-in"), None, Some("document-edit-symbolic"), move || crate::ui::setup::open_edit(&w, &id)));
        let (id, w, name) = (s.id.clone(), win.clone(), s.name.clone());
        let rm = widgets::button_row(t("Remove server"), None, Some("user-trash-symbolic"), move || {
            let (id, w2) = (id.clone(), w.clone());
            widgets::confirm(&w, &f("Remove {a0}?", &[("a0", &name)]), Some(t("TrueCtrl forgets this server and deletes its saved API key or password from the phone. Nothing changes on the server itself.")), t("Remove"), true, move || {
                let (id, w2) = (id.clone(), w2.clone());
                rt::spawn_local(async move {
                    let told = crate::notify::told(&id).await;
                    match servers::remove(&id) {
                        Ok(()) => {
                            crate::notify::withdraw_told(&id, &told);
                            session::changed();
                        }
                        Err(e) => w2.toast(&crate::ui::util::humanize(&e)),
                    }
                });
            });
        });
        rm.add_css_class("error-text");
        g.add(&rm);
        body.append(&g.root);
    }
    let g = Group::new(None);
    let w = win.clone();
    g.add(&widgets::nav_row(t("Add server"), None, Some("list-add-symbolic"), move || crate::ui::setup::open_add(&w)));
    body.append(&g.root);
    body
}
