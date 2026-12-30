// SPDX-License-Identifier: GPL-3.0-only
//! Changing the settings of an installed app: the form of its version, filled in with what it uses
//! now. Only the settings that changed are sent (app.update, a job), and TrueNAS restarts the app
//! with them. Also going back to the version before an upgrade (app.rollback).

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use serde_json::Value;

use crate::api::apps::catalog::{self, PathDataset};
use crate::api::apps::{self as api, AppSettings, form as af};
use crate::data::session;
use crate::i18n::{f, t};
use crate::rt;
use crate::ui::window::Window;
use crate::ui::{parts, widgets};

use super::form::{Form, problem_text};

struct Screen {
    win: Window,
    name: String,
    holder: gtk::Box,
    settings: RefCell<Option<AppSettings>>,
    error: RefCell<Option<String>>,
    /// What the form showed first: only differences from it are saved.
    before: RefCell<Value>,
    used_ports: RefCell<Vec<i64>>,
    datasets: RefCell<Option<Vec<PathDataset>>>,
    busy: Cell<bool>,
    form: RefCell<Option<Rc<Form>>>,
    status: RefCell<Option<(gtk::Label, gtk::Label, gtk::Button)>>,
}

pub fn open(win: &Window, name: &str) {
    let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
    content.append(&parts::connection_banner(win));
    let holder = gtk::Box::new(gtk::Orientation::Vertical, 0);
    holder.set_vexpand(true);
    content.append(&holder);
    let (page, _header) = widgets::page(&f("Settings of {a0}", &[("a0", &name)]), &content);
    let s = Rc::new(Screen {
        win: win.clone(),
        name: name.to_string(),
        holder: holder.clone(),
        settings: RefCell::new(None),
        error: RefCell::new(None),
        before: RefCell::new(Value::Null),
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
        // What was typed stays when the connection comes back.
        if self.settings.borrow().is_some() {
            return;
        }
        let Ok(c) = session::require() else { return };
        let name = self.name.clone();
        let r = rt::run(async move {
            let s = api::settings(&c, &name).await?;
            Ok::<_, crate::api::TnError>((s, catalog::used_ports(&c).await))
        })
        .await;
        match r {
            Ok((s, ports)) => {
                self.error.replace(s.is_none().then(|| t("TrueNAS didn't give this app's settings.").to_string()));
                self.settings.replace(s);
                self.used_ports.replace(ports);
            }
            Err(e) => {
                self.error.replace(Some(crate::ui::util::humanize(&anyhow::Error::new(e))));
            }
        }
        self.render();
    }

    fn render(self: &Rc<Self>) {
        while let Some(c) = self.holder.first_child() {
            self.holder.remove(&c);
            crate::ui::release::removed(&c);
        }
        let settings = self.settings.borrow().clone();
        let Some(settings) = settings else {
            let error = self.error.borrow();
            let w = widgets::empty("view-app-grid-symbolic", if error.is_some() { t("Couldn't load this app") } else { t("Loading…") }, error.as_deref());
            w.set_vexpand(true);
            self.holder.append(&w);
            return;
        };
        let body = widgets::column();
        let groups = af::groups(Some(&settings.schema));
        if groups.is_empty() {
            body.append(&super::hint(t("This app has nothing to set up."), ""));
        }
        let values = af::initial_values(Some(&settings.schema), Some(&settings.config));
        self.before.replace(values.clone());
        let (me, me2) = (Rc::downgrade(self), Rc::downgrade(self));
        let datasets: Rc<dyn Fn(Box<dyn Fn(Vec<PathDataset>)>)> = Rc::new(move |cb| {
            let Some(s) = me2.upgrade() else { return };
            if let Some(list) = s.datasets.borrow().clone() {
                cb(list);
                return;
            }
            let Ok(c) = session::require() else { return };
            rt::spawn_local(async move {
                let list = rt::run(async move { catalog::datasets(&c).await.unwrap_or_default() }).await;
                s.datasets.replace(Some(list.clone()));
                cb(list);
            });
        });
        let changed = move || {
            if let Some(s) = me.upgrade() {
                s.update();
            }
        };
        let form = Form::new(&self.win, values, changed, datasets);
        for g in &groups {
            body.append(&form.group(g));
        }
        self.form.replace(Some(form));
        let clash = super::hint("", "warning-text");
        let problem = super::hint("", "error-text");
        body.append(&clash);
        body.append(&problem);
        let s = self.clone();
        let save = widgets::cta(t("Save"), Some("object-select-symbolic"), move |_| s.save());
        save.set_margin_start(22);
        save.set_margin_end(22);
        save.set_margin_top(12);
        save.set_margin_bottom(12);
        body.append(&save);
        body.append(&super::hint(t("TrueNAS checks the settings and restarts the app with them; a stopped app stays stopped. It runs as a job you can follow in Jobs."), ""));
        self.holder.append(&widgets::scroll(&body));
        self.status.replace(Some((clash, problem, save)));
        self.update();
    }

    /// The settings that differ from what the app uses now.
    fn changes(&self) -> Value {
        let settings = self.settings.borrow();
        let (Some(s), Some(form)) = (settings.as_ref(), self.form.borrow().clone()) else { return Value::Null };
        let values = form.values.borrow();
        af::changes(&af::questions(Some(&s.schema)), &self.before.borrow(), &values)
    }

    fn update(self: &Rc<Self>) {
        let status = self.status.borrow();
        let Some((clash, problem_label, save)) = status.as_ref() else { return };
        let Some(form) = self.form.borrow().clone() else { return };
        let qs = self.settings.borrow().as_ref().map(|s| af::questions(Some(&s.schema))).unwrap_or_default();
        let problem = af::first_problem(&qs, &form.values.borrow(), "");
        // The ports it already has are its own.
        let own = af::ports(&qs, &self.before.borrow());
        let used = self.used_ports.borrow();
        let mut clashes: Vec<i64> = af::ports(&qs, &form.values.borrow()).into_iter().filter(|p| used.contains(p) && !own.contains(p)).collect();
        clashes.dedup();
        clash.set_visible(!clashes.is_empty());
        clash.set_label(&f(
            "Port {a0} is already used by another app. Pick another, or the app may not start.",
            &[("a0", &clashes.iter().map(|p| p.to_string()).collect::<Vec<_>>().join(", "))],
        ));
        problem_label.set_visible(problem.is_some());
        if let Some((wher, p)) = &problem {
            problem_label.set_label(&f("{a0}: {a1}", &[("a0", wher), ("a1", &problem_text(*p))]));
        }
        let any = self.changes().as_object().is_some_and(|o| !o.is_empty());
        let busy = self.busy.get();
        save.set_sensitive(any && problem.is_none() && !form.has_raw_errors() && !busy && session::access().connected);
        if let Some(c) = save.child().and_downcast::<adw::ButtonContent>() {
            c.set_label(if busy { t("Saving…") } else { t("Save") });
        }
    }

    fn save(self: &Rc<Self>) {
        let values = self.changes();
        self.busy.set(true);
        self.update();
        let s = self.clone();
        rt::spawn_local(async move {
            let name = s.name.clone();
            let r = match session::require() {
                Ok(c) => rt::run(async move { api::update(&c, &name, values).await.map_err(anyhow::Error::new) }).await,
                Err(e) => Err(e),
            };
            s.busy.set(false);
            match r {
                Ok(()) => {
                    s.win.toast(&f("Saving the settings of {a0}. Follow it in Jobs.", &[("a0", &s.name)]));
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

/// "Go back to an earlier version": the versions TrueNAS kept, then a confirmation with what to do
/// with the app's data. `go` gets the version and whether the data goes back too.
pub fn roll_back(win: &Window, name: &str, go: impl Fn(String, bool) + 'static) {
    let (win, name, go) = (win.clone(), name.to_string(), Rc::new(go));
    rt::spawn_local(async move {
        let n2 = name.clone();
        let r = match session::require() {
            Ok(c) => rt::run(async move { api::rollback_versions(&c, &n2).await.map_err(anyhow::Error::new) }).await,
            Err(e) => Err(e),
        };
        let versions = match r {
            Ok(v) => v,
            Err(e) => return win.toast(&crate::ui::util::humanize(&e)),
        };
        if versions.is_empty() {
            return win.toast(&f("TrueNAS keeps no earlier version of {a0}", &[("a0", &name)]));
        }
        let options = versions.into_iter().map(|v| (v.clone(), v)).collect();
        let w2 = win.clone();
        widgets::choose(&win, t("Go back to version"), None, options, None, move |v: String| confirm_roll_back(&w2, &name, v, go.clone()));
    });
}

fn confirm_roll_back(win: &Window, name: &str, version: String, go: Rc<impl Fn(String, bool) + 'static>) {
    let d = adw::AlertDialog::new(
        Some(&f("Go back to {a0}?", &[("a0", &version)])),
        Some(&f("{a0} restarts with this version and the settings it had then. Newer versions TrueNAS kept are removed; you can upgrade again.", &[("a0", &name)])),
    );
    let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
    let data = adw::SwitchRow::builder()
        .title(t("Also put its data back"))
        .subtitle(t("Its ixVolume storage goes back to the snapshot from before the upgrade. What the app saved since then is lost for good."))
        .build();
    list.append(&data);
    d.set_extra_child(Some(&list));
    d.add_responses(&[("cancel", t("Cancel")), ("ok", t("Go back"))]);
    d.set_response_appearance("ok", adw::ResponseAppearance::Destructive);
    d.set_default_response(Some("cancel"));
    d.set_close_response("cancel");
    d.connect_response(Some("ok"), move |_, _| go(version.clone(), data.is_active()));
    d.connect_map(|d| crate::ui::widgets::whole_buttons(d.upcast_ref()));
    d.present(Some(win.widget()));
}
