// SPDX-License-Identifier: GPL-3.0-only
//! Installing a catalog app (AppInstallScreen.kt): the app name, the version, and a form built from
//! the version's questions, starting from TrueNAS's defaults. Installing starts an app.create job and
//! opens Jobs.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use serde_json::Value;

use crate::api::apps::catalog::{self as api, CatalogDetail, PathDataset};
use crate::api::apps::form as af;
use crate::data::session;
use crate::i18n::{f, t};
use crate::rt;
use crate::ui::{parts, widgets};
use crate::ui::window::Window;

use super::form::{Form, problem_text};

struct Screen {
    win: Window,
    page: adw::NavigationPage,
    name: String,
    train: String,
    holder: gtk::Box,
    detail: RefCell<Option<CatalogDetail>>,
    error: RefCell<Option<String>>,
    version: Cell<usize>,
    app_name: RefCell<String>,
    taken: RefCell<Vec<String>>,
    used_ports: RefCell<Vec<i64>>,
    datasets: RefCell<Option<Vec<PathDataset>>>,
    busy: Cell<bool>,
    form: RefCell<Option<Rc<Form>>>,
    /// The parts that change with every edit.
    status: RefCell<Option<Status>>,
}

struct Status {
    name_entry: gtk::Entry,
    name_help: gtk::Label,
    clash: gtk::Label,
    problem: gtk::Label,
    install: gtk::Button,
}

pub fn open(win: &Window, name: &str, train: &str) {
    let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
    content.append(&parts::connection_banner(win));
    let holder = gtk::Box::new(gtk::Orientation::Vertical, 0);
    holder.set_vexpand(true);
    content.append(&holder);
    let (page, _header) = widgets::page(&f("Install {a0}", &[("a0", &name)]), &content);
    let s = Rc::new(Screen {
        win: win.clone(),
        page: page.clone(),
        name: name.to_string(),
        train: train.to_string(),
        holder: holder.clone(),
        detail: RefCell::new(None),
        error: RefCell::new(None),
        version: Cell::new(0),
        app_name: RefCell::new(name.chars().take(40).collect()),
        taken: RefCell::new(vec![]),
        used_ports: RefCell::new(vec![]),
        datasets: RefCell::new(None),
        busy: Cell::new(false),
        form: RefCell::new(None),
        status: RefCell::new(None),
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
    session::watch_access(&holder, move || s2.update());
    win.push(&page);
}

impl Screen {
    async fn load(self: &Rc<Self>) {
        if self.detail.borrow().is_some() {
            return;
        }
        let Ok(c) = session::require() else { return };
        let (name, train) = (self.name.clone(), self.train.clone());
        let c2 = c.clone();
        let r = rt::run(async move { api::details(&c2, &name, &train).await }).await;
        match r {
            Ok(d) => {
                if let Some(d) = &d {
                    let idx = d.versions.iter().position(|v| v.healthy).unwrap_or(0);
                    self.version.set(idx);
                }
                self.detail.replace(d);
                self.error.replace(None);
            }
            Err(e) => {
                self.error.replace(Some(crate::ui::util::humanize(&anyhow::Error::new(e))));
            }
        }
        let c2 = c.clone();
        let (taken, ports) = rt::run(async move {
            let taken = crate::api::apps::apps(&c2).await.map(|l| l.into_iter().map(|a| a.name).collect::<Vec<_>>()).unwrap_or_default();
            let ports = api::used_ports(&c2).await;
            (taken, ports)
        })
        .await;
        {
            let mut n = self.app_name.borrow_mut();
            if taken.contains(&n) {
                let base: String = self.name.chars().take(36).collect();
                *n = (2..).map(|i| format!("{base}-{i}")).find(|x| !taken.contains(x)).unwrap_or_default();
            }
        }
        self.taken.replace(taken);
        self.used_ports.replace(ports);
        self.render();
        if self.datasets.borrow().is_none() {
            let list = rt::run(async move { api::datasets(&c).await.unwrap_or_default() }).await;
            self.datasets.replace(Some(list));
        }
    }

    fn render(self: &Rc<Self>) {
        let restore = super::clear_keep_scroll(&self.holder);
        self.status.replace(None);
        self.form.replace(None);
        let detail = self.detail.borrow().clone();
        if let Some(d) = &detail {
            self.page.set_title(&f("Install {a0}", &[("a0", &d.app.title)]));
        }
        let version = detail.as_ref().and_then(|d| d.versions.get(self.version.get()).cloned());
        let (Some(d), Some(version)) = (detail.clone(), version) else {
            let title = if self.error.borrow().is_some() {
                t("Couldn't load this app")
            } else if detail.as_ref().is_some_and(|d| d.versions.is_empty()) {
                t("No version of this app can be installed")
            } else {
                t("Loading…")
            };
            let w = widgets::empty("view-app-grid-symbolic", title, self.error.borrow().as_deref());
            w.set_vexpand(true);
            self.holder.append(&w);
            return;
        };
        let body = widgets::column();

        // The app: name, version, train.
        let g = widgets::Group::new(Some(t("App")));
        let fb = gtk::Box::new(gtk::Orientation::Vertical, 4);
        fb.add_css_class("form-field");
        fb.append(&gtk::Label::builder().label(t("Application name")).xalign(0.0).wrap(true).css_classes(["caption-heading"]).build());
        let name_entry = gtk::Entry::builder().text(&*self.app_name.borrow()).max_length(64).build();
        name_entry.update_property(&[gtk::accessible::Property::Label(t("Application name"))]);
        name_entry.set_input_hints(gtk::InputHints::NO_SPELLCHECK | gtk::InputHints::LOWERCASE);
        fb.append(&name_entry);
        let name_help = gtk::Label::builder().xalign(0.0).wrap(true).css_classes(["caption", "dim-label"]).build();
        fb.append(&name_help);
        g.add(&gtk::ListBoxRow::builder().activatable(false).focusable(false).child(&fb).build());
        let s = self.clone();
        name_entry.connect_changed(move |e| {
            let clean = e.text().to_lowercase().trim().to_string();
            if clean != e.text().as_str() {
                // Typed again lowercase and without spaces; the cursor stays at the end.
                e.set_text(&clean);
                e.set_position(-1);
                return;
            }
            s.app_name.replace(clean);
            s.update();
        });
        let mut vsub = vec![version.human_version.clone()];
        if version.version != version.human_version {
            vsub.push(version.version.clone());
        }
        if !version.healthy {
            vsub.push(t("has problems").into());
        }
        let vrow = widgets::row(t("Version"), Some(&vsub.join("  ·  ")), None);
        if d.versions.len() > 1 {
            vrow.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
            vrow.set_activatable(true);
            let s = self.clone();
            let d2 = d.clone();
            vrow.connect_activated(move |_| {
                let options: Vec<(usize, String)> = d2
                    .versions
                    .iter()
                    .enumerate()
                    .map(|(i, v)| {
                        let mut parts = vec![v.version.clone()];
                        if v.human_version != v.version {
                            parts.push(v.human_version.clone());
                        }
                        if !v.healthy {
                            parts.push(t("has problems").into());
                        }
                        (i, parts.join("  ·  "))
                    })
                    .collect();
                let s2 = s.clone();
                widgets::choose(&s.win, t("Version"), None, options, Some(s.version.get()), move |i| {
                    if i != s2.version.get() {
                        s2.version.set(i);
                        s2.render();
                    }
                });
            });
        }
        g.add(&vrow);
        g.add(&widgets::row(t("Train"), Some(&self.train), None));
        body.append(&g.root);

        // The form.
        let groups = af::groups(version.schema.as_ref());
        if groups.is_empty() {
            body.append(&super::hint(t("This app has nothing to set up."), ""));
        }
        let values = af::initial_values(version.schema.as_ref(), version.values.as_ref());
        let me = Rc::downgrade(self);
        let me2 = Rc::downgrade(self);
        let datasets: Rc<dyn Fn(Box<dyn Fn(Vec<PathDataset>)>)> = Rc::new(move |cb| {
            let Some(s) = me2.upgrade() else { return };
            if let Some(list) = s.datasets.borrow().clone() {
                cb(list);
                return;
            }
            let Ok(c) = session::require() else { return };
            rt::spawn_local(async move {
                let list = rt::run(async move { api::datasets(&c).await.unwrap_or_default() }).await;
                s.datasets.replace(Some(list.clone()));
                cb(list);
            });
        });
        let form = Form::new(
            &self.win,
            values,
            move || {
                if let Some(s) = me.upgrade() {
                    s.update();
                }
            },
            datasets,
        );
        for g in &groups {
            body.append(&form.group(g));
        }
        self.form.replace(Some(form));

        let clash = super::hint("", "warning-text");
        let problem = super::hint("", "error-text");
        body.append(&clash);
        body.append(&problem);
        let s = self.clone();
        let install = widgets::cta(t("Install"), Some("folder-download-symbolic"), move |_| s.install());
        install.set_margin_start(22);
        install.set_margin_end(22);
        install.set_margin_top(12);
        install.set_margin_bottom(12);
        body.append(&install);
        body.append(&super::hint(
            t("The form starts with the app's defaults from TrueNAS. TrueNAS checks everything again before installing, and installing runs as a job you can follow in Jobs. Storage set to ixVolume is created by TrueNAS for the app; a host path must already exist."),
            "",
        ));
        self.holder.append(&widgets::scroll(&body));
        self.status.replace(Some(Status { name_entry, name_help, clash, problem, install }));
        self.update();
        restore();
    }

    fn questions(&self) -> Vec<af::AppQuestion> {
        let d = self.detail.borrow();
        let v = d.as_ref().and_then(|d| d.versions.get(self.version.get()));
        af::questions(v.and_then(|v| v.schema.as_ref()))
    }

    /// Everything that depends on the values: name check, port clashes, the first problem, Install.
    fn update(self: &Rc<Self>) {
        let status = self.status.borrow();
        let Some(st) = status.as_ref() else { return };
        let form = self.form.borrow().clone();
        let name = self.app_name.borrow().clone();
        let taken = self.taken.borrow().contains(&name);
        let name_ok = af::app_name_valid(&name) && !taken;
        st.name_help.set_label(if taken { t("An app with this name is already installed.") } else { t("Lowercase letters, digits and hyphens, starting with a letter, up to 40 characters.") });
        if name_ok {
            st.name_entry.remove_css_class("error");
            st.name_help.remove_css_class("error-text");
        } else {
            st.name_entry.add_css_class("error");
            st.name_help.add_css_class("error-text");
        }
        let qs = self.questions();
        let values = form.as_ref().map(|f| f.values.borrow().clone()).unwrap_or(Value::Null);
        let problem = af::first_problem(&qs, &values, "");
        let used = self.used_ports.borrow();
        let mut clashes: Vec<i64> = af::ports(&qs, &values).into_iter().filter(|p| used.contains(p)).collect();
        clashes.dedup();
        st.clash.set_visible(!clashes.is_empty());
        st.clash.set_label(&f(
            "Port {a0} is already used by another app. Pick another, or the install may fail.",
            &[("a0", &clashes.iter().map(|p| p.to_string()).collect::<Vec<_>>().join(", "))],
        ));
        st.problem.set_visible(problem.is_some());
        if let Some((wher, p)) = &problem {
            st.problem.set_label(&f("{a0}: {a1}", &[("a0", wher), ("a1", &problem_text(*p))]));
        }
        let raw_bad = form.as_ref().is_some_and(|f| f.has_raw_errors());
        let busy = self.busy.get();
        let ok = name_ok && form.is_some() && problem.is_none() && !raw_bad && !busy && session::access().connected;
        st.install.set_sensitive(ok);
        if let Some(c) = st.install.child().and_downcast::<adw::ButtonContent>() {
            c.set_label(if busy { t("Starting install…") } else { t("Install") });
        }
    }

    fn install(self: &Rc<Self>) {
        let Some(form) = self.form.borrow().clone() else { return };
        let Some(version) = self.detail.borrow().as_ref().and_then(|d| d.versions.get(self.version.get()).map(|v| v.version.clone())) else { return };
        let values = af::prune(&self.questions(), &form.values.borrow());
        let (catalog_app, app_name, train) = (self.name.clone(), self.app_name.borrow().clone(), self.train.clone());
        self.busy.set(true);
        self.update();
        let s = self.clone();
        rt::spawn_local(async move {
            let n2 = app_name.clone();
            let r = match session::require() {
                Ok(c) => rt::run(async move { api::install(&c, &catalog_app, &n2, &train, &version, values).await.map_err(anyhow::Error::new) }).await,
                Err(e) => Err(e),
            };
            s.busy.set(false);
            match r {
                Ok(_) => {
                    api::forget();
                    s.win.toast(&f("Installing {a0}. Follow it in Jobs.", &[("a0", &app_name)]));
                    // Jobs takes this screen's place.
                    s.win.pop();
                    crate::ui::open_target(&s.win, "jobs");
                }
                Err(e) => {
                    s.update();
                    s.win.toast(&crate::ui::util::humanize(&e));
                }
            }
        });
    }
}
