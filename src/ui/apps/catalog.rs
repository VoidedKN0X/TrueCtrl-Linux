// SPDX-License-Identifier: GPL-3.0-only
//! The TrueNAS app catalog (CatalogScreen.kt): search, categories, and the way in to an app's page
//! (CatalogAppScreen): what it is, its version and train, links, optional icon and screenshots, and
//! Install.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;

use crate::api::apps::catalog::{self as api, CatalogApp, CatalogDetail};
use crate::data::session;
use crate::i18n::{f, t};
use crate::rt;
use crate::ui::{parts, widgets};
use crate::ui::window::Window;

/// Catalog categories are lowercase ids like "media" or "home-automation".
fn category_label(cat: &str) -> String {
    let s = cat.replace(['-', '_'], " ");
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

struct Screen {
    win: Window,
    apps: RefCell<Option<Vec<CatalogApp>>>,
    categories: RefCell<Vec<String>>,
    error: RefCell<Option<String>>,
    query: RefCell<String>,
    category: RefCell<Option<String>>,
    chips_holder: gtk::Box,
    holder: gtk::Box,
    /// The list's rows (in catalog order) and the group they're in.
    list: RefCell<Option<(widgets::Group, Vec<adw::ActionRow>)>>,
    empty: RefCell<Option<gtk::Widget>>,
}

pub fn open(win: &Window) {
    let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
    content.append(&parts::connection_banner(win));
    let search = gtk::SearchEntry::builder().placeholder_text(t("Search apps")).build();
    crate::ui::hint::fits(&search);
    search.update_property(&[gtk::accessible::Property::Label(t("Search apps"))]);
    search.set_margin_start(12);
    search.set_margin_end(12);
    search.set_margin_top(4);
    search.set_margin_bottom(4);
    content.append(&search);
    let chips_holder = gtk::Box::new(gtk::Orientation::Vertical, 0);
    content.append(&chips_holder);
    let holder = gtk::Box::new(gtk::Orientation::Vertical, 0);
    holder.set_vexpand(true);
    content.append(&holder);
    let (page, header) = widgets::page(t("App catalog"), &content);
    let server = session::active().map(|s| s.id).unwrap_or_default();
    let s = Rc::new(Screen {
        win: win.clone(),
        apps: RefCell::new(api::cached(&server)),
        categories: RefCell::new(vec![]),
        error: RefCell::new(None),
        query: RefCell::new(String::new()),
        category: RefCell::new(None),
        chips_holder,
        holder: holder.clone(),
        list: RefCell::new(None),
        empty: RefCell::new(None),
    });
    let s2 = s.clone();
    search.connect_search_changed(move |e| {
        s2.query.replace(e.text().to_string());
        s2.filter();
    });
    let s2 = s.clone();
    header.pack_end(&widgets::icon_button("view-refresh-symbolic", t("Refresh"), move |_| {
        let s = s2.clone();
        rt::spawn_local(async move { load(&s).await });
    }));
    s.render();
    if session::access().connected {
        let s2 = s.clone();
        rt::spawn_local(async move { load(&s2).await });
    }
    let s2 = s.clone();
    session::on_connected(&holder, move || {
        let s = s2.clone();
        rt::spawn_local(async move { load(&s).await });
    });
    let s2 = s.clone();
    session::watch_active(&holder, move || {
        let server = session::active().map(|s| s.id).unwrap_or_default();
        s2.apps.replace(api::cached(&server));
        s2.categories.replace(vec![]);
        s2.render();
    });
    win.push(&page);
}

async fn load(s: &Rc<Screen>) {
    let r = match session::require() {
        Ok(c) => {
            rt::run(async move {
                let apps = api::available(&c).await?;
                let cats = api::categories(&c).await;
                Ok::<_, crate::api::TnError>((apps, cats))
            })
            .await
        }
        Err(e) => {
            s.error.replace(Some(crate::ui::util::humanize(&e)));
            s.render();
            return;
        }
    };
    match r {
        Ok((apps, cats)) => {
            let cats = if cats.is_empty() {
                let mut all: Vec<String> = apps.iter().flat_map(|a| a.categories.clone()).collect();
                all.sort();
                all.dedup();
                all
            } else {
                cats
            };
            s.apps.replace(Some(apps));
            s.categories.replace(cats);
            s.error.replace(None);
        }
        Err(e) => {
            s.error.replace(Some(crate::ui::util::humanize(&anyhow::Error::new(e))));
        }
    }
    s.render();
}

impl Screen {
    fn render(self: &Rc<Self>) {
        // Category chips.
        while let Some(c) = self.chips_holder.first_child() {
            self.chips_holder.remove(&c);
            crate::ui::release::removed(&c);
        }
        let cats = self.categories.borrow().clone();
        if !cats.is_empty() {
            let current = self.category.borrow().clone();
            if current.as_ref().is_some_and(|c| !cats.contains(c)) {
                self.category.replace(None);
            }
            let mut items: Vec<(Option<String>, String)> = vec![(None, t("All").to_string())];
            items.extend(cats.iter().map(|c| (Some(c.clone()), category_label(c))));
            let s = self.clone();
            self.chips_holder.append(&widgets::chips(items, Some(self.category.borrow().clone()), move |c| {
                s.category.replace(c);
                s.filter();
            }));
        }
        let restore = super::clear_keep_scroll(&self.holder);
        self.list.replace(None);
        self.empty.replace(None);
        let apps = self.apps.borrow().clone();
        let icon = "view-app-grid-symbolic";
        let Some(apps) = apps else {
            let w: gtk::Widget = match self.error.borrow().as_ref() {
                Some(e) => widgets::empty(icon, t("Couldn't load the catalog"), Some(e)).upcast(),
                None => widgets::empty(icon, t("Loading…"), Some(t("The first time after TrueNAS starts, it syncs the catalog first. That can take a minute."))).upcast(),
            };
            w.set_vexpand(true);
            self.holder.append(&w);
            return;
        };
        let body = widgets::column();
        let g = widgets::Group::new(None);
        let mut rows = vec![];
        for a in &apps {
            let mut meta = vec![];
            if let Some(v) = &a.app_version {
                meta.push(v.clone());
            }
            if a.train != "stable" {
                meta.push(a.train.clone());
            }
            if a.installed {
                meta.push(t("Installed").into());
            }
            let mut sub = vec![];
            if !a.description.trim().is_empty() {
                sub.push(a.description.clone());
            }
            if !meta.is_empty() {
                sub.push(meta.join("  ·  "));
            }
            let (win, name, train) = (self.win.clone(), a.name.clone(), a.train.clone());
            let r = widgets::nav_row(&a.title, Some(&sub.join("\n")), None, move || open_app(&win, &name, &train));
            g.add(&r);
            rows.push(r);
        }
        body.append(&g.root);
        let none = widgets::empty("system-search-symbolic", t("No apps found"), Some(t("Try another search or category.")));
        none.set_vexpand(true);
        self.holder.append(&none);
        self.holder.append(&widgets::scroll(&body));
        self.list.replace(Some((g, rows)));
        self.empty.replace(Some(none.upcast()));
        self.filter();
        restore();
    }

    /// Shows the rows matching the search text and the category.
    fn filter(&self) {
        let apps = self.apps.borrow();
        let (Some(apps), Some((g, rows))) = (apps.as_ref(), self.list.borrow().clone()) else { return };
        let q = self.query.borrow().trim().to_lowercase();
        let cat = self.category.borrow().clone();
        let mut shown = 0;
        for (a, r) in apps.iter().zip(rows.iter()) {
            let on = a.matches(&q, cat.as_deref());
            r.set_visible(on);
            if on {
                shown += 1;
            }
        }
        g.set_footer(Some(&f("{a0} apps from the trains your TrueNAS is set to use (Apps, Settings in the web UI).", &[("a0", &shown)])));
        if let Some(scroll) = g.root.ancestor(gtk::ScrolledWindow::static_type()) {
            scroll.set_visible(shown > 0);
        }
        let e = self.empty.borrow().clone();
        if let Some(e) = &e {
            e.set_visible(shown == 0);
        }
    }
}

// ---------------------------------------------------------------- one app

struct AppPage {
    win: Window,
    page: adw::NavigationPage,
    name: String,
    train: String,
    holder: gtk::Box,
    detail: RefCell<Option<CatalogDetail>>,
    error: RefCell<Option<String>>,
    /// Icons and screenshots come from the catalog's own servers, not from TrueNAS: only loaded when asked.
    show_images: Cell<bool>,
}

pub fn open_app(win: &Window, name: &str, train: &str) {
    let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
    content.append(&parts::connection_banner(win));
    let holder = gtk::Box::new(gtk::Orientation::Vertical, 0);
    holder.set_vexpand(true);
    content.append(&holder);
    let (page, _header) = widgets::page(name, &content);
    let s = Rc::new(AppPage {
        win: win.clone(),
        page: page.clone(),
        name: name.to_string(),
        train: train.to_string(),
        holder: holder.clone(),
        detail: RefCell::new(None),
        error: RefCell::new(None),
        show_images: Cell::new(false),
    });
    s.render();
    if session::access().connected {
        let s2 = s.clone();
        rt::spawn_local(async move { s2.load().await });
    }
    let s2 = s.clone();
    session::on_connected(&holder, move || {
        let s = s2.clone();
        rt::spawn_local(async move { s.load().await });
    });
    let s2 = s.clone();
    session::watch_access(&holder, move || s2.render());
    win.push(&page);
}

impl AppPage {
    async fn load(self: &Rc<Self>) {
        let (name, train) = (self.name.clone(), self.train.clone());
        let r = match session::require() {
            Ok(c) => rt::run(async move { api::details(&c, &name, &train).await.map_err(anyhow::Error::new) }).await,
            Err(e) => Err(e),
        };
        match r {
            Ok(d) => {
                self.detail.replace(d);
                self.error.replace(None);
            }
            Err(e) => {
                self.error.replace(Some(crate::ui::util::humanize(&e)));
            }
        }
        self.render();
    }

    fn render(self: &Rc<Self>) {
        let restore = super::clear_keep_scroll(&self.holder);
        let server = session::active().map(|s| s.id).unwrap_or_default();
        let summary = api::cached(&server).and_then(|l| l.into_iter().find(|a| a.name == self.name && a.train == self.train));
        let detail = self.detail.borrow().clone();
        let app = detail.as_ref().map(|d| d.app.clone()).or(summary);
        self.page.set_title(&app.as_ref().map(|a| a.title.clone()).unwrap_or_else(|| self.name.clone()));
        let Some(app) = app else {
            let (title, body) = match self.error.borrow().as_ref() {
                Some(e) => (t("Couldn't load this app"), Some(e.clone())),
                None => (t("Loading…"), None),
            };
            let w = widgets::empty("view-app-grid-symbolic", title, body.as_deref());
            w.set_vexpand(true);
            self.holder.append(&w);
            return;
        };
        let connected = session::access().connected;
        let can_install = session::has("app.create") && session::can_write(&["APPS_WRITE"]);
        let body = widgets::column();

        // Icon, title, version · train · installed.
        let head = gtk::Box::new(gtk::Orientation::Horizontal, 16);
        head.set_margin_start(22);
        head.set_margin_end(22);
        head.set_margin_top(8);
        head.set_margin_bottom(8);
        let icon_box = gtk::Box::builder().width_request(64).height_request(64).hexpand(false).css_classes(["catalog-icon"]).valign(gtk::Align::Center).build();
        let icon: gtk::Widget = match (&app.icon_url, self.show_images.get()) {
            (Some(url), true) => super::image::remote_image(url, 52, 52, false, "view-app-grid-symbolic", None),
            _ => {
                let i = gtk::Image::from_icon_name("view-app-grid-symbolic");
                i.set_pixel_size(28);
                i.add_css_class("accent-text");
                i.upcast()
            }
        };
        icon.set_hexpand(true);
        icon.set_halign(gtk::Align::Center);
        icon.set_valign(gtk::Align::Center);
        icon.set_vexpand(true);
        icon_box.append(&icon);
        head.append(&icon_box);
        let titles = gtk::Box::new(gtk::Orientation::Vertical, 2);
        titles.set_valign(gtk::Align::Center);
        titles.set_hexpand(true);
        let tl = gtk::Label::builder().label(&app.title).xalign(0.0).wrap(true).lines(2).ellipsize(gtk::pango::EllipsizeMode::End).css_classes(["title-2"]).build();
        titles.append(&tl);
        let mut meta: Vec<String> = vec![];
        if let Some(v) = &app.app_version {
            meta.push(v.clone());
        }
        meta.push(app.train.clone());
        if app.installed {
            meta.push(t("Installed").into());
        }
        titles.append(&widgets::text(&meta.join("  ·  "), &["caption", "dim-label"]));
        head.append(&titles);
        body.append(&head);
        if !app.description.trim().is_empty() {
            let d = widgets::text(&app.description, &[]);
            d.set_margin_start(22);
            d.set_margin_end(22);
            d.set_margin_top(4);
            d.set_margin_bottom(4);
            body.append(&d);
        }

        if can_install {
            let (win, name, train) = (self.win.clone(), self.name.clone(), self.train.clone());
            let b = widgets::cta(t("Install"), Some("folder-download-symbolic"), move |_| super::install::open(&win, &name, &train));
            b.set_sensitive(detail.as_ref().is_some_and(|d| !d.versions.is_empty()) && connected);
            b.set_margin_start(22);
            b.set_margin_end(22);
            b.set_margin_top(12);
            b.set_margin_bottom(12);
            body.append(&b);
            if app.installed {
                body.append(&super::hint(t("Already installed. Installing again adds another copy under a new name."), ""));
            }
        } else {
            let h = super::hint(super::role_hint(t("Installing apps needs the Apps Write role.")), "");
            h.set_margin_top(12);
            body.append(&h);
        }
        if app.installed {
            let g = widgets::Group::new(None);
            let win = self.win.clone();
            g.add(&widgets::nav_row(t("Open installed apps"), None, Some("view-app-grid-symbolic"), move || super::open_apps(&win)));
            body.append(&g.root);
        }

        let g = widgets::Group::new(Some(t("About")));
        let mut version = vec![];
        if let Some(v) = &app.app_version {
            version.push(v.clone());
        }
        if let Some(v) = &app.latest_version {
            version.push(f("catalog {a0}", &[("a0", v)]));
        }
        g.add(&widgets::row(t("Version"), Some(&version.join("  ·  ")), None));
        g.add(&widgets::row(t("Train"), Some(&app.train), None));
        if !app.categories.is_empty() {
            g.add(&widgets::row(t("Categories"), Some(&app.categories.iter().map(|c| category_label(c)).collect::<Vec<_>>().join(", ")), None));
        }
        if let Some(d) = &detail {
            if !d.maintainers.is_empty() {
                g.add(&widgets::row(t("Maintainers"), Some(&d.maintainers.join(", ")), None));
            }
            if !d.versions.is_empty() {
                g.add(&widgets::row(t("Available versions"), Some(&d.versions.iter().take(5).map(|v| v.version.clone()).collect::<Vec<_>>().join(", ")), None));
            }
        }
        body.append(&g.root);

        if let Some(d) = &detail {
            let mut links: Vec<String> = d.home.iter().cloned().chain(d.sources.iter().cloned()).collect();
            let mut seen = std::collections::HashSet::new();
            links.retain(|l| seen.insert(l.clone()));
            let web: Vec<String> = links.into_iter().filter_map(|l| crate::api::apps::web_url(&l)).take(6).collect();
            if !web.is_empty() {
                let g = widgets::Group::new(Some(t("Links")));
                for url in web {
                    let label = url.trim_start_matches("https://").trim_start_matches("http://").to_string();
                    let win = self.win.clone();
                    g.add(&widgets::button_row(&label, None, Some("web-browser-symbolic"), move || widgets::open_url(&win, &url)));
                }
                body.append(&g.root);
            }
            if !d.screenshots.is_empty() || app.icon_url.is_some() {
                let g = widgets::Group::new(Some(t("Icon and screenshots")));
                if !self.show_images.get() {
                    g.set_footer(Some(t("They're loaded from the catalog's own servers (on the internet), not from your TrueNAS, so TrueCtrl only loads them when you ask.")));
                    let s = self.clone();
                    g.add(&widgets::button_row(t("Show icon and screenshots"), None, Some("image-x-generic-symbolic"), move || {
                        s.show_images.set(true);
                        s.render();
                    }));
                    body.append(&g.root);
                } else {
                    // Only the heading stays; the pictures follow.
                    g.list.set_visible(false);
                    body.append(&g.root);
                    let shots: Vec<&String> = d.screenshots.iter().filter(|u| u.starts_with("https://")).take(8).collect();
                    if !shots.is_empty() {
                        let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
                        row.set_margin_start(22);
                        row.set_margin_end(22);
                        for u in shots {
                            let w = super::image::remote_image(u, 320, 200, true, "image-x-generic-symbolic", Some(t("Screenshot")));
                            w.add_css_class("catalog-shot");
                            row.append(&w);
                        }
                        let sc = gtk::ScrolledWindow::builder().vscrollbar_policy(gtk::PolicyType::Never).hscrollbar_policy(gtk::PolicyType::Automatic).child(&row).build();
                        sc.set_propagate_natural_height(true);
                        body.append(&sc);
                    }
                }
            }
            if let Some(html) = &d.readme {
                let g = widgets::Group::new(Some(t("Read me")));
                let l = widgets::text(&api::html_text(html), &["caption", "dim-label"]);
                l.set_selectable(true);
                l.set_margin_start(16);
                l.set_margin_end(16);
                l.set_margin_top(16);
                l.set_margin_bottom(16);
                let r = gtk::ListBoxRow::builder().activatable(false).focusable(false).child(&l).build();
                g.add(&r);
                body.append(&g.root);
            }
        } else if let Some(e) = self.error.borrow().as_ref() {
            body.append(&super::hint(e, "error-text"));
            let back = gtk::Button::builder().label(t("Back")).halign(gtk::Align::Start).build();
            back.set_margin_start(22);
            let win = self.win.clone();
            back.connect_clicked(move |_| win.pop());
            body.append(&back);
        }
        self.holder.append(&widgets::scroll(&body));
        restore();
    }
}
