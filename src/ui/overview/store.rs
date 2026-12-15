// SPDX-License-Identifier: GPL-3.0-only
//! The Overview's data (OverviewRepository.kt): read when the Overview is visible and every 30 seconds,
//! alerts live through the alert.list event, and CPU, memory, ARC and network live through
//! reporting.realtime while the Overview is on screen. The last copy is kept sealed per server, so it
//! shows (marked as out of date) when TrueNAS can't be reached.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use crate::api::overview::{self, AlertInfo, OverviewCache, OverviewSnapshot};
use crate::api::{J, TnError};
use crate::data::{cache, session};
use crate::rt;

/// Samples kept for the live graphs: 2 minutes at one every 2 seconds.
pub const HISTORY: usize = 60;
const REALTIME_EVENT: &str = "reporting.realtime:{\"interval\":2}";
/// 25.04's update check asks the update server: at most this often.
const LEGACY_UPDATE_EVERY_MS: i64 = 6 * 60 * 60 * 1000;

#[derive(Clone, Default)]
pub struct State {
    pub server_id: Option<String>,
    pub snapshot: OverviewSnapshot,
    /// When the snapshot was last read from the server (ms); 0 = never.
    pub updated_at: i64,
    /// The last refresh failed; the snapshot is the last known state.
    pub error: Option<TnError>,
    pub loading: bool,
}

/// Live numbers from reporting.realtime, newest last.
#[derive(Clone, Default)]
pub struct Realtime {
    pub cpu: Vec<Option<f64>>,
    pub mem_used: Vec<Option<f64>>,
    pub net_in: Vec<Option<f64>>,
    pub net_out: Vec<Option<f64>>,
    pub mem_total: i64,
    pub arc_size: Option<i64>,
    /// ARC data demand hit percentage, 0–100.
    pub arc_hit: Option<f64>,
    pub cpu_temp: Option<f64>,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::default());
    static REALTIME: RefCell<Realtime> = RefCell::new(Realtime::default());
    static WATCHERS: RefCell<Vec<(gtk::glib::WeakRef<gtk::Widget>, std::rc::Weak<dyn Fn()>)>> = const { RefCell::new(Vec::new()) };
    static LIVE_WATCHERS: RefCell<Vec<(gtk::glib::WeakRef<gtk::Widget>, std::rc::Weak<dyn Fn()>)>> = const { RefCell::new(Vec::new()) };
    static BUSY: Cell<bool> = const { Cell::new(false) };
    static LEGACY_CHECKED: Cell<i64> = const { Cell::new(0) };
    static ALERT_SUB: RefCell<Option<(crate::api::Connection, rt::TaskGuard)>> = const { RefCell::new(None) };
}

pub fn state() -> State {
    STATE.with(|s| s.borrow().clone())
}

pub fn realtime() -> Realtime {
    REALTIME.with(|r| r.borrow().clone())
}

fn notify(list: &'static std::thread::LocalKey<RefCell<Vec<(gtk::glib::WeakRef<gtk::Widget>, std::rc::Weak<dyn Fn()>)>>>) {
    let fs: Vec<_> = list.with(|w| {
        let mut w = w.borrow_mut();
        w.retain(|(r, f)| r.upgrade().is_some() && f.strong_count() > 0);
        w.iter().filter_map(|(_, f)| f.upgrade()).collect()
    });
    for f in fs {
        f();
    }
}

/// Calls `f` when the Overview's data changes, while `owner` is alive.
pub fn watch(owner: &impl gtk::prelude::IsA<gtk::Widget>, f: impl Fn() + 'static) {
    use gtk::prelude::*;
    let weak = owner.upcast_ref::<gtk::Widget>().downgrade();
    WATCHERS.with(|w| w.borrow_mut().push((weak, crate::ui::release::tie(owner, Rc::new(f)))));
}

/// Calls `f` for every new live sample, while `owner` is alive.
pub fn watch_live(owner: &impl gtk::prelude::IsA<gtk::Widget>, f: impl Fn() + 'static) {
    use gtk::prelude::*;
    let weak = owner.upcast_ref::<gtk::Widget>().downgrade();
    LIVE_WATCHERS.with(|w| w.borrow_mut().push((weak, crate::ui::release::tie(owner, Rc::new(f)))));
}

/// Shows the active server's offline copy when the server changed (OverviewRepository.switchTo).
fn switch_if_needed() {
    let id = session::active().map(|s| s.id);
    if STATE.with(|s| s.borrow().server_id == id) {
        return;
    }
    REALTIME.with(|r| r.replace(Realtime::default()));
    LEGACY_CHECKED.with(|c| c.set(0));
    STATE.with(|s| s.replace(State { server_id: id.clone(), ..Default::default() }));
    ALERT_SUB.with(|a| a.replace(None));
    notify(&WATCHERS);
    let Some(id) = id else { return };
    rt::spawn_local(async move {
        let i2 = id.clone();
        let cached = rt::run(async move { tokio::task::spawn_blocking(move || cache::read_json::<OverviewCache>("overview", &i2)).await.ok().flatten() }).await;
        if let Some(c) = cached {
            let mut changed = false;
            STATE.with(|s| {
                let mut s = s.borrow_mut();
                if s.server_id.as_deref() == Some(&id) && s.updated_at == 0 {
                    s.snapshot = c.snapshot;
                    s.updated_at = c.updated_at;
                    changed = true;
                }
            });
            if changed {
                notify(&WATCHERS);
            }
        }
    });
}

fn write_cache(id: String, c: OverviewCache) {
    rt::spawn_local(async move {
        let _ = rt::run(async move { tokio::task::spawn_blocking(move || cache::write_json("overview", &id, &c)).await }).await;
    });
}

/// Reads everything now. Errors are kept in the state; the last known Overview stays visible.
/// Resolves to whether it worked (for polling).
pub async fn refresh(force: bool) -> bool {
    switch_if_needed();
    follow_alerts();
    let Some(server) = session::active() else { return true };
    if BUSY.with(|b| b.replace(true)) {
        return true;
    }
    let access = session::access();
    let (Some(caps), Some(conn)) = (access.caps.clone(), session::conn()) else {
        // Not signed in yet: the connection banner explains why; keep the cached view.
        STATE.with(|s| {
            let mut s = s.borrow_mut();
            s.error = access.error.clone();
            s.loading = false;
        });
        BUSY.with(|b| b.set(false));
        notify(&WATCHERS);
        return access.error.is_none();
    };
    STATE.with(|s| s.borrow_mut().loading = true);
    notify(&WATCHERS);
    let previous = state().snapshot;
    let now = crate::fmt::now_ms();
    let check_legacy = force || previous.update.is_none() || now - LEGACY_CHECKED.with(|c| c.get()) >= LEGACY_UPDATE_EVERY_MS;
    if check_legacy {
        LEGACY_CHECKED.with(|c| c.set(now));
    }
    let r = rt::run(async move { overview::read(&conn, &caps, &previous, check_legacy).await }).await;
    BUSY.with(|b| b.set(false));
    if STATE.with(|s| s.borrow().server_id.as_deref() != Some(&server.id)) {
        return true;
    }
    let ok = r.is_ok();
    STATE.with(|s| {
        let mut s = s.borrow_mut();
        s.loading = false;
        match r {
            Ok(snap) => {
                s.snapshot = snap;
                s.updated_at = crate::fmt::now_ms();
                s.error = None;
                write_cache(server.id.clone(), OverviewCache { updated_at: s.updated_at, snapshot: s.snapshot.clone() });
            }
            Err(e) => s.error = Some(e),
        }
    });
    notify(&WATCHERS);
    ok
}

/// Re-reads only the alerts (after the alert.list event, or dismissing one).
pub async fn refresh_alerts() {
    let Some(server) = session::active() else { return };
    if !session::has("alert.list") {
        return;
    }
    let Some(conn) = session::conn() else { return };
    let Ok(list) = rt::run(async move { overview::alerts(&conn).await }).await else { return };
    let mut cache_copy = None;
    STATE.with(|s| {
        let mut s = s.borrow_mut();
        if s.server_id.as_deref() == Some(&server.id) {
            s.snapshot.alerts = list;
            cache_copy = Some(OverviewCache { updated_at: s.updated_at, snapshot: s.snapshot.clone() });
        }
    });
    if let Some(c) = cache_copy {
        write_cache(server.id, c);
    }
    notify(&WATCHERS);
}

/// Dismisses (`dismiss`) or restores an alert, then re-reads the list.
pub async fn set_dismissed(uuid: String, dismiss: bool) -> anyhow::Result<()> {
    let conn = session::require()?;
    rt::run(async move { overview::set_dismissed(&conn, &uuid, dismiss).await }).await?;
    refresh_alerts().await;
    Ok(())
}

/// Alerts change on their own: re-read the list whenever TrueNAS says it changed (debounced).
fn follow_alerts() {
    let Some(conn) = session::conn() else { return };
    if ALERT_SUB.with(|a| a.borrow().as_ref().is_some_and(|(c, _)| c.same(&conn))) {
        return;
    }
    let key = conn.clone();
    let pending = Rc::new(Cell::new(false));
    let guard = rt::forward(
        move || conn.subscribe("alert.list"),
        move |_ev| {
            if pending.replace(true) {
                return;
            }
            let p = pending.clone();
            gtk::glib::timeout_add_local_once(std::time::Duration::from_millis(500), move || {
                p.set(false);
                rt::spawn_local(refresh_alerts());
            });
        },
    );
    ALERT_SUB.with(|a| a.replace(Some((key, guard))));
}

/// Follows reporting.realtime while the returned guard lives (the Overview is on screen).
pub fn follow_realtime() -> Option<rt::TaskGuard> {
    let conn = session::conn()?;
    Some(rt::forward(
        move || conn.subscribe(REALTIME_EVENT),
        |e: crate::api::RpcEvent| {
            let f = &e.fields;
            REALTIME.with(|r| {
                let mut r = r.borrow_mut();
                let cpu = f.at("cpu.cpu.usage").f();
                let mem = f.g("memory");
                let total = mem.g("physical_memory_total").i().unwrap_or(r.mem_total);
                let used = match (total > 0, mem.g("physical_memory_available").i()) {
                    (true, Some(avail)) => Some((total - avail) as f64),
                    _ => None,
                };
                let (mut net_in, mut net_out) = (None, None);
                if let Some(ifaces) = f.g("interfaces").as_object() {
                    net_in = Some(ifaces.values().map(|i| i.g("received_bytes_rate").f().unwrap_or(0.0)).sum());
                    net_out = Some(ifaces.values().map(|i| i.g("sent_bytes_rate").f().unwrap_or(0.0)).sum());
                }
                fn push(v: &mut Vec<Option<f64>>, x: Option<f64>) {
                    v.push(x);
                    if v.len() > HISTORY {
                        v.remove(0);
                    }
                }
                push(&mut r.cpu, cpu);
                push(&mut r.mem_used, used);
                push(&mut r.net_in, net_in);
                push(&mut r.net_out, net_out);
                r.mem_total = total;
                if let Some(a) = mem.g("arc_size").i() {
                    r.arc_size = Some(a);
                }
                if let Some(h) = f.at("zfs.demand_data_hit_percentage").f() {
                    r.arc_hit = Some(h);
                }
                if let Some(t) = f.at("cpu.cpu.temp").f().filter(|t| *t > 0.0) {
                    r.cpu_temp = Some(t);
                }
            });
            notify(&LIVE_WATCHERS);
        },
    ))
}

/// The alerts, sorted: active first (most serious, then newest), then dismissed ones.
pub fn sorted_alerts() -> Vec<AlertInfo> {
    let mut list = state().snapshot.alerts;
    list.sort_by(|a, b| a.dismissed.cmp(&b.dismissed).then(a.severity().cmp(&b.severity())).then(b.at_ms.unwrap_or(0).cmp(&a.at_ms.unwrap_or(0))));
    list
}
