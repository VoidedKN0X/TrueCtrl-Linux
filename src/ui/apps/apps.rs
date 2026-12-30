// SPDX-License-Identifier: GPL-3.0-only
//! Installed apps (AppsScreen.kt): state, version, upgrades, web UI links, start/stop/redeploy/
//! upgrade/uninstall, and each container's logs. Polled every 10 seconds while on screen.

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;

use crate::api::apps::{self as api, AppDetail, AppVerb};
use crate::data::session;
use crate::i18n::{f, p, t};
use crate::rt;
use crate::ui::{parts, widgets};
use crate::ui::window::Window;

struct Screen {
    win: Window,
    holder: gtk::Box,
    apps: RefCell<Option<Vec<AppDetail>>>,
    error: RefCell<Option<String>>,
    busy: RefCell<HashSet<String>>,
    /// An app whose actions open once the list has loaded (the `app/<name>` target).
    pending_sheet: RefCell<Option<String>>,
    /// What the list was last built from.
    last: RefCell<String>,
}

pub fn open(win: &Window, sheet_for: Option<String>) {
    let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
    content.append(&parts::connection_banner(win));
    let holder = gtk::Box::new(gtk::Orientation::Vertical, 0);
    holder.set_vexpand(true);
    content.append(&holder);
    let (page, header) = widgets::page(t("Apps"), &content);
    let s = Rc::new(Screen {
        win: win.clone(),
        holder: holder.clone(),
        apps: RefCell::new(None),
        error: RefCell::new(None),
        busy: RefCell::new(HashSet::new()),
        pending_sheet: RefCell::new(sheet_for),
        last: RefCell::new(String::new()),
    });
    let s2 = s.clone();
    header.pack_end(&widgets::icon_button("view-refresh-symbolic", t("Refresh"), move |_| {
        let s = s2.clone();
        rt::spawn_local(async move {
            load(&s).await;
        });
    }));
    s.render();
    let s2 = s.clone();
    parts::poll(&holder, 10, 120, move || {
        let s = s2.clone();
        async move { if session::access().connected { load(&s).await } else { false } }
    });
    let s2 = s.clone();
    session::on_connected(&holder, move || {
        let s = s2.clone();
        rt::spawn_local(async move {
            load(&s).await;
        });
    });
    let s2 = s.clone();
    session::watch_active(&holder, move || {
        s2.apps.replace(None);
        s2.error.replace(None);
        s2.render();
    });
    let s2 = s.clone();
    super::updates::watch(&holder, move || s2.render());
    win.push(&page);
}

async fn load(s: &Rc<Screen>) -> bool {
    let r = match session::require() {
        Ok(c) => rt::run(async move { api::apps(&c).await.map_err(anyhow::Error::new) }).await,
        Err(e) => Err(e),
    };
    let ok = r.is_ok();
    match r {
        Ok(list) => {
            s.apps.replace(Some(list));
            s.error.replace(None);
        }
        Err(e) => {
            s.error.replace(Some(crate::ui::util::humanize(&e)));
        }
    }
    s.render();
    if ok {
        if let Some(name) = s.pending_sheet.take() {
            if let Some(app) = s.apps.borrow().as_ref().and_then(|l| l.iter().find(|a| a.name == name).cloned()) {
                let s2 = s.clone();
                glib::idle_add_local_once(move || s2.sheet(&app));
            }
        }
    }
    ok
}

impl Screen {
    fn render(self: &Rc<Self>) {
        // Polling every 10 s: only rebuild when something shown changed.
        let run = super::updates::runner().run.borrow().clone();
        let key = format!(
            "{:?}|{:?}|{:?}|{:?}|{}|{}",
            self.apps.borrow(),
            self.error.borrow(),
            self.busy.borrow(),
            run.as_ref().map(|r| (r.running, r.done() + r.failed(), r.items.len())),
            session::can_write(&["APPS_WRITE"]),
            session::has("app.available"),
        );
        if self.last.replace(key.clone()) == key {
            return;
        }
        let restore = super::clear_keep_scroll(&self.holder);
        let can_browse = session::has("app.available");
        let icon = "view-app-grid-symbolic";
        let apps = self.apps.borrow().clone();
        let Some(list) = apps else {
            let w: gtk::Widget = match self.error.borrow().as_ref() {
                Some(e) => widgets::empty(icon, t("Couldn't load apps"), Some(e)).upcast(),
                None => widgets::empty(icon, t("Loading…"), None).upcast(),
            };
            w.set_vexpand(true);
            self.holder.append(&w);
            return;
        };
        if list.is_empty() {
            let w = if can_browse {
                let win = self.win.clone();
                widgets::empty_with_button(icon, t("No apps"), Some(t("No apps are installed on this server.")), t("Browse the app catalog"), move || super::open_catalog(&win))
            } else {
                widgets::empty(icon, t("No apps"), Some(t("No apps are installed on this server.")))
            };
            w.set_vexpand(true);
            self.holder.append(&w);
            return;
        }
        let body = widgets::column();
        let upgradable = list.iter().filter(|a| a.upgrade_available).count() as i64;
        let running = run.as_ref().is_some_and(|r| r.running);
        if (upgradable > 0 && session::has("app.upgrade")) || running {
            let g = widgets::Group::new(None);
            let sub = match run.as_ref().filter(|r| r.running) {
                Some(r) => t("Updating apps: {a0} of {a1} done").replace("{a0}", &(r.done() + r.failed()).to_string()).replace("{a1}", &r.items.len().to_string()),
                None => p("{n} upgrade", "{n} upgrades", upgradable, &[]),
            };
            let win = self.win.clone();
            let r = widgets::button_row(t("Update all apps"), Some(&sub), Some("software-update-available-symbolic"), move || super::open_app_updates(&win));
            if running {
                r.add_suffix(&super::row_spinner());
            } else {
                r.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
            }
            g.add(&r);
            body.append(&g.root);
        }
        let g = widgets::Group::new(None);
        if !session::can_write(&["APPS_WRITE"]) {
            g.set_footer(Some(super::role_hint(t("Starting, stopping and upgrading apps needs the Apps Write role."))));
        }
        let busy = self.busy.borrow().clone();
        for app in &list {
            let mut sub = vec![super::state_label(&app.state)];
            if !app.version.trim().is_empty() {
                sub.push(app.version.clone());
            }
            if app.upgrade_available {
                sub.push(upgrade_label(app.latest_version.as_deref()));
            }
            if app.image_updates {
                sub.push(t("Image updates").into());
            }
            let r = widgets::row(&app.name, Some(&sub.join("  ·  ")), None);
            if let Some(c) = super::state_class(&app.state) {
                r.add_css_class(c);
            }
            if busy.contains(&app.name) {
                r.add_suffix(&super::row_spinner());
            } else {
                r.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
            }
            r.set_activatable(true);
            let (s, a) = (self.clone(), app.clone());
            r.connect_activated(move |_| s.sheet(&a));
            g.add(&r);
        }
        body.append(&g.root);
        if can_browse {
            let g = widgets::Group::new(None);
            let win = self.win.clone();
            g.add(&widgets::nav_row(t("Browse the app catalog"), Some(t("Browse and install TrueNAS apps")), Some("system-software-install-symbolic"), move || super::open_catalog(&win)));
            body.append(&g.root);
        }
        self.holder.append(&widgets::scroll(&body));
        restore();
    }

    /// The app's actions (the bottom sheet).
    fn sheet(self: &Rc<Self>, app: &AppDetail) {
        // The newest copy of the app, if the list was reloaded meanwhile.
        let app = self.apps.borrow().as_ref().and_then(|l| l.iter().find(|a| a.name == app.name).cloned()).unwrap_or_else(|| app.clone());
        let d = adw::Dialog::builder().title(&app.name).content_width(420).build();
        let body = gtk::Box::new(gtk::Orientation::Vertical, 8);
        body.set_margin_start(12);
        body.set_margin_end(12);
        body.set_margin_bottom(18);
        let mut sub = vec![super::state_label(&app.state)];
        if !app.version.trim().is_empty() {
            sub.push(app.version.clone());
        }
        let sl = widgets::text(&sub.join("  ·  "), &["dim-label"]);
        sl.set_margin_start(12);
        body.append(&sl);
        let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
        let idle = !self.busy.borrow().contains(&app.name);
        let can_write = session::can_write(&["APPS_WRITE"]);
        let can_uninstall = can_write && session::has("app.delete");
        let add = |title: &str, subtitle: Option<&str>, icon: &str, on: Box<dyn Fn()>| {
            let d = d.clone();
            let r = widgets::button_row(title, subtitle, Some(icon), move || {
                d.close();
                on();
            });
            list.append(&r);
            r
        };
        for (name, url) in &app.portals {
            // Only web addresses: the server decides what's in this list.
            let Some(u) = api::web_url(url) else { continue };
            let win = self.win.clone();
            add(&f("Open {a0}", &[("a0", name)]), Some(url), "web-browser-symbolic", Box::new(move || widgets::open_url(&win, &u)));
        }
        if can_write && idle {
            match app.state.as_str() {
                "STOPPED" | "CRASHED" => {
                    let (s, a) = (self.clone(), app.clone());
                    add(t("Start"), None, "media-playback-start-symbolic", Box::new(move || s.run(&a, AppVerb::Start)));
                }
                "RUNNING" | "DEPLOYING" => {
                    let (s, a) = (self.clone(), app.clone());
                    add(t("Stop"), None, "media-playback-stop-symbolic", Box::new(move || s.confirm(&a, AppVerb::Stop)));
                }
                _ => {}
            }
            if app.state != "STOPPING" {
                let (s, a) = (self.clone(), app.clone());
                add(t("Redeploy"), Some(t("Pull newer images and restart")), "view-refresh-symbolic", Box::new(move || s.confirm(&a, AppVerb::Redeploy)));
            }
            if app.upgrade_available {
                let (s, a) = (self.clone(), app.clone());
                let sub = upgrade_label(app.latest_version.as_deref());
                add(t("Upgrade"), Some(&sub), "software-update-available-symbolic", Box::new(move || s.confirm(&a, AppVerb::Upgrade)));
            }
        }
        if can_write && idle && !app.custom_app && session::has("app.update") {
            let (win, n) = (self.win.clone(), app.name.clone());
            let r = add(t("Change settings"), Some(t("Ports, storage and the rest of its form")), "document-edit-symbolic", Box::new(move || super::edit::open(&win, &n)));
            r.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
        }
        // TrueNAS refuses this for a stopped app.
        if can_write && idle && !app.custom_app && app.state != "STOPPED" && app.state != "STOPPING" && session::has("app.rollback") {
            let (s, n) = (self.clone(), app.name.clone());
            add(t("Go back to an earlier version"), Some(t("After an upgrade that went wrong")), "edit-undo-symbolic", Box::new(move || s.roll_back(&n)));
        }
        if can_uninstall && idle {
            let (s, a) = (self.clone(), app.clone());
            let r = add(t("Uninstall"), Some(t("Remove the app and its images")), "edit-delete-symbolic", Box::new(move || s.uninstall(&a)));
            r.add_css_class("apps-title-critical");
            r.add_css_class("apps-icon-critical");
        }
        for ct in &app.containers {
            let label = if ct.service.trim().is_empty() { ct.id.chars().take(12).collect() } else { ct.service.clone() };
            let sub: Vec<&str> = [ct.state.as_str(), ct.image.as_str()].into_iter().filter(|x| !x.trim().is_empty()).collect();
            let (win, a, c, sv) = (self.win.clone(), app.name.clone(), ct.id.clone(), ct.service.clone());
            let r = add(&f("Logs: {a0}", &[("a0", &label)]), Some(&sub.join("  ·  ")), "text-x-generic-symbolic", Box::new(move || super::logs::open(&win, &a, &c, &sv)));
            r.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
        }
        if list.first_child().is_some() {
            body.append(&list);
        }
        let sc = gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).propagate_natural_height(true).max_content_height(600).child(&body).build();
        let tv = adw::ToolbarView::new();
        tv.add_top_bar(&adw::HeaderBar::new());
        tv.set_content(Some(&sc));
        d.set_child(Some(&tv));
        d.present(Some(self.win.widget()));
    }

    fn confirm(self: &Rc<Self>, app: &AppDetail, verb: AppVerb) {
        let (title, body, label) = match verb {
            AppVerb::Stop => (f("Stop {a0}?", &[("a0", &app.name)]), t("The app stops until you start it again. Anything using it loses access."), t("Stop")),
            AppVerb::Redeploy => (f("Redeploy {a0}?", &[("a0", &app.name)]), t("The app is stopped, its images are pulled again and it's started with its current settings."), t("Redeploy")),
            _ => (
                f("Upgrade {a0}?", &[("a0", &app.name)]),
                t("The app is upgraded to the latest version and restarted. Upgrades can't always be undone; TrueNAS may keep a snapshot of the app's data if it's set to."),
                t("Upgrade"),
            ),
        };
        let (s, a) = (self.clone(), app.clone());
        widgets::confirm(&self.win, &title, Some(body), label, verb == AppVerb::Stop, move || s.run(&a, verb));
    }

    fn roll_back(self: &Rc<Self>, name: &str) {
        let (s, name2) = (self.clone(), name.to_string());
        super::edit::roll_back(&self.win, name, move |version, data| {
            let (s, name) = (s.clone(), name2.clone());
            s.set_busy(&name, true);
            rt::spawn_local(async move {
                let (n2, v2) = (name.clone(), version.clone());
                let r = match session::require() {
                    Ok(c) => rt::run(async move { api::roll_back(&c, &n2, &v2, data).await.map_err(anyhow::Error::new) }).await,
                    Err(e) => Err(e),
                };
                match r {
                    Ok(()) => {
                        load(&s).await;
                        s.win.toast(&f("{a0} is back on {a1}", &[("a0", &name), ("a1", &version)]));
                    }
                    Err(e) => s.win.toast(&crate::ui::util::humanize(&e)),
                }
                s.set_busy(&name, false);
            });
        });
    }

    fn set_busy(self: &Rc<Self>, name: &str, on: bool) {
        if on {
            self.busy.borrow_mut().insert(name.to_string());
        } else {
            self.busy.borrow_mut().remove(name);
        }
        self.render();
    }

    fn run(self: &Rc<Self>, app: &AppDetail, verb: AppVerb) {
        let name = app.name.clone();
        self.set_busy(&name, true);
        let s = self.clone();
        rt::spawn_local(async move {
            let n2 = name.clone();
            let r = match session::require() {
                Ok(c) => rt::run(async move { api::app(&c, &n2, verb).await.map_err(anyhow::Error::new) }).await,
                Err(e) => Err(e),
            };
            match r {
                Ok(()) => {
                    load(&s).await;
                    let done = match verb {
                        AppVerb::Start => f("{a0} started", &[("a0", &name)]),
                        AppVerb::Stop => f("{a0} stopped", &[("a0", &name)]),
                        AppVerb::Redeploy => f("{a0} redeployed", &[("a0", &name)]),
                        AppVerb::Upgrade => f("{a0} upgraded", &[("a0", &name)]),
                    };
                    s.win.toast(&done);
                }
                Err(e) => s.win.toast(&crate::ui::util::humanize(&e)),
            }
            s.set_busy(&name, false);
        });
    }

    /// Asks before uninstalling, with "Also delete its ix-volumes" off by default. With it on, the
    /// app's name has to be typed, as that data can't be brought back.
    fn uninstall(self: &Rc<Self>, app: &AppDetail) {
        let body = if app.custom_app {
            t("This custom app's containers and images are removed. Host paths you gave it aren't touched.")
        } else {
            t("The app's containers and images are removed. Host paths you gave it aren't touched.")
        };
        let d = adw::AlertDialog::new(Some(&f("Uninstall {a0}?", &[("a0", &app.name)])), Some(body));
        let extra = gtk::Box::new(gtk::Orientation::Vertical, 8);
        let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
        let sw = adw::SwitchRow::builder()
            .title(t("Also delete its ix-volumes"))
            .subtitle(t("The data TrueNAS created for this app (its ixVolume storage). Deleted for good; it can't be recovered."))
            .build();
        list.append(&sw);
        extra.append(&list);
        let typed_label = widgets::text(&f("Type {a0} to confirm:", &[("a0", &app.name)]), &[]);
        let entry = gtk::Entry::builder().input_purpose(gtk::InputPurpose::FreeForm).build();
        entry.add_css_class("code");
        entry.update_property(&[gtk::accessible::Property::Label(&typed_label.label())]);
        entry.set_input_hints(gtk::InputHints::NO_SPELLCHECK | gtk::InputHints::LOWERCASE);
        typed_label.set_visible(false);
        entry.set_visible(false);
        extra.append(&typed_label);
        extra.append(&entry);
        d.set_extra_child(Some(&extra));
        d.add_responses(&[("cancel", t("Cancel")), ("ok", t("Uninstall"))]);
        d.set_response_appearance("ok", adw::ResponseAppearance::Destructive);
        d.set_default_response(Some("cancel"));
        d.set_close_response("cancel");
        let name = app.name.clone();
        let check = {
            let (d, sw, entry, name) = (d.clone(), sw.clone(), entry.clone(), name.clone());
            move || {
                let ok = !sw.is_active() || entry.text().as_str() == name;
                d.set_response_enabled("ok", ok);
            }
        };
        let check = Rc::new(check);
        let (c2, tl, en) = (check.clone(), typed_label.clone(), entry.clone());
        sw.connect_active_notify(move |sw| {
            tl.set_visible(sw.is_active());
            en.set_visible(sw.is_active());
            if sw.is_active() {
                en.grab_focus();
            }
            c2();
        });
        let c2 = check.clone();
        entry.connect_changed(move |_| c2());
        let (s, sw2) = (self.clone(), sw.clone());
        d.connect_response(None, move |_, r| {
            if r == "ok" {
                s.do_uninstall(&name, sw2.is_active());
            }
        });
        d.connect_map(|d| crate::ui::widgets::whole_buttons(d.upcast_ref()));
        d.present(Some(self.win.widget()));
    }

    fn do_uninstall(self: &Rc<Self>, name: &str, remove_volumes: bool) {
        let name = name.to_string();
        self.set_busy(&name, true);
        let s = self.clone();
        rt::spawn_local(async move {
            let n2 = name.clone();
            let r = match session::require() {
                Ok(c) => rt::run(async move { api::uninstall(&c, &n2, remove_volumes).await.map_err(anyhow::Error::new) }).await,
                Err(e) => Err(e),
            };
            match r {
                Ok(()) => {
                    api::catalog::forget();
                    load(&s).await;
                    s.win.toast(&f("{a0} uninstalled", &[("a0", &name)]));
                }
                Err(e) => s.win.toast(&crate::ui::util::humanize(&e)),
            }
            s.set_busy(&name, false);
        });
    }
}

/// "Upgrade to 1.2.3", or "Upgrade available" when TrueNAS doesn't say which version.
fn upgrade_label(latest: Option<&str>) -> String {
    match latest.map(str::trim).filter(|v| !v.is_empty()) {
        Some(v) => f("Upgrade to {a0}", &[("a0", &v)]),
        None => t("Upgrade available").to_string(),
    }
}
