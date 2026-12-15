// SPDX-License-Identifier: GPL-3.0-only
//! Protection (ProtectionScreen.kt, ProtectionRepository.kt): periodic snapshot, replication, cloud
//! sync, rsync and scrub tasks with their schedule, last and next run and the age of the last good
//! backup; run them now, stop a cloud sync, turn snapshot and scrub tasks on and off. The last state
//! is kept offline per server (cache kind "protection").
//!
//! Targets for [open_target]:
//! - `snapshots` — the dataset picker of the snapshot browser
//! - `snapshots/<dataset path>` — the snapshots of one dataset, e.g. `snapshots/tank/media`

mod schedule;
mod snapshots;

use std::cell::{Cell, RefCell};
use std::future::Future;
use std::rc::Rc;

use adw::prelude::*;

use crate::api::protection::{self as api, CloudKind, LastRun, ProtectionCache, ProtectionSnapshot, ReplicationTask, SnapshotTask, TransferTask, success_key};
use crate::api::{Connection, TnError};
use crate::data::{cache, prefs, session};
use crate::i18n::{f, p, t};
use crate::rt;
use crate::ui::widgets::{self, BOTTOM_CLEARANCE, Group};
use crate::ui::window::Window;
use schedule::{last_run_text, next_run_text, schedule_text};

const POLL_S: u32 = 15;
const DAY_MS: i64 = 24 * 60 * 60 * 1000;

/// What the tab shows: the active server's tasks, when they were read, and the last refresh's error.
#[derive(Default)]
struct State {
    server_id: Option<String>,
    snapshot: ProtectionSnapshot,
    /// Unix ms; 0 until something was read or found in the offline copy.
    updated_at: i64,
    error: Option<TnError>,
    loading: bool,
}

/// The tab's state and how to redraw it.
#[derive(Clone)]
struct Store {
    state: Rc<RefCell<State>>,
    render: Rc<RefCell<Option<Rc<dyn Fn()>>>>,
    busy: Rc<Cell<bool>>,
    again: Rc<Cell<bool>>,
}

impl Store {
    fn new() -> Self {
        Store { state: Rc::default(), render: Rc::default(), busy: Rc::default(), again: Rc::default() }
    }

    fn render(&self) {
        let r = self.render.borrow().clone();
        if let Some(r) = r {
            r();
        }
    }

    /// Shows the offline copy of the active server when it changed.
    async fn switch_to_active(&self) {
        let Some(server) = session::active() else {
            *self.state.borrow_mut() = State::default();
            self.render();
            return;
        };
        if self.state.borrow().server_id.as_deref() == Some(server.id.as_str()) {
            return;
        }
        *self.state.borrow_mut() = State { server_id: Some(server.id.clone()), ..State::default() };
        self.render();
        let id = server.id.clone();
        let cached: Option<ProtectionCache> = rt::run(async move { cache::read_json(api::CACHE_KIND, &id) }).await;
        if let Some(c) = cached {
            let mut s = self.state.borrow_mut();
            if s.server_id.as_deref() == Some(server.id.as_str()) && s.updated_at == 0 {
                s.snapshot = c.snapshot;
                s.updated_at = c.updated_at;
            }
        }
        self.render();
    }

    /// Reads everything again. True when it worked (for the polling back-off).
    async fn refresh(&self) -> bool {
        if self.busy.get() {
            self.again.set(true);
            return true;
        }
        self.busy.set(true);
        let mut ok;
        loop {
            ok = self.refresh_once().await;
            if !self.again.replace(false) {
                break;
            }
        }
        self.busy.set(false);
        ok
    }

    async fn refresh_once(&self) -> bool {
        self.switch_to_active().await;
        let Some(server) = session::active() else { return true };
        let Some(caps) = session::caps() else {
            let mut s = self.state.borrow_mut();
            s.error = session::access().error;
            s.loading = false;
            drop(s);
            self.render();
            return false;
        };
        let Some(conn) = session::conn() else { return false };
        self.state.borrow_mut().loading = true;
        let previous = self.state.borrow().snapshot.clone();
        let id = server.id.clone();
        let r = rt::run(async move {
            let snapshot = api::read(&conn, caps, &previous).await?;
            let now = crate::fmt::now_ms();
            cache::write_json(api::CACHE_KIND, &id, &ProtectionCache { updated_at: now, snapshot: snapshot.clone() });
            Ok::<_, TnError>((snapshot, now))
        })
        .await;
        let ok = r.is_ok();
        {
            let mut s = self.state.borrow_mut();
            if s.server_id.as_deref() == Some(server.id.as_str()) {
                match r {
                    Ok((snapshot, now)) => {
                        s.snapshot = snapshot;
                        s.updated_at = now;
                        s.error = None;
                    }
                    Err(e) => s.error = Some(e),
                }
                s.loading = false;
            }
        }
        self.render();
        ok
    }

    fn refresh_soon(&self) {
        let s = self.clone();
        rt::spawn_local(async move {
            s.refresh().await;
        });
    }
}

/// Runs `make(connection)` on Tokio, says `done` or what went wrong, then refreshes the tab.
fn act<F, Fut>(win: &Window, store: &Store, done: &str, make: F)
where
    F: FnOnce(Connection) -> Fut + Send + 'static,
    Fut: Future<Output = Result<(), TnError>> + Send + 'static,
{
    let conn = session::conn();
    let (win, store, done) = (win.clone(), store.clone(), done.to_string());
    rt::spawn_local(async move {
        let r = rt::run(async move {
            let c = conn.ok_or_else(|| TnError::Unreachable("no server".into()))?;
            make(c).await
        })
        .await;
        match r {
            Ok(()) => win.toast(&done),
            Err(e) => win.toast(&crate::ui::util::humanize(&anyhow::Error::new(e))),
        }
        store.refresh().await;
    });
}

/// The Protection tab's content, under its header.
pub fn tab(win: &Window, header: &adw::HeaderBar) -> gtk::Widget {
    let store = Store::new();
    let outer = gtk::Box::new(gtk::Orientation::Vertical, 0);
    outer.append(&widgets::tab_title(t("Protection")));
    outer.append(&crate::ui::parts::connection_banner(win));
    let stale = gtk::Box::new(gtk::Orientation::Vertical, 0);
    outer.append(&stale);
    let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
    body.set_margin_bottom(BOTTOM_CLEARANCE);
    outer.append(&widgets::scroll(&body));

    let render: Rc<dyn Fn()> = {
        let (win, store, body, stale) = (win.clone(), store.clone(), body.clone(), stale.clone());
        Rc::new(move || render(&win, &store, &body, &stale))
    };
    store.render.replace(Some(render.clone()));

    // Pull to refresh on Android: a refresh button here.
    let s = store.clone();
    header.pack_end(&widgets::icon_button("view-refresh-symbolic", t("Refresh"), move |_| {
        if !session::access().connected {
            session::reconnect();
        }
        s.refresh_soon();
    }));
    let r = render.clone();
    session::watch_access(&body, move || r());
    let r = render.clone();
    prefs::watch(&body, move |_| r());
    let s = store.clone();
    session::watch_active(&body, move || s.refresh_soon());
    let s = store.clone();
    session::on_connected(&body, move || s.refresh_soon());
    let s = store.clone();
    crate::ui::parts::poll(&body, POLL_S, 300, move || {
        let s = s.clone();
        async move { s.refresh().await }
    });
    let s = store.clone();
    rt::spawn_local(async move { s.switch_to_active().await });
    render();
    outer.upcast()
}

pub(crate) fn clear(b: &gtk::Box) {
    while let Some(c) = b.first_child() {
        b.remove(&c);
        crate::ui::release::removed(&c);
    }
}

/// A row with several lines under its title.
fn task_row(title: &str, lines: &[String]) -> adw::ActionRow {
    let r = widgets::row(title, Some(&lines.join("\n")), None);
    r.set_subtitle_lines(8);
    r
}

/// A row's switch; `on` gets the new value.
fn row_switch(active: bool, on: impl Fn(bool) + 'static) -> gtk::Switch {
    let s = gtk::Switch::builder().active(active).valign(gtk::Align::Center).build();
    s.connect_state_set(move |_, v| {
        on(v);
        gtk::glib::Propagation::Proceed
    });
    s
}

fn error_icon() -> gtk::Image {
    let i = gtk::Image::from_icon_name("dialog-error-symbolic");
    i.add_css_class("error-text");
    i
}

fn keep_text(unit: &str, n: i64) -> String {
    match unit.to_uppercase().as_str() {
        "HOUR" => p("kept {n} hour", "kept {n} hours", n, &[]),
        "WEEK" => p("kept {n} week", "kept {n} weeks", n, &[]),
        "MONTH" => p("kept {n} month", "kept {n} months", n, &[]),
        "YEAR" => p("kept {n} year", "kept {n} years", n, &[]),
        _ => p("kept {n} day", "kept {n} days", n, &[]),
    }
}

/// "Last success 3 days ago", shown when the latest run wasn't a success or to flag a stale backup.
fn success_text(success: Option<i64>, last: Option<&LastRun>, max_age_ms: i64) -> Option<String> {
    let Some(success) = success else {
        return if last.is_some_and(|l| l.failed()) { Some(t("No success seen by TrueCtrl yet").into()) } else { None };
    };
    let old = crate::fmt::now_ms() - success > max_age_ms;
    if last.is_some_and(|l| l.succeeded()) && !old { None } else { Some(f("Last success {a0}", &[("a0", &crate::fmt::relative_ms(success))])) }
}

/// Paints the title red when the last run failed, amber when the backup is too old.
fn run_color(r: &adw::ActionRow, last: Option<&LastRun>, stale: bool) {
    if last.is_some_and(|l| l.failed()) {
        r.add_css_class("prot-critical");
    } else if stale {
        r.add_css_class("prot-warning");
    }
}

fn render(win: &Window, store: &Store, body: &gtk::Box, stale: &gtk::Box) {
    clear(body);
    clear(stale);
    let st = store.state.borrow();
    let access = session::access();
    if access.connected || access.error.is_none() {
        if let (Some(err), true) = (&st.error, st.updated_at > 0) {
            let s = store.clone();
            stale.append(&crate::ui::parts::stale_banner(st.updated_at / 1000, &anyhow::Error::new(err.clone()), move || s.refresh_soon()));
        }
    }
    if st.updated_at == 0 {
        let server = session::active().map(|s| s.name).unwrap_or_default();
        let title = if access.loading || st.loading { t("Loading…") } else { t("Not loaded yet") };
        body.append(&widgets::empty("security-high-symbolic", title, Some(&f("Snapshot, replication, cloud sync, rsync and scrub tasks on {a0} show up here.", &[("a0", &server)]))));
        return;
    }
    let caps = session::caps();
    let has = |m: &str| caps.as_ref().is_some_and(|c| c.has(m));
    let can_snap_task = has("pool.snapshottask.update") && session::can_write(&["SNAPSHOT_TASK_WRITE"]);
    let can_run_snap = has("pool.snapshottask.run") && session::can_write(&["SNAPSHOT_TASK_WRITE"]);
    let can_repl = has("replication.run") && session::can_write(&["REPLICATION_TASK_WRITE"]);
    let can_cloud = has("cloudsync.sync") && session::can_write(&["CLOUD_SYNC_WRITE"]);
    // core.get_methods only lists what this user may call, so having the method is the role check.
    let can_rsync = has("rsynctask.run") && session::can_write(&[]);
    let can_scrub = has("pool.scrub.update") && session::can_write(&["POOL_SCRUB_WRITE"]);
    let max_age_ms = prefs::load().backup_max_age_days as i64 * DAY_MS;
    let now = crate::fmt::now_ms();
    let snap = &st.snapshot;

    // Snapshots
    let g = Group::new(None);
    let w = win.clone();
    g.add(&widgets::nav_row(t("Snapshots"), Some(t("Browse, take, roll back, clone and delete snapshots")), Some("camera-photo-symbolic"), move || open_snapshots(&w, None)));
    body.append(&g.root);

    // Periodic snapshot tasks
    let g = Group::new(Some(t("Periodic snapshots")));
    if snap.snapshot_tasks.is_empty() {
        g.set_footer(Some(t("None set up on this server.")));
    }
    for task in &snap.snapshot_tasks {
        let title = if task.recursive { format!("{} {}", task.dataset, t("(with children)")) } else { task.dataset.clone() };
        let mut lines = vec![format!("{}  ·  {}", schedule_text(task.schedule.as_ref()), keep_text(&task.lifetime_unit, task.lifetime_value)), last_run_text(task.last.as_ref())];
        lines.extend(next_run_text(task.schedule.as_ref(), task.enabled));
        let r = task_row(&title, &lines);
        run_color(&r, task.last.as_ref(), false);
        if can_run_snap {
            r.set_activatable(true);
            let (w, s, task) = (win.clone(), store.clone(), task.clone());
            r.connect_activated(move |_| confirm_run_snapshot(&w, &s, &task));
        }
        if can_snap_task {
            let (w, s, id) = (win.clone(), store.clone(), task.id);
            r.add_suffix(&row_switch(task.enabled, move |on| {
                act(&w, &s, if on { t("Task turned on") } else { t("Task turned off") }, move |c| async move { api::set_snapshot_task_enabled(&c, id, on).await });
            }));
        }
        g.add(&r);
    }
    body.append(&g.root);

    // Replication
    let g = Group::new(Some(t("Replication")));
    if snap.replications.is_empty() {
        g.set_footer(Some(t("None set up on this server.")));
    }
    for task in &snap.replications {
        let success = snap.last_success.get(&success_key("replication", task.id)).copied();
        let mut lines = vec![format!("{} → {}", task.sources.join(", "), task.target), last_run_text(task.last.as_ref())];
        lines.extend(success_text(success, task.last.as_ref(), max_age_ms));
        if !task.enabled {
            lines.push(t("Disabled").into());
        }
        let r = task_row(&task.name, &lines);
        run_color(&r, task.last.as_ref(), task.enabled && success.is_some_and(|s| now - s > max_age_ms));
        let running = task.last.as_ref().is_some_and(|l| l.running());
        if can_repl && !running {
            r.set_activatable(true);
            let (w, s, task) = (win.clone(), store.clone(), task.clone());
            r.connect_activated(move |_| confirm_run_replication(&w, &s, &task));
        }
        if task.last.as_ref().is_some_and(|l| l.failed()) {
            r.add_suffix(&error_icon());
        }
        g.add(&r);
    }
    body.append(&g.root);

    // Cloud sync and rsync
    for kind in [CloudKind::CloudSync, CloudKind::Rsync] {
        let g = Group::new(Some(if kind == CloudKind::CloudSync { t("Cloud sync") } else { t("Rsync") }));
        let tasks: Vec<&TransferTask> = snap.transfers.iter().filter(|x| x.kind == kind).collect();
        if tasks.is_empty() {
            g.set_footer(Some(t("None set up on this server.")));
        }
        for task in tasks {
            let success = snap.last_success.get(&success_key(kind.name(), task.id)).copied();
            let mut ends: Vec<&str> = [task.path.as_str(), task.remote.as_str()].into_iter().filter(|x| !x.trim().is_empty()).collect();
            if task.direction == "PULL" {
                ends.reverse();
            }
            let mut lines = vec![ends.join(" → "), last_run_text(task.last.as_ref())];
            lines.extend(success_text(success, task.last.as_ref(), max_age_ms));
            lines.extend(next_run_text(task.schedule.as_ref(), task.enabled));
            let r = task_row(&task.name, &lines);
            run_color(&r, task.last.as_ref(), task.enabled && success.is_some_and(|s| now - s > max_age_ms));
            let running = task.last.as_ref().is_some_and(|l| l.running());
            let can_run = if kind == CloudKind::CloudSync { can_cloud } else { can_rsync };
            if running && kind == CloudKind::CloudSync && can_cloud {
                r.set_activatable(true);
                let (w, s, task) = (win.clone(), store.clone(), task.clone());
                r.connect_activated(move |_| confirm_stop_cloud(&w, &s, &task));
            } else if !running && can_run {
                r.set_activatable(true);
                let (w, s, task) = (win.clone(), store.clone(), task.clone());
                r.connect_activated(move |_| confirm_run_transfer(&w, &s, &task));
            }
            if task.last.as_ref().is_some_and(|l| l.failed()) {
                r.add_suffix(&error_icon());
            }
            g.add(&r);
        }
        body.append(&g.root);
    }

    // Scrub schedules
    let g = Group::new(Some(t("Scrub schedules")));
    if snap.scrubs.is_empty() {
        g.set_footer(Some(t("None set up on this server.")));
    }
    for sc in &snap.scrubs {
        let lines = vec![
            schedule_text(Some(&sc.schedule())),
            p("Skipped when the last scrub is less than {n} day old", "Skipped when the last scrub is less than {n} days old", sc.threshold_days, &[]),
        ];
        let r = task_row(&sc.pool_name, &lines);
        if can_scrub {
            let (w, s, id) = (win.clone(), store.clone(), sc.id);
            r.add_suffix(&row_switch(sc.enabled, move |on| {
                act(&w, &s, if on { t("Task turned on") } else { t("Task turned off") }, move |c| async move { api::set_scrub_enabled(&c, id, on).await });
            }));
        }
        g.add(&r);
    }
    body.append(&g.root);
}

fn confirm_run_snapshot(win: &Window, store: &Store, task: &SnapshotTask) {
    let (w, s, id) = (win.clone(), store.clone(), task.id);
    widgets::confirm(win, &f("Snapshot {a0} now?", &[("a0", &task.dataset)]), Some(t("Takes a snapshot right away with this task's naming and retention, as if it ran on schedule.")), t("Run now"), false, move || {
        act(&w, &s, t("Snapshot taken"), move |c| async move { api::run_snapshot_task(&c, id).await });
    });
}

fn confirm_run_replication(win: &Window, store: &Store, task: &ReplicationTask) {
    let (w, s, id) = (win.clone(), store.clone(), task.id);
    widgets::confirm(win, &f("Run {a0} now?", &[("a0", &task.name)]), Some(t("Starts the replication now. It sends any snapshots the target doesn't have yet.")), t("Run now"), false, move || {
        act(&w, &s, t("Task started"), move |c| async move { api::run_replication(&c, id).await });
    });
}

fn confirm_run_transfer(win: &Window, store: &Store, task: &TransferTask) {
    let (w, s, id, kind) = (win.clone(), store.clone(), task.id, task.kind);
    let body = if kind == CloudKind::CloudSync {
        t("Starts the cloud sync now. With a sync or move transfer, files can be deleted or moved on one side to match the other.")
    } else {
        t("Starts the rsync task now. With delete turned on in the task, files missing on the source are deleted on the target.")
    };
    widgets::confirm(win, &f("Run {a0} now?", &[("a0", &task.name)]), Some(body), t("Run now"), false, move || {
        act(&w, &s, t("Task started"), move |c| async move { api::run_transfer(&c, kind, id).await });
    });
}

fn confirm_stop_cloud(win: &Window, store: &Store, task: &TransferTask) {
    let (w, s, id) = (win.clone(), store.clone(), task.id);
    widgets::confirm(win, &f("Stop {a0}?", &[("a0", &task.name)]), Some(t("Stops the running cloud sync. Files already copied stay where they are.")), t("Stop"), true, move || {
        act(&w, &s, t("Task stopped"), move |c| async move { api::abort_cloud_sync(&c, id).await });
    });
}

/// Opens one of this area's screens from a target (see the module comment); false when it isn't one.
pub fn open_target(win: &Window, parts: &[&str]) -> bool {
    match parts {
        ["snapshots"] => {
            open_snapshots(win, None);
            true
        }
        ["snapshots", rest @ ..] => {
            open_snapshots(win, Some(&rest.join("/")));
            true
        }
        _ => false,
    }
}

/// Snapshots of `dataset`, or a dataset picker when None (SnapshotsScreen.kt).
pub fn open_snapshots(win: &Window, dataset: Option<&str>) {
    snapshots::open(win, dataset);
}
