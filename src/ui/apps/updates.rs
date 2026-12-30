// SPDX-License-Identifier: GPL-3.0-only
//! "Update all apps" (AppUpdatesScreen.kt, AppUpdates.kt): the installed apps with an update, all
//! ticked to start with. Update the ticked ones (or all) after a confirmation; each app's upgrade
//! job is followed with its progress, one app after another. The run belongs to this module, not to
//! the screen, so it goes on when the screen is left.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;

use crate::api::apps::{self as api, AppDetail, AppUpgrade, RunCell, UpgradeState};
use crate::api::jobs::JobInfo;
use crate::api::{Connection, TnError};
use crate::data::session;
use crate::i18n::{f, p, t};
use crate::rt;
use crate::ui::{parts, widgets};
use crate::ui::window::Window;

type Watchers = RefCell<Vec<(glib::WeakRef<gtk::Widget>, std::rc::Weak<dyn Fn()>)>>;

thread_local! {
    static RUNNER: Rc<RunCell> = RunCell::new(notify);
    static WATCHERS: Watchers = const { RefCell::new(Vec::new()) };
}

/// The app's one "Update all apps" run (none, running or finished).
pub fn runner() -> Rc<RunCell> {
    RUNNER.with(|r| r.clone())
}

/// Calls `f` on every change of the run, while `owner` is alive.
pub fn watch(owner: &impl IsA<gtk::Widget>, f: impl Fn() + 'static) {
    let weak = owner.upcast_ref::<gtk::Widget>().downgrade();
    WATCHERS.with(|w| w.borrow_mut().push((weak, crate::ui::release::tie(owner, Rc::new(f)))));
}

fn notify() {
    let fs: Vec<Rc<dyn Fn()>> = WATCHERS.with(|w| {
        let mut w = w.borrow_mut();
        w.retain(|(r, f)| r.upgrade().is_some() && f.strong_count() > 0);
        w.iter().filter_map(|(_, f)| f.upgrade()).collect()
    });
    // After the change that called us has finished.
    glib::idle_add_local_once(move || {
        for f in fs {
            f();
        }
    });
}

/// Starts updating `names` (those that still have an update) on the active server; the run stays
/// bound to that server's connection even if another server is picked meanwhile.
fn start(apps: &[AppDetail], names: &[String]) {
    let plan = api::plan(apps, names);
    let Some(c) = session::conn() else { return };
    let cell = runner();
    if !cell.prepare(&c.server().id, plan) {
        return;
    }
    rt::spawn_local(api::execute(cell, move |name, progress| upgrade_one(c.clone(), name, progress)));
}

/// app.upgrade for one app on Tokio, its job's progress passed back to the main loop.
async fn upgrade_one(c: Connection, name: String, progress: Rc<dyn Fn(JobInfo)>) -> Result<(), TnError> {
    let (tx, rx) = async_channel::unbounded::<JobInfo>();
    rt::spawn_local(async move {
        while let Ok(j) = rx.recv().await {
            progress(j);
        }
    });
    rt::run(async move {
        api::upgrade_following(&c, &name, move |j| {
            let _ = tx.try_send(j);
        })
        .await
    })
    .await
}

struct Screen {
    win: Window,
    holder: gtk::Box,
    apps: RefCell<Option<Vec<AppDetail>>>,
    error: RefCell<Option<String>>,
    /// Unticked apps; everything else is ticked, including apps that get an update while the screen is open.
    unticked: RefCell<HashSet<String>>,
    was_running: Cell<bool>,
}

pub fn open(win: &Window) {
    let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
    content.append(&parts::connection_banner(win));
    let holder = gtk::Box::new(gtk::Orientation::Vertical, 0);
    holder.set_vexpand(true);
    content.append(&holder);
    let (page, _header) = widgets::page(t("Update all apps"), &content);
    let s = Rc::new(Screen {
        win: win.clone(),
        holder: holder.clone(),
        apps: RefCell::new(None),
        error: RefCell::new(None),
        unticked: RefCell::new(HashSet::new()),
        was_running: Cell::new(runner().busy()),
    });
    s.render();
    // While a run is going, reloading would only show half-updated versions; load again once it's done.
    let s2 = s.clone();
    parts::poll(&holder, 15, 120, move || {
        let s = s2.clone();
        async move { if session::access().connected && !runner().busy() { load(&s).await } else { false } }
    });
    let s2 = s.clone();
    watch(&holder, move || {
        let busy = runner().busy();
        if s2.was_running.replace(busy) && !busy {
            let s3 = s2.clone();
            rt::spawn_local(async move {
                load(&s3).await;
            });
        }
        s2.render();
    });
    let s2 = s.clone();
    session::on_connected(&holder, move || {
        let s3 = s2.clone();
        rt::spawn_local(async move {
            load(&s3).await;
        });
    });
    let s2 = s.clone();
    session::watch_active(&holder, move || {
        s2.apps.replace(None);
        s2.render();
    });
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
    ok
}

impl Screen {
    fn render(self: &Rc<Self>) {
        let restore = super::clear_keep_scroll(&self.holder);
        let server = session::active().map(|s| s.id).unwrap_or_default();
        let run = runner().run.borrow().clone();
        if let Some(run) = run.filter(|r| r.server_id == server) {
            self.holder.append(&run_view(&run));
            restore();
            return;
        }
        let list = self.apps.borrow().as_ref().map(|a| api::upgradable(a));
        let icon = "software-update-available-symbolic";
        let Some(list) = list else {
            let w: gtk::Widget = match self.error.borrow().as_ref() {
                Some(e) => widgets::empty(icon, t("Couldn't load apps"), Some(e)).upcast(),
                None => widgets::empty(icon, t("Loading…"), None).upcast(),
            };
            w.set_vexpand(true);
            self.holder.append(&w);
            return;
        };
        if list.is_empty() {
            let w = widgets::empty(icon, t("All apps are up to date"), Some(t("None of your installed apps has a newer version in the catalog right now.")));
            w.set_vexpand(true);
            self.holder.append(&w);
            return;
        }
        let can = api::can_upgrade_apps();
        let running = runner().busy();
        let body = widgets::column();
        body.append(&super::hint(
            t("These apps have a newer version. Untick any you want to leave as they are. TrueCtrl updates them one after another and shows each update's progress; you can leave this screen meanwhile."),
            "",
        ));
        let footer = if !can {
            Some(super::role_hint(t("Starting, stopping and upgrading apps needs the Apps Write role.")))
        } else if running {
            Some(t("An update run is already going on another server. Wait until it's done."))
        } else {
            None
        };
        let g = widgets::Group::new(None);
        if let Some(fo) = footer {
            g.set_footer(Some(fo));
        }
        let names: Vec<String> = list.iter().map(|a| a.name.clone()).collect();
        let selected_btn = gtk::Button::builder().hexpand(true).build();
        let all_btn = gtk::Button::builder().hexpand(true).css_classes(["suggested-action"]).build();
        // (Two beside each other: smaller letters when a word is too long for that.)
        let fits = |b: &gtk::Button| {
            let Some(l) = b.child().and_downcast::<gtk::Label>() else { return };
            let b = b.downgrade();
            crate::ui::fit::when_sized(&l, move |l, width| {
                let Some(b) = b.upgrade() else { return };
                let wide = |w: &gtk::Widget| w.measure(gtk::Orientation::Horizontal, -1).0;
                widgets::word_fits(l, (width - 56) / 2 - (wide(b.upcast_ref()) - wide(l.upcast_ref())));
            });
        };
        let update_buttons = {
            let (s, names, selected_btn, all_btn) = (self.clone(), names.clone(), selected_btn.clone(), all_btn.clone());
            move || {
                let ticked = names.iter().filter(|n| !s.unticked.borrow().contains(*n)).count();
                selected_btn.set_label(&f("Update {a0}", &[("a0", &ticked)]));
                widgets::wrap_name(&selected_btn);
                fits(&selected_btn);
                selected_btn.set_sensitive(!running && ticked > 0 && ticked < names.len());
                all_btn.set_label(&f("Update all ({a0})", &[("a0", &names.len())]));
                widgets::wrap_name(&all_btn);
                fits(&all_btn);
                all_btn.set_sensitive(!running);
            }
        };
        let update_buttons = Rc::new(update_buttons);
        for app in &list {
            let r = widgets::row(&app.name, Some(&f("{a0} → {a1}", &[("a0", &non_blank(&app.version)), ("a1", &app.latest_version.clone().unwrap_or_else(|| "?".into()))])), None);
            let check = gtk::CheckButton::builder().active(!self.unticked.borrow().contains(&app.name)).sensitive(can).valign(gtk::Align::Center).build();
            r.add_prefix(&check);
            r.set_activatable_widget(Some(&check));
            r.set_sensitive(can);
            let (s, name, ub) = (self.clone(), app.name.clone(), update_buttons.clone());
            check.connect_toggled(move |c| {
                if c.is_active() {
                    s.unticked.borrow_mut().remove(&name);
                } else {
                    s.unticked.borrow_mut().insert(name.clone());
                }
                ub();
            });
            g.add(&r);
        }
        body.append(&g.root);
        self.holder.append(&widgets::scroll(&body));
        restore();
        if can {
            let bar = gtk::Box::new(gtk::Orientation::Horizontal, 12);
            bar.add_css_class("apps-bottom-bar");
            bar.set_homogeneous(true);
            bar.append(&selected_btn);
            bar.append(&all_btn);
            update_buttons();
            let (s, names2) = (self.clone(), names.clone());
            selected_btn.connect_clicked(move |_| {
                let ticked: Vec<String> = names2.iter().filter(|n| !s.unticked.borrow().contains(*n)).cloned().collect();
                s.confirm(ticked);
            });
            let s = self.clone();
            all_btn.connect_clicked(move |_| s.confirm(names.clone()));
            self.holder.append(&bar);
        }
    }

    fn confirm(self: &Rc<Self>, names: Vec<String>) {
        let n = names.len() as i64;
        let s = self.clone();
        widgets::confirm(
            &self.win,
            &p("Update {n} app?", "Update {n} apps?", n, &[]),
            Some(&f(
                "{a0} will be updated to the latest version and restarted, one after another. An app is briefly unavailable while it restarts, and an update can't always be undone (TrueNAS keeps a snapshot of the app's data only if it's set to).",
                &[("a0", &names.join(", "))],
            )),
            t("Update"),
            false,
            move || {
                let apps = s.apps.borrow().clone().unwrap_or_default();
                start(&apps, &names);
            },
        );
    }
}

fn non_blank(s: &str) -> String {
    if s.trim().is_empty() { "?".into() } else { s.to_string() }
}

fn run_view(run: &api::AppUpgradeRun) -> gtk::Widget {
    let host = session::active().map(|s| s.host()).unwrap_or_default();
    let outer = gtk::Box::new(gtk::Orientation::Vertical, 0);
    outer.set_vexpand(true);
    let top = gtk::Box::new(gtk::Orientation::Vertical, 8);
    top.set_margin_start(22);
    top.set_margin_end(22);
    top.set_margin_top(8);
    top.set_margin_bottom(8);
    let (done, failed) = (run.done(), run.failed());
    let status = if run.running {
        let tpl = if run.stopping { t("Stopping after the current app: {a0} of {a1} done") } else { t("Updating apps: {a0} of {a1} done") };
        tpl.replace("{a0}", &(done + failed).to_string()).replace("{a1}", &run.items.len().to_string())
    } else {
        f("Finished: {a0} updated, {a1} failed, {a2} skipped", &[("a0", &done), ("a1", &failed), ("a2", &run.skipped())])
    };
    top.append(&widgets::text(&status, &["dim-label"]));
    top.append(&widgets::progress(run.progress(), "accent"));
    outer.append(&top);
    let body = widgets::column();
    let g = widgets::Group::new(None);
    for a in &run.items {
        g.add(&item_row(a, &host));
    }
    body.append(&g.root);
    outer.append(&widgets::scroll(&body));
    let bar = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    bar.add_css_class("apps-bottom-bar");
    bar.set_halign(gtk::Align::End);
    if run.running {
        let b = gtk::Button::builder().label(t("Stop after this app")).sensitive(!run.stopping).build();
        b.connect_clicked(|_| runner().stop());
        bar.append(&b);
    } else {
        let b = gtk::Button::builder().label(t("Done")).css_classes(["suggested-action"]).build();
        b.connect_clicked(|_| runner().clear());
        bar.append(&b);
    }
    outer.append(&bar);
    outer.upcast()
}

fn item_row(a: &AppUpgrade, host: &str) -> adw::ActionRow {
    let subtitle = match a.state {
        UpgradeState::Queued => t("Waiting").to_string(),
        UpgradeState::Running => {
            let mut parts = vec![];
            if let Some(pct) = a.percent {
                parts.push(format!("{} %", pct as i64));
            }
            parts.push(a.progress_text.clone().unwrap_or_else(|| t("Updating…").into()));
            parts.join("  ·  ")
        }
        UpgradeState::Done => f("Updated to {a0}", &[("a0", &a.to.clone().unwrap_or_default())]),
        UpgradeState::Failed => a.error.as_ref().map(|e| crate::ui::util::error_message(e, host)).unwrap_or_else(|| t("The update failed").into()),
        UpgradeState::Skipped => t("Skipped").into(),
    };
    let icon = match a.state {
        UpgradeState::Queued => Some("alarm-symbolic"),
        UpgradeState::Running => None,
        UpgradeState::Done => Some("object-select-symbolic"),
        UpgradeState::Failed => Some("dialog-error-symbolic"),
        UpgradeState::Skipped => Some("list-remove-symbolic"),
    };
    let r = widgets::row(&a.name, Some(&subtitle), None);
    if let Some(i) = icon {
        let img = gtk::Image::from_icon_name(i);
        img.add_css_class(match a.state {
            UpgradeState::Done => "ok-text",
            UpgradeState::Failed => "error-text",
            _ => "dim-label",
        });
        r.add_prefix(&img);
    }
    if a.state == UpgradeState::Running {
        r.add_suffix(&super::row_spinner());
    }
    r
}
