// SPDX-License-Identifier: GPL-3.0-only
//! Notifications (Checker.kt, Notifier.kt, NotifyWorker.kt, DiskHealth.kt, DiskHealthWorker.kt,
//! Ntfy.kt, Push.kt), on Linux.
//!
//! - **Background checks**: every 15, 30, 60 or 120 minutes TrueCtrl checks every saved server over
//!   its own short, read-only connection and notifies when something starts going wrong: one
//!   notification per problem, withdrawn when it goes; new alerts, failed tasks and updates once.
//! - **Disk health**: a separate check (15 minutes to once a day) of pool status, the disks in the
//!   pools, SMART self-tests (25.04) and TrueNAS's disk alerts, optionally also posted to the user's
//!   own ntfy topic.
//! - **Push**: TrueNAS's Slack-type alert service posts `{"text": …}` to a topic on the user's own ntfy
//!   server; TrueCtrl listens on that topic over HTTP streaming (ntfy's /json endpoint), shows the
//!   alert and checks again straight away. (On Android the ntfy app does the listening.)
//!
//! With any of them on, TrueCtrl keeps running with the window closed and starts at login with
//! --background (an XDG autostart entry), as the Android app's WorkManager jobs do. What the checks
//! remember is sealed per server (cache kinds "notify" and "disk-health").

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use base64::Engine;
use futures_util::StreamExt;
use gtk::{gio, glib};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::api::overview::{self, AlertInfo, AttentionItem, OverviewSnapshot, PoolInfo, Severity, TaskKind};
use crate::api::{Capabilities, Connection, J, TnError, TnVersion};
use crate::data::servers::{self, Server};
use crate::data::{cache, lock, prefs};
use crate::i18n::{f, t};
use crate::rt;

// ---------------------------------------------------------------- events

pub const EV_ALERT: &str = "NEW_ALERT";
pub const EV_POOL: &str = "POOL_UNHEALTHY";
pub const EV_POOL_FULL: &str = "POOL_FULL";
pub const EV_SMART: &str = "SMART";
pub const EV_SCRUB: &str = "SCRUB_ERRORS";
pub const EV_TASK: &str = "TASK_FAILED";
pub const EV_APP: &str = "APP_CRASHED";
pub const EV_UPDATES: &str = "UPDATES";
pub const EV_UNREACHABLE: &str = "UNREACHABLE";

/// An event's name and what it covers (NotifyEvent).
pub fn event_label(e: &str) -> (&'static str, &'static str) {
    match e {
        EV_ALERT => (t("New TrueNAS alerts"), t("Any alert TrueNAS raises at the chosen level or above")),
        EV_POOL => (t("Pool not healthy"), t("A pool is degraded, faulted, offline or has errors")),
        EV_POOL_FULL => (t("Pool filling up"), t("A pool passes your usage warning level")),
        EV_SMART => (t("Disk health"), t("S.M.A.R.T. errors, failed self-tests and disks running too hot")),
        EV_SCRUB => (t("Scrub errors"), t("A scrub found damaged data")),
        EV_TASK => (t("Failed tasks"), t("Replication, periodic snapshot, cloud sync or rsync tasks that failed")),
        EV_APP => (t("App crashed"), t("An app stopped with an error")),
        EV_UPDATES => (t("TrueNAS updates"), t("Once for each new version")),
        _ => (t("Server unreachable"), t("Two checks in a row couldn't reach TrueNAS, or its sign-in stopped working")),
    }
}

/// The least serious alert level that notifies (Severity), as shown in the settings.
pub fn level_label(s: Severity) -> &'static str {
    match s {
        Severity::Critical => t("Only errors and critical alerts"),
        Severity::Warning => t("Warnings and worse"),
        Severity::Info => t("Everything, including info"),
    }
}

/// One notification to show. `key` identifies it, so it can be replaced or withdrawn later.
#[derive(Clone, Debug)]
struct Alert {
    key: String,
    severity: Severity,
    title: String,
    text: String,
    /// What a tap opens (a crate::ui::open_target path).
    open: &'static str,
}

fn task_kind_label(k: TaskKind) -> &'static str {
    match k {
        TaskKind::Replication => t("Replication"),
        TaskKind::Snapshot => t("Snapshot task"),
        TaskKind::CloudSync => t("Cloud sync"),
        TaskKind::Rsync => t("Rsync"),
    }
}

// ---------------------------------------------------------------- the background check (Checker.kt)

/// What a server looked like at the last check, so only changes are notified. Kept per server.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct CheckState {
    /// Conditions that were true last time (and have been notified).
    pub active: BTreeSet<String>,
    /// Alerts (by uuid) already seen.
    pub seen_alerts: BTreeSet<String>,
    /// Failed task runs already seen ("kind:id:time").
    pub seen_failures: BTreeSet<String>,
    /// The update version last notified.
    pub notified_update: Option<String>,
    /// Checks in a row that couldn't reach the server.
    pub unreachable_count: i64,
    pub last_check_at: i64,
    /// "ok" or "failed".
    pub last_result: String,
}

struct CheckResult {
    post: Vec<Alert>,
    cancel: BTreeSet<String>,
    state: CheckState,
}

struct Config {
    p: prefs::Prefs,
    many_servers: bool,
}

fn min_level(p: &prefs::Prefs) -> Severity {
    Severity::parse(&p.notify_min_level).unwrap_or(Severity::Warning)
}

/// Turns one snapshot into notifications (Checker.evaluate). The first check of a server only
/// remembers what's already there, so adding a server doesn't flood the phone.
fn evaluate(server: &Server, snapshot: &OverviewSnapshot, cfg: &Config, prev: &CheckState, now: i64) -> CheckResult {
    let n = &cfg.p;
    let first = prev.last_check_at == 0;
    let prefix = if cfg.many_servers { format!("{}: ", server.name) } else { String::new() };
    let key = |k: &str| format!("{}:{k}", server.id);
    let mut conditions: BTreeMap<String, Alert> = BTreeMap::new();
    let mut events = vec![];
    // Conditions, from the same rules as the Overview's attention list.
    for item in overview::attention(snapshot, n.pool_warn_percent, now, n.backup_max_age_days) {
        match &item {
            // With the disk-health check on, it reports pool status itself (once, not twice).
            AttentionItem::PoolUnhealthy(pool) if n.event_on(EV_POOL) && !n.disk_health => {
                let k = key(&format!("pool:{}:health", pool.name));
                let text = pool.status_detail.clone().unwrap_or_else(|| t("Check the pool and its disks in TrueCtrl.").into());
                conditions.insert(k.clone(), Alert { key: k, severity: item.severity(), title: prefix.clone() + &f("Pool {a0} is {a1}", &[("a0", &pool.name), ("a1", &pool.status)]), text, open: "storage" });
            }
            AttentionItem::PoolFull(pool, fr, sev) if n.event_on(EV_POOL_FULL) => {
                let k = key(&format!("pool:{}:full", pool.name));
                let pct = (fr * 100.0) as i64;
                conditions.insert(k.clone(), Alert { key: k, severity: *sev, title: prefix.clone() + &f("Pool {a0} is {a1}% full", &[("a0", &pool.name), ("a1", &pct)]), text: t("Free up space or add capacity before it fills up.").into(), open: "storage" });
            }
            AttentionItem::ScrubErrors(pool, errors) if n.event_on(EV_SCRUB) => {
                let k = key(&format!("pool:{}:scrub", pool.name));
                conditions.insert(k.clone(), Alert { key: k, severity: Severity::Critical, title: prefix.clone() + &f("Scrub of {a0} found {a1} errors", &[("a0", &pool.name), ("a1", errors)]), text: t("ZFS found damaged data. Check the pool and its disks.").into(), open: "storage" });
            }
            AttentionItem::AppCrashed(app) if n.event_on(EV_APP) => {
                let k = key(&format!("app:{}", app.name));
                conditions.insert(k.clone(), Alert { key: k, severity: Severity::Critical, title: prefix.clone() + &f("App {a0} crashed", &[("a0", &app.name)]), text: t("Open TrueCtrl to see the app's state.").into(), open: "apps" });
            }
            _ => {}
        }
    }
    // New TrueNAS alerts. With push on, TrueNAS sends them itself, so they're only remembered here.
    let live: Vec<&AlertInfo> = snapshot.alerts.iter().filter(|a| !a.dismissed).collect();
    if !first && !n.notify_push {
        for a in &live {
            if prev.seen_alerts.contains(&a.uuid) || a.severity() > min_level(n) {
                continue;
            }
            // Disk alerts are the disk-health check's, when it's on.
            if n.disk_health && is_disk_alert(&a.klass) {
                continue;
            }
            let k = a.klass.to_lowercase();
            let smart = k.contains("smart") || a.klass.starts_with("DiskTemperature");
            let ev = if smart { EV_SMART } else { EV_ALERT };
            if !n.event_on(ev) {
                continue;
            }
            let text = overview::alert_text(&a.text);
            let head: String = text.lines().find(|l| !l.trim().is_empty()).unwrap_or("").chars().take(120).collect();
            events.push(Alert {
                key: key(&format!("alert:{}", a.uuid)),
                severity: a.severity(),
                title: prefix.clone() + if head.is_empty() { t("TrueNAS alert") } else { &head },
                text: text.chars().take(600).collect(),
                open: "alerts",
            });
        }
    }
    // An alert that's gone (or dismissed) takes its notification with it.
    let live_ids: BTreeSet<String> = live.iter().map(|a| a.uuid.clone()).collect();
    let gone: Vec<String> = prev.seen_alerts.difference(&live_ids).cloned().collect();
    // Failed tasks, once per failed run.
    let mut failure_keys = BTreeSet::new();
    for task in snapshot.tasks.iter().filter(|x| x.enabled && x.failed()) {
        let fk = format!("{:?}:{}:{}", task.kind, task.id, task.at_ms.unwrap_or(0));
        if !first && n.event_on(EV_TASK) && !prev.seen_failures.contains(&fk) {
            events.push(Alert {
                key: key(&format!("task:{fk}")),
                severity: Severity::Critical,
                title: prefix.clone() + &f("{a0} failed: {a1}", &[("a0", &task_kind_label(task.kind)), ("a1", &task.name)]),
                text: task.error.clone().unwrap_or_else(|| t("TrueNAS didn't say why.").into()),
                open: "protection",
            });
        }
        failure_keys.insert(fk);
    }
    // An update, once per version.
    let mut notified_update = prev.notified_update.clone();
    if let Some(v) = snapshot.update.as_ref().filter(|u| u.available).and_then(|u| u.version.clone()) {
        if Some(&v) != prev.notified_update.as_ref() {
            if !first && n.event_on(EV_UPDATES) {
                events.push(Alert { key: key("update"), severity: Severity::Info, title: prefix.clone() + &f("TrueNAS {a0} is available", &[("a0", &v)]), text: t("Open TrueCtrl or the TrueNAS web UI to update.").into(), open: "updates" });
            }
            notified_update = Some(v);
        }
    }
    let mut post: Vec<Alert> = conditions.iter().filter(|(k, _)| !prev.active.contains(*k)).map(|(_, a)| a.clone()).collect();
    post.extend(events);
    let mut cancel: BTreeSet<String> = prev.active.iter().filter(|k| !conditions.contains_key(*k)).cloned().collect();
    cancel.extend(gone.iter().map(|g| key(&format!("alert:{g}"))));
    cancel.insert(key("unreachable"));
    CheckResult {
        post,
        cancel,
        state: CheckState {
            active: conditions.keys().cloned().collect(),
            seen_alerts: live_ids,
            seen_failures: failure_keys,
            notified_update,
            unreachable_count: 0,
            last_check_at: now,
            last_result: "ok".into(),
        },
    }
}

/// Notified after two failed checks in a row, so a single blip doesn't wake anyone. A refused sign-in is told at once,
/// and once until one is taken again, also when the server couldn't be reached just before.
fn unreachable(server: &Server, cfg: &Config, prev: CheckState, error: &TnError, now: i64) -> CheckResult {
    let count = prev.unreachable_count + 1;
    let k = format!("{}:unreachable", server.id);
    let signin = format!("{}:signin", server.id);
    let title = match error {
        TnError::BadApiKey | TnError::KeyExpired | TnError::BadPassword | TnError::Denied(_) => "{a0} refused the sign-in",
        TnError::NeedsSignIn | TnError::SignInDamaged => "Sign in to {a0} again",
        _ => "Can't reach {a0}",
    };
    let about_signin = title != "Can't reach {a0}";
    let told = prev.active.contains(&signin) || (!about_signin && prev.active.contains(&k));
    let mut post = vec![];
    if (count >= 2 || error.needs_user()) && !told && cfg.p.event_on(EV_UNREACHABLE) {
        post.push(Alert { key: k.clone(), severity: Severity::Warning, title: f(title, &[("a0", &server.name)]), text: crate::ui::util::error_message(error, &server.host()), open: "overview" });
    }
    let mut active = prev.active.clone();
    if !post.is_empty() {
        active.insert(k);
        if about_signin {
            active.insert(signin);
        }
    }
    CheckResult { post, cancel: BTreeSet::new(), state: CheckState { active, unreachable_count: count, last_check_at: now, last_result: "failed".into(), ..prev } }
}

/// Opens a background connection and waits (30 s at most) until it's signed in.
async fn connect(server: &Server) -> (Connection, Result<std::sync::Arc<Capabilities>, TnError>) {
    let c = Connection::background(server.clone());
    c.start();
    let mut rx = c.watch();
    let r = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            {
                let a = rx.borrow_and_update();
                if a.connected {
                    if let Some(caps) = a.caps.clone() {
                        return Ok(caps);
                    }
                }
                if let Some(e) = a.error.as_ref().filter(|e| e.needs_user()) {
                    return Err(e.clone());
                }
            }
            if rx.changed().await.is_err() {
                return Err(TnError::Unreachable("closed".into()));
            }
        }
    })
    .await
    .unwrap_or_else(|_| Err(c.access().error.unwrap_or(TnError::Unreachable("timeout".into()))));
    (c, r)
}

async fn check_server(server: &Server, cfg: &Config, prev: CheckState) -> CheckResult {
    let now = crate::fmt::now_ms();
    let (c, caps) = connect(server).await;
    let r = match caps {
        Ok(caps) => match overview::read(&c, &caps, &OverviewSnapshot::default(), false).await {
            Ok(s) => evaluate(server, &s, cfg, &prev, now),
            Err(e) => unreachable(server, cfg, prev, &e, now),
        },
        // It wasn't asked anything: nothing is known, and nothing is told.
        Err(TnError::KeyringSilent | TnError::Locked) => CheckResult { post: vec![], cancel: BTreeSet::new(), state: prev },
        Err(e) => unreachable(server, cfg, prev, &e, now),
    };
    c.stop();
    r
}

/// The last check of a server (for the settings screen). Any thread; reads the keyring.
pub fn last_check(server_id: &str) -> CheckState {
    cache::note("notify", server_id).unwrap_or_default()
}

/// The sign-ins are sealed with the app lock and it's locked: nothing can sign in now.
fn sealed_and_locked() -> bool {
    lock::enabled() && !lock::is_open() && servers::any_sealed()
}

/// The server wasn't removed while it was being checked. (Nothing is told or kept about it then.)
fn still_saved(id: &str) -> bool {
    servers::current().iter().any(|s| s.id == id)
}

/// One check of every saved server (NotifyWorker.doWork). Runs on Tokio.
async fn run_checks() -> Vec<(Vec<Alert>, BTreeSet<String>)> {
    if sealed_and_locked() {
        return vec![];
    }
    let list = servers::current();
    let cfg = Config { p: prefs::read(), many_servers: list.len() > 1 };
    let mut out = vec![];
    for s in list {
        let id = s.id.clone();
        // What was told already isn't known while the keyring is silent: the next check, then.
        let Ok(Ok(prev)) = tokio::task::spawn_blocking(move || cache::note::<CheckState>("notify", &id)).await else { continue };
        let r = check_server(&s, &cfg, prev).await;
        if !still_saved(&s.id) {
            continue;
        }
        let (id, st) = (s.id.clone(), r.state.clone());
        let _ = tokio::task::spawn_blocking(move || cache::keep_note("notify", &id, &st)).await;
        out.push((r.post, r.cancel));
    }
    out
}

// ---------------------------------------------------------------- disk health (DiskHealth.kt)

/// TrueNAS alert classes about disks, matched by prefix (they changed between versions).
const DISK_ALERT_PREFIXES: [&str; 7] = ["SMART", "Smartd", "DiskTemperature", "VolumeStatus", "BootPoolStatus", "DiskFailure", "Disk Failure"];

pub fn is_disk_alert(klass: &str) -> bool {
    let k = klass.trim_end_matches("AlertClass").trim_end_matches("Alert").to_lowercase();
    DISK_ALERT_PREFIXES.iter().any(|p| k.starts_with(&p.to_lowercase()))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DiskProblem {
    PoolStatus,
    DiskState,
    DiskErrors,
    SmartTest,
    Alert,
}

/// One problem. `key` stays the same while the problem lasts, so it's notified once.
#[derive(Clone, Debug)]
struct DiskFinding {
    key: String,
    problem: DiskProblem,
    severity: Severity,
    subject: String,
    pool: Option<String>,
    detail: Option<String>,
}

/// A disk in a pool's layout, with its error counts.
struct PoolDisk {
    name: String,
    status: String,
    read: i64,
    write: i64,
    checksum: i64,
}

fn pool_disks(pool: &Value) -> Vec<PoolDisk> {
    fn walk(v: &Value, out: &mut Vec<PoolDisk>) {
        let children = v.g("children").arr();
        if children.is_empty() {
            let stats = v.g("stats");
            let name = v.g("disk").s().or_else(|| v.at("unavail_disk.name").s()).map(str::to_string).unwrap_or_else(|| v.g("name").st());
            out.push(PoolDisk { name, status: v.g("status").st(), read: stats.g("read_errors").i().unwrap_or(0), write: stats.g("write_errors").i().unwrap_or(0), checksum: stats.g("checksum_errors").i().unwrap_or(0) });
        } else {
            for c in children {
                walk(c, out);
            }
        }
    }
    let mut out = vec![];
    for g in ["data", "special", "dedup", "log", "cache", "spare"] {
        for v in pool.at(&format!("topology.{g}")).arr() {
            walk(v, &mut out);
        }
    }
    out
}

struct DiskInput {
    pools: Vec<(PoolInfo, Vec<PoolDisk>)>,
    alerts: Vec<AlertInfo>,
    /// The newest finished SMART self-test per disk: (status, text, lifetime) (TrueNAS 25.04).
    smart: BTreeMap<String, (String, String, Option<i64>)>,
}

fn disk_input(pools: &Value, alerts: &Value, smart: &Value) -> DiskInput {
    let pools = pools.arr().iter().filter_map(|p| PoolInfo::from(p).map(|i| (i, pool_disks(p)))).collect();
    let alerts = alerts.arr().iter().filter_map(AlertInfo::from).collect();
    let mut sm = BTreeMap::new();
    for e in smart.arr() {
        let Some(disk) = e.g("disk").s() else { continue };
        // smartctl lists the newest first; a test that's still running doesn't count.
        if let Some(test) = e.g("tests").arr().iter().find(|x| !x.g("status").st().eq_ignore_ascii_case("RUNNING")) {
            let status = test.g("status").st();
            let text = test.g("status_verbose").s().map(str::to_string).unwrap_or_else(|| status.clone());
            sm.insert(disk.to_string(), (status, text, test.g("lifetime").i()));
        }
    }
    DiskInput { pools, alerts, smart: sm }
}

fn findings(input: &DiskInput) -> Vec<DiskFinding> {
    let mut out: Vec<DiskFinding> = vec![];
    let mut add = |f: DiskFinding| {
        if !out.iter().any(|x| x.key == f.key) {
            out.push(f);
        }
    };
    let ok = |s: &str| s.is_empty() || s.eq_ignore_ascii_case("ONLINE");
    for (info, disks) in &input.pools {
        let status = info.status.to_uppercase();
        if !ok(&status) || !info.healthy {
            add(DiskFinding {
                key: format!("pool:{}:{status}", info.name),
                problem: DiskProblem::PoolStatus,
                severity: if info.is_online() { Severity::Warning } else { Severity::Critical },
                subject: info.name.clone(),
                pool: None,
                detail: Some(info.status_detail.clone().unwrap_or_else(|| info.status.clone())),
            });
        }
        for d in disks {
            let st = d.status.to_uppercase();
            if !ok(&st) {
                add(DiskFinding { key: format!("disk:{}:{}:{st}", info.name, d.name), problem: DiskProblem::DiskState, severity: if st == "DEGRADED" { Severity::Warning } else { Severity::Critical }, subject: d.name.clone(), pool: Some(info.name.clone()), detail: Some(st.clone()) });
            }
            if d.read + d.write + d.checksum > 0 {
                // The counts are part of the key: more errors later are a new warning.
                let counts = format!("{}/{}/{}", d.read, d.write, d.checksum);
                add(DiskFinding { key: format!("errors:{}:{}:{counts}", info.name, d.name), problem: DiskProblem::DiskErrors, severity: Severity::Warning, subject: d.name.clone(), pool: Some(info.name.clone()), detail: Some(counts) });
            }
        }
    }
    for (disk, (status, text, lifetime)) in &input.smart {
        if status.eq_ignore_ascii_case("FAILED") {
            add(DiskFinding { key: format!("smart:{disk}:{}", lifetime.unwrap_or(0)), problem: DiskProblem::SmartTest, severity: Severity::Critical, subject: disk.clone(), pool: None, detail: Some(if text.trim().is_empty() { status.clone() } else { text.clone() }) });
        }
    }
    for a in &input.alerts {
        if a.dismissed || !is_disk_alert(&a.klass) || a.severity() == Severity::Info {
            continue;
        }
        add(DiskFinding { key: format!("alert:{}", a.uuid), problem: DiskProblem::Alert, severity: a.severity(), subject: a.klass.clone(), pool: None, detail: Some(a.text.clone()) });
    }
    out.sort_by_key(|f| f.severity);
    out
}

/// What a server's disks looked like at the last check, kept per server.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct DiskHealthState {
    /// Keys of the problems found last time (and already notified).
    pub active: BTreeSet<String>,
    pub last_check_at: i64,
    /// "ok" or "failed".
    pub last_result: String,
}

pub fn disk_last(server_id: &str) -> DiskHealthState {
    cache::note("disk-health", server_id).unwrap_or_default()
}

/// One finding as a sentence, for the notification and the ntfy message.
fn finding_line(f0: &DiskFinding) -> String {
    let d = f0.detail.clone().unwrap_or_default();
    let pool = f0.pool.clone().unwrap_or_default();
    match f0.problem {
        DiskProblem::PoolStatus => f("Pool {a0} is {a1}", &[("a0", &f0.subject), ("a1", &d)]),
        DiskProblem::DiskState => f("Disk {a0} in pool {a1} is {a2}", &[("a0", &f0.subject), ("a1", &pool), ("a2", &d)]),
        DiskProblem::DiskErrors => {
            let n: Vec<i64> = d.split('/').map(|x| x.parse().unwrap_or(0)).collect();
            let g = |i: usize| n.get(i).copied().unwrap_or(0);
            f("Disk {a0} in pool {a1} has errors: {a2} read, {a3} write, {a4} checksum", &[("a0", &f0.subject), ("a1", &pool), ("a2", &g(0)), ("a3", &g(1)), ("a4", &g(2))])
        }
        DiskProblem::SmartTest => f("Disk {a0} failed its latest SMART self-test: {a1}", &[("a0", &f0.subject), ("a1", &d)]),
        DiskProblem::Alert => overview::alert_text(&d).lines().find(|l| !l.trim().is_empty()).unwrap_or("").chars().take(200).collect(),
    }
}

async fn opt_call(c: &Connection, has: bool, method: &'static str) -> Result<Value, TnError> {
    if !has {
        return Ok(Value::Null);
    }
    match c.call(method, json!([])).await {
        Ok(v) => Ok(v),
        Err(TnError::Forbidden(_) | TnError::MethodMissing(_) | TnError::Call { .. }) => Ok(Value::Null),
        Err(e) => Err(e),
    }
}

/// The problems that weren't there at the last check.
fn not_told<'a>(found: &'a [DiskFinding], prev: &DiskHealthState) -> Vec<&'a DiskFinding> {
    found.iter().filter(|x| !prev.active.contains(&x.key)).collect()
}

fn disk_checked(active: BTreeSet<String>, now: i64) -> DiskHealthState {
    DiskHealthState { active, last_check_at: now, last_result: "ok".into() }
}

/// The server didn't answer: what was told stays known.
fn disk_failed(prev: DiskHealthState, now: i64) -> DiskHealthState {
    DiskHealthState { last_check_at: now, last_result: "failed".into(), ..prev }
}

/// One disk-health check of every saved server (DiskHealthWorker.doWork). Runs on Tokio.
async fn run_disk_checks() -> Vec<(Vec<Alert>, BTreeSet<String>)> {
    if sealed_and_locked() {
        return vec![];
    }
    let p = prefs::read();
    let list = servers::current();
    let many = list.len() > 1;
    // (A token that can't be read: nothing is posted, not a post without it.)
    let token = if p.ntfy_post { tokio::task::spawn_blocking(servers::ntfy_token).await.ok().and_then(|r| r.ok()) } else { None };
    let target = token.and_then(|token| ntfy_target(&p.ntfy_server, &p.ntfy_topic, &token, &p.ntfy_cert_pin).ok());
    let mut out = vec![];
    for s in list {
        let id = s.id.clone();
        let Ok(Ok(prev)) = tokio::task::spawn_blocking(move || cache::note::<DiskHealthState>("disk-health", &id)).await else { continue };
        let now = crate::fmt::now_ms();
        let (c, caps) = connect(&s).await;
        let silent = matches!(caps, Err(TnError::KeyringSilent | TnError::Locked));
        let input = match caps {
            Ok(caps) => {
                let (pools, alerts, smart) = tokio::join!(
                    opt_call(&c, caps.has("pool.query"), "pool.query"),
                    opt_call(&c, caps.has("alert.list"), "alert.list"),
                    opt_call(&c, caps.has_smart_api() && caps.has("smart.test.results"), "smart.test.results"),
                );
                match (pools, alerts, smart) {
                    (Ok(a), Ok(b), Ok(c3)) => Some(disk_input(&a, &b, &c3)),
                    _ => None,
                }
            }
            Err(_) => None,
        };
        c.stop();
        if silent || !still_saved(&s.id) {
            continue;
        }
        let Some(input) = input else {
            let st = disk_failed(prev, now);
            let id = s.id.clone();
            let _ = tokio::task::spawn_blocking(move || cache::keep_note("disk-health", &id, &st)).await;
            continue;
        };
        let found = findings(&input);
        let keys: BTreeSet<String> = found.iter().map(|x| x.key.clone()).collect();
        let fresh = not_told(&found, &prev);
        let nkey = |k: &str| format!("{}:disk:{k}", s.id);
        let cancel: BTreeSet<String> = prev.active.difference(&keys).map(|k| nkey(k)).collect();
        let posts: Vec<Alert> = fresh
            .iter()
            .map(|x| {
                let title = if x.severity == Severity::Critical { t("Disk problem") } else { t("Disk warning") };
                Alert { key: nkey(&x.key), severity: x.severity, title: if many { format!("{}: {title}", s.name) } else { title.to_string() }, text: finding_line(x), open: "storage" }
            })
            .collect();
        if let (Some(target), false) = (&target, fresh.is_empty()) {
            // Best effort: the phone's own notifications are already there if the ntfy server can't be reached.
            let body = fresh.iter().map(|x| finding_line(x)).collect::<Vec<_>>().join("\n");
            let worst = fresh.iter().map(|x| x.severity).min().unwrap_or(Severity::Warning);
            let title = f("Disk health on {a0}", &[("a0", &s.name)]);
            let _ = ntfy_publish(target, &title, &body, worst).await;
        }
        let st = disk_checked(keys, now);
        let id = s.id.clone();
        let _ = tokio::task::spawn_blocking(move || cache::keep_note("disk-health", &id, &st)).await;
        out.push((posts, cancel));
    }
    out
}

// ---------------------------------------------------------------- ntfy publishing (Ntfy.kt)

/// Where disk-health warnings are also posted: a topic on the user's own ntfy server.
#[derive(Clone, Debug)]
pub struct NtfyTarget {
    pub server: String,
    pub topic: String,
    pub token: String,
    pub cert_pin: String,
}

/// Why a target can't be used, for the settings screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NtfyProblem {
    NoServer,
    BadServer,
    NoTopic,
    BadTopic,
    TokenOverHttp,
}

/// Checks what the user typed: the target, or what's wrong with it.
pub fn ntfy_target(server: &str, topic: &str, token: &str, cert_pin: &str) -> Result<NtfyTarget, NtfyProblem> {
    let s = server.trim().trim_end_matches('/');
    if s.is_empty() {
        return Err(NtfyProblem::NoServer);
    }
    let with_scheme = if s.contains("://") { s.to_string() } else { format!("https://{s}") };
    let u = url::Url::parse(&with_scheme).map_err(|_| NtfyProblem::BadServer)?;
    if !(u.scheme() == "https" || u.scheme() == "http") || u.host_str().is_none_or(|h| h.is_empty()) || u.query().is_some() || u.fragment().is_some() {
        return Err(NtfyProblem::BadServer);
    }
    let tp = topic.trim().trim_start_matches('/');
    if tp.is_empty() {
        return Err(NtfyProblem::NoTopic);
    }
    if tp.len() > 64 || !tp.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        return Err(NtfyProblem::BadTopic);
    }
    if u.scheme() == "http" && !token.trim().is_empty() {
        return Err(NtfyProblem::TokenOverHttp);
    }
    Ok(NtfyTarget { server: with_scheme.trim_end_matches('/').to_string(), topic: tp.to_string(), token: token.trim().to_string(), cert_pin: cert_pin.to_string() })
}

/// Why posting failed.
#[derive(Debug)]
pub enum NtfyError {
    Net(TnError),
    Http(u16),
}

/// Posts a message with ntfy's JSON publishing (POST to the server's root with the topic in the body).
/// Redirects are never followed; the token only goes over HTTPS.
pub async fn ntfy_publish(target: &NtfyTarget, title: &str, message: &str, severity: Severity) -> Result<(), NtfyError> {
    let priority = match severity {
        Severity::Critical => 5,
        Severity::Warning => 4,
        Severity::Info => 3,
    };
    let tag = if severity == Severity::Critical { "rotating_light" } else { "warning" };
    let body = json!({
        "topic": target.topic,
        "title": title.chars().take(250).collect::<String>(),
        "message": message.chars().take(3500).collect::<String>(),
        "priority": priority,
        "tags": [tag, "floppy_disk"],
    });
    let client = crate::api::http_client(&target.cert_pin, Some(20));
    let mut req = client.post(format!("{}/", target.server)).header("Content-Type", "application/json; charset=utf-8").body(body.to_string());
    if !target.token.is_empty() && target.server.starts_with("https://") {
        req = req.header("Authorization", format!("Bearer {}", target.token));
    }
    let r = req.send().await.map_err(|e| NtfyError::Net(TnError::from_reqwest(&e)))?;
    if !r.status().is_success() {
        return Err(NtfyError::Http(r.status().as_u16()));
    }
    Ok(())
}

// ---------------------------------------------------------------- push (Push.kt)

/// The name of the alert service TrueCtrl creates on TrueNAS.
pub const SERVICE_NAME: &str = "TrueCtrl";

/// TrueNAS alert levels for a severity.
fn level_for(s: Severity) -> &'static str {
    match s {
        Severity::Critical => "ERROR",
        Severity::Warning => "WARNING",
        Severity::Info => "INFO",
    }
}

/// The alert service: type Slack, pointed at `endpoint`, for alerts of `level` and up. TrueNAS 25.10
/// moved the type into `attributes`.
fn service_body(endpoint: &str, level: Severity, version: Option<&TnVersion>) -> Value {
    let mut b = json!({"name": SERVICE_NAME, "level": level_for(level), "enabled": true});
    if version.is_some_and(|v| !v.at_least(&[25, 10])) {
        b["type"] = json!("Slack");
        b["attributes"] = json!({"url": endpoint});
    } else {
        b["attributes"] = json!({"type": "Slack", "url": endpoint});
    }
    b
}

/// Creates (or updates) the TrueCtrl alert service on TrueNAS. Needs the Alert Write role.
pub async fn set_up_on_server(c: &Connection, endpoint: &str, level: Severity, version: Option<TnVersion>) -> Result<(), TnError> {
    let body = service_body(endpoint, level, version.as_ref());
    let existing = c.call("alertservice.query", json!([[["name", "=", SERVICE_NAME]]])).await?.arr().first().and_then(|e| e.g("id").i());
    match existing {
        Some(id) => c.call("alertservice.update", json!([id, body])).await?,
        None => c.call("alertservice.create", json!([body])).await?,
    };
    Ok(())
}

/// Asks TrueNAS to send a test alert through the TrueCtrl alert service.
pub async fn test_on_server(c: &Connection, endpoint: &str, level: Severity, version: Option<TnVersion>) -> Result<(), TnError> {
    c.call("alertservice.test", json!([service_body(endpoint, level, version.as_ref())])).await.map(|_| ())
}

/// Whether the TrueCtrl alert service on TrueNAS already points at `endpoint`; None when unknown.
pub async fn is_set_up(c: &Connection, endpoint: &str) -> Option<bool> {
    let list = c.call("alertservice.query", json!([[["name", "=", SERVICE_NAME]]])).await.ok()?;
    let Some(entry) = list.arr().first() else { return Some(false) };
    // TrueNAS may hide the URL (it's a secret); then being there and enabled is the best sign.
    let url = entry.at("attributes.url").s();
    Some(url.is_none_or(|u| u == endpoint) && entry.g("enabled").b() != Some(false))
}

fn one_line(s: &str, max: usize) -> String {
    let joined = s.split(|c: char| c.is_whitespace() || c.is_control()).filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" ");
    joined.chars().take(max).collect()
}

/// Turns a push into a notification (Push.toAlert). From TrueNAS's Slack-type alert service it's
/// `{"text": "..."}` with one or more alerts (new and cleared); anything else is shown as text. Anyone
/// who learns the push address can post to it: what's shown is kept short.
fn push_alert(content: &str) -> Alert {
    let o: Value = serde_json::from_str(content).unwrap_or(Value::Null);
    let text = o.g("text").s().unwrap_or(content).replace('*', "").trim().to_string();
    let lines: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    let first = lines.first().copied().unwrap_or("").to_lowercase();
    let cleared = first.starts_with("gone") || first.contains("cleared");
    let body_lines: Vec<&str> = lines.iter().copied().filter(|l| !(l.ends_with(':') && l.len() < 40)).collect();
    let body = if body_lines.is_empty() { text.clone() } else { body_lines.join("\n") };
    let shown: String = body.chars().take(1000).collect::<String>().lines().map(|l| one_line(l, 300)).collect::<Vec<_>>().join("\n");
    let mut h = std::collections::hash_map::DefaultHasher::new();
    std::hash::Hash::hash(&body, &mut h);
    Alert {
        key: format!("push:{}:{}", std::hash::Hasher::finish(&h), crate::fmt::now() / 60),
        severity: if cleared { Severity::Info } else { Severity::Warning },
        title: if cleared { t("TrueNAS alert cleared").into() } else { t("TrueNAS alert").into() },
        text: shown,
        open: "alerts",
    }
}

/// A new random ntfy topic ("up" + 12 letters and digits, as ntfy's own UnifiedPush topics).
pub fn new_topic() -> String {
    use rand::Rng;
    let chars: Vec<char> = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789".chars().collect();
    let mut r = rand::thread_rng();
    format!("up{}", (0..22).map(|_| chars[r.gen_range(0..chars.len())]).collect::<String>())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PushState {
    Off,
    /// Push is on but no ntfy server is set yet.
    NoServer,
    Connecting,
    Connected,
    /// The ntfy server can't be reached right now; the address stays valid.
    Unavailable,
}

enum PushEvent {
    Open,
    Message(String),
    Down,
}

/// Listens on the ntfy topic over HTTP streaming (ntfy's /json endpoint).
fn start_push(server: String, topic: String) {
    let key = format!("{server}/{topic}");
    if PUSH.with(|p| p.borrow().as_ref().map(|(k, _)| k == &key)).unwrap_or(false) {
        return;
    }
    PUSH_STATE.with(|p| p.set(PushState::Connecting));
    let url = format!("{}/{}/json", server.trim_end_matches('/'), topic);
    let guard = rt::forward(
        move || subscribe_ntfy(url),
        |ev: PushEvent| {
            match ev {
                PushEvent::Open => PUSH_STATE.with(|p| p.set(PushState::Connected)),
                PushEvent::Down => PUSH_STATE.with(|p| p.set(PushState::Unavailable)),
                PushEvent::Message(body) => {
                    PUSH_STATE.with(|p| p.set(PushState::Connected));
                    let p = prefs::reload();
                    if p.notify_push {
                        if let Some(app) = APP.with(|a| a.borrow().clone()) {
                            post(&app, &push_alert(&body));
                        }
                        // Something happened on the server: refresh the background check too.
                        check_now();
                    }
                }
            }
            changed();
        },
    );
    PUSH.with(|p| p.replace(Some((key, guard))));
}

/// Reads the ntfy topic and passes its events on, connecting again with a growing pause.
async fn listen(url: &str, tx: &async_channel::Sender<PushEvent>) {
    let client = reqwest::Client::builder()
        .referer(false)
        .use_preconfigured_tls(crate::api::tls::client_config(None))
        .user_agent(crate::api::USER_AGENT)
        .connect_timeout(Duration::from_secs(15))
        // ntfy sends a keepalive every 45 s.
        .read_timeout(Duration::from_secs(120))
        .redirect(reqwest::redirect::Policy::none())
        .build();
    let Ok(client) = client else { return };
    let mut pause = 5u64;
    loop {
        if let Ok(r) = client.get(url).send().await {
            if r.status().is_success() {
                pause = 5;
                let mut body = r.bytes_stream();
                let mut buf = Vec::new();
                while let Some(Ok(chunk)) = body.next().await {
                    buf.extend_from_slice(&chunk);
                    if buf.len() > 1024 * 1024 {
                        buf.clear();
                    }
                    while let Some(i) = buf.iter().position(|b| *b == b'\n') {
                        let line: Vec<u8> = buf.drain(..=i).collect();
                        let Ok(v) = serde_json::from_slice::<Value>(&line) else { continue };
                        let out = match v.g("event").s() {
                            Some("open") => Some(PushEvent::Open),
                            Some("message") => {
                                let msg = v.g("message").st();
                                let text = if v.g("encoding").s() == Some("base64") {
                                    base64::engine::general_purpose::STANDARD.decode(msg.trim()).ok().map(|b| String::from_utf8_lossy(&b).to_string()).unwrap_or_default()
                                } else {
                                    msg
                                };
                                Some(PushEvent::Message(text))
                            }
                            _ => None,
                        };
                        if let Some(o) = out {
                            if tx.send(o).await.is_err() {
                                return;
                            }
                        }
                    }
                }
            }
        }
        if tx.send(PushEvent::Down).await.is_err() {
            return;
        }
        tokio::time::sleep(Duration::from_secs(pause)).await;
        pause = (pause * 2).min(300);
    }
}

/// The ntfy subscription as a stream of events; its connection goes when nobody listens any more (turned off, or
/// another address).
fn subscribe_ntfy(url: String) -> async_channel::Receiver<PushEvent> {
    let (tx, rx) = async_channel::unbounded::<PushEvent>();
    tokio::spawn(async move {
        tokio::select! {
            _ = listen(&url, &tx) => {}
            _ = tx.closed() => {}
        }
    });
    rx
}

// ---------------------------------------------------------------- posting and scheduling

thread_local! {
    static APP: RefCell<Option<adw::Application>> = const { RefCell::new(None) };
    static TIMER: RefCell<Option<(u32, glib::SourceId)>> = const { RefCell::new(None) };
    static DISK_TIMER: RefCell<Option<(u32, glib::SourceId)>> = const { RefCell::new(None) };
    static PUSH: RefCell<Option<(String, rt::TaskGuard)>> = const { RefCell::new(None) };
    static PUSH_STATE: Cell<PushState> = const { Cell::new(PushState::Off) };
    static CHECKING: Cell<bool> = const { Cell::new(false) };
    static DISK_CHECKING: Cell<bool> = const { Cell::new(false) };
    static HELD: RefCell<Option<gio::ApplicationHoldGuard>> = const { RefCell::new(None) };
    static WATCHERS: RefCell<Vec<(glib::WeakRef<gtk::Widget>, std::rc::Weak<dyn Fn()>)>> = const { RefCell::new(Vec::new()) };
}

fn post(app: &adw::Application, a: &Alert) {
    let mut n = crate::ntfyctrl::Note::new(&a.title);
    if !a.text.is_empty() {
        n.set_body(Some(&a.text));
    }
    n.set_priority(match a.severity {
        Severity::Critical => gio::NotificationPriority::High,
        Severity::Warning => gio::NotificationPriority::Normal,
        Severity::Info => gio::NotificationPriority::Low,
    });
    n.set_icon(&gio::ThemedIcon::new(crate::APP_ID));
    n.set_default_action_and_target_value("app.open", Some(&a.open.to_variant()));
    crate::ntfyctrl::send(app, Some(&a.key), &n);
}

fn deliver(results: Vec<(Vec<Alert>, BTreeSet<String>)>) {
    let Some(app) = APP.with(|a| a.borrow().clone()) else { return };
    for (posts, cancel) in &results {
        for k in cancel {
            crate::ntfyctrl::withdraw(&app, k);
        }
        for a in posts {
            post(&app, a);
        }
    }
}

/// Notifications can always be posted on Linux (Android asks for a permission first).
pub fn can_post() -> bool {
    true
}

pub fn push_state() -> PushState {
    if crate::ntfyctrl::in_use() {
        // NtfyCtrl holds the stream: its state, in the same words.
        let p = prefs::load();
        if !p.notify_push {
            return PushState::Off;
        }
        if p.push_server.is_empty() || p.push_topic.is_empty() {
            return PushState::NoServer;
        }
        return match crate::ntfyctrl::stream_state(&p.push_server, &p.push_topic).as_deref() {
            Some("connected") => PushState::Connected,
            Some("waiting") | Some("failed") => PushState::Unavailable,
            _ => PushState::Connecting,
        };
    }
    PUSH_STATE.with(|p| p.get())
}

/// Calls `f` when the push state or a check's result changes, while `owner` is alive.
pub fn watch(owner: &impl IsA<gtk::Widget>, f: impl Fn() + 'static) {
    let weak = owner.upcast_ref::<gtk::Widget>().downgrade();
    WATCHERS.with(|w| w.borrow_mut().push((weak, crate::ui::release::tie(owner, Rc::new(f)))));
}

fn changed() {
    let list: Vec<_> = WATCHERS.with(|w| {
        let mut w = w.borrow_mut();
        w.retain(|(r, f)| r.upgrade().is_some() && f.strong_count() > 0);
        w.iter().filter_map(|(_, f)| f.upgrade()).collect()
    });
    for f in list {
        f();
    }
}

/// Whether TrueCtrl keeps running with the window closed (notifications on).
pub fn keeps_running() -> bool {
    let p = prefs::load();
    p.run_in_background && p.notifications_in_use() && !crate::ntfyctrl::in_use()
}

pub fn checking_now() -> bool {
    CHECKING.with(|c| c.get())
}

pub fn disk_checking_now() -> bool {
    DISK_CHECKING.with(|c| c.get())
}

/// One check now (Check now, a push, or the timer), even when polling is off. Checks never overlap.
pub fn check_now() {
    check_now_then(|| {});
}

/// `check_now`, then `done` (also when a check was already running).
fn check_now_then(done: impl FnOnce() + 'static) {
    if CHECKING.with(|c| c.replace(true)) {
        done();
        return;
    }
    changed();
    rt::spawn_local(async move {
        let results = rt::run(run_checks()).await;
        CHECKING.with(|c| c.set(false));
        deliver(results);
        changed();
        done();
    });
}

/// One disk-health check now ("Check disks now", or the timer).
pub fn disk_check_now() {
    disk_check_now_then(|| {});
}

/// `disk_check_now`, then `done`.
fn disk_check_now_then(done: impl FnOnce() + 'static) {
    if DISK_CHECKING.with(|c| c.replace(true)) {
        done();
        return;
    }
    changed();
    rt::spawn_local(async move {
        let results = rt::run(run_disk_checks()).await;
        DISK_CHECKING.with(|c| c.set(false));
        deliver(results);
        changed();
        done();
    });
}

/// NtfyCtrl woke TrueCtrl: an alert TrueNAS pushed to its topic (shown, and checked again, as its own
/// stream did), a due background check, or a due disk-health check.
pub fn on_wake(trigger: crate::ntfyctrl::Trigger, work: crate::ntfyctrl::Work) {
    match trigger {
        crate::ntfyctrl::Trigger::Push { text, .. } => {
            let p = prefs::reload();
            if p.notify_push {
                if let Some(app) = APP.with(|a| a.borrow().clone()) {
                    post(&app, &push_alert(&text));
                }
                // Something happened on the server: refresh the background check too.
                check_now_then(move || work.finish());
            }
        }
        crate::ntfyctrl::Trigger::CheckKind(k) if k == "disk" => disk_check_now_then(move || work.finish()),
        crate::ntfyctrl::Trigger::Check | crate::ntfyctrl::Trigger::CheckKind(_) => check_now_then(move || work.finish()),
    }
}

/// What NtfyCtrl does for TrueCtrl: the push topic, the check and the disk-health check (as `apply`).
fn registration(p: &prefs::Prefs) -> crate::ntfyctrl::Registration {
    let push = p.notify_push && !p.push_server.is_empty() && !p.push_topic.is_empty();
    crate::ntfyctrl::Registration {
        name: "TrueCtrl",
        enabled: p.notifications_in_use(),
        topics: if push { vec![(p.push_server.clone(), p.push_topic.clone())] } else { vec![] },
        check_every_min: if p.notify_polling { p.notify_interval.max(15) } else { 0 },
        // At login TrueCtrl checked 20 seconds after it had started, and the disks 40 seconds after.
        first_check_after_s: 20,
        push_min_gap_s: 0,
        extra_checks: if p.disk_health { vec![crate::ntfyctrl::Extra { kind: "disk".into(), every_min: p.disk_health_minutes.max(15), first_after_s: 40, daily_at_min: None }] } else { vec![] },
        resident: false,
        background_args: vec![],
        categories: prefs::EVENTS.iter().map(|e| (e.to_string(), event_label(e).0.to_string(), p.event_on(e))).collect(),
        settings_action: String::new(),
    }
}

/// What was told about a server: read before it's removed (its notes go with it), for [withdraw_told].
pub async fn told(id: &str) -> (CheckState, DiskHealthState) {
    let i = id.to_string();
    rt::run(async move { tokio::task::spawn_blocking(move || (last_check(&i), disk_last(&i))).await.unwrap_or_default() }).await
}

/// Withdraws every notification about a server. The notes say which were posted, so they are read
/// before they are deleted.
pub async fn withdraw_server(id: &str) {
    withdraw_told(id, &told(id).await);
}

pub fn withdraw_told(id: &str, (st, dh): &(CheckState, DiskHealthState)) {
    let Some(app) = APP.with(|a| a.borrow().clone()) else { return };
    for k in st.active.iter() {
        crate::ntfyctrl::withdraw(&app, k);
    }
    for k in dh.active.iter() {
        crate::ntfyctrl::withdraw(&app, &format!("{id}:disk:{k}"));
    }
    crate::ntfyctrl::withdraw(&app, &format!("{id}:unreachable"));
}

fn timer(slot: &'static std::thread::LocalKey<RefCell<Option<(u32, glib::SourceId)>>>, want: Option<u32>, run: fn()) {
    let same = slot.with(|t| match t.borrow().as_ref() {
        Some((m, _)) => Some(*m) == want,
        None => want.is_none(),
    });
    if same {
        return;
    }
    if let Some((_, id)) = slot.with(|t| t.borrow_mut().take()) {
        id.remove();
    }
    if let Some(m) = want {
        let id = glib::timeout_add_seconds_local(m * 60, move || {
            run();
            glib::ControlFlow::Continue
        });
        slot.with(|t| t.replace(Some((m, id))));
    }
}

/// Applies the notification settings: the periodic checks, the ntfy subscription, staying alive with
/// the window closed and starting at login.
pub fn apply() {
    let p = prefs::load();
    let Some(app) = APP.with(|a| a.borrow().clone()) else { return };
    if crate::ntfyctrl::in_use() && p.run_in_background {
        // NtfyCtrl listens and keeps the time; TrueCtrl only checks when it's woken.
        timer(&TIMER, None, check_now);
        timer(&DISK_TIMER, None, disk_check_now);
        PUSH.with(|x| x.replace(None));
        PUSH_STATE.with(|x| x.set(PushState::Off));
        HELD.with(|h| h.borrow_mut().take());
        set_autostart(false);
        crate::ntfyctrl::register(&registration(&p));
        changed();
        return;
    }
    crate::ntfyctrl::unregister();
    timer(&TIMER, if p.notify_polling { Some(p.notify_interval.max(15)) } else { None }, check_now);
    timer(&DISK_TIMER, if p.disk_health { Some(p.disk_health_minutes.max(15)) } else { None }, disk_check_now);
    if p.notify_push {
        if p.push_server.is_empty() || p.push_topic.is_empty() {
            PUSH.with(|x| x.replace(None));
            PUSH_STATE.with(|x| x.set(PushState::NoServer));
        } else {
            start_push(p.push_server.clone(), p.push_topic.clone());
        }
    } else {
        PUSH.with(|x| x.replace(None));
        PUSH_STATE.with(|x| x.set(PushState::Off));
    }
    // "Run in the background" off: checks and push only while the window is open; nothing starts
    // TrueCtrl, and it ends with its window.
    let on = p.notifications_in_use() && p.run_in_background;
    HELD.with(|h| {
        let mut h = h.borrow_mut();
        if on && h.is_none() {
            *h = Some(app.hold());
        } else if !on {
            *h = None;
        }
    });
    set_autostart(on);
    changed();
}

fn set_autostart(on: bool) {
    let dir = glib::user_config_dir().join("autostart");
    let file = dir.join("com.vknxworks.TrueCtrl.Background.desktop");
    if !on {
        let _ = std::fs::remove_file(file);
        return;
    }
    // Written again when it differs (a path that changed, or one with " (deleted)" from an update).
    let exe = installed_exe();
    let _ = std::fs::create_dir_all(&dir);
    let text = format!("[Desktop Entry]\nType=Application\nName=TrueCtrl (notifications)\nComment=Checks your TrueNAS servers and tells you when something needs attention\nExec={exe} --background\nIcon=com.vknxworks.TrueCtrl\nNoDisplay=true\nX-GNOME-Autostart-enabled=true\n");
    if std::fs::read_to_string(&file).ok().as_deref() != Some(text.as_str()) {
        let _ = std::fs::write(file, text);
    }
}

/// The path to start TrueCtrl by (autostart): the running binary's, without the " (deleted)" Linux
/// adds to /proc/self/exe while an update replaces the file; if that file is gone, the installed one in
/// ~/.local/bin, or just the program's name.
fn installed_exe() -> String {
    let exe = std::env::current_exe().ok().map(|p| p.display().to_string()).unwrap_or_default();
    let exe = exe.strip_suffix(" (deleted)").unwrap_or(&exe).to_string();
    let name = std::path::Path::new(&exe).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "truectrl".into());
    let local = glib::home_dir().join(".local/bin").join(&name);
    if !exe.is_empty() && std::path::Path::new(&exe).is_file() {
        exe
    } else if local.is_file() {
        local.display().to_string()
    } else {
        name
    }
}

/// Called once at start-up.
pub fn start(app: &adw::Application) {
    APP.with(|a| a.replace(Some(app.clone())));
    apply();
    let p = prefs::load();
    if crate::ntfyctrl::in_use() {
        return;
    }
    // A first check soon after start (login), so nothing waits for the first interval.
    if p.notify_polling {
        glib::timeout_add_seconds_local_once(20, check_now);
    }
    if p.disk_health {
        glib::timeout_add_seconds_local_once(40, disk_check_now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refused_sign_in_is_told_once() {
        let server = Server { id: "one".into(), name: "Tank".into(), ..Default::default() };
        let cfg = Config { p: Default::default(), many_servers: false };
        let mut state = CheckState::default();
        let mut check = |e: TnError| {
            let r = unreachable(&server, &cfg, state.clone(), &e, 1);
            state = r.state;
            r.post.iter().map(|a| a.title.clone()).collect::<Vec<_>>()
        };
        // First away, then back with another password: both are told, each once.
        let away = || TnError::Unreachable("x".into());
        assert_eq!((check(away()), check(away()), check(away())), (vec![], vec!["Can't reach Tank".into()], vec![]));
        assert_eq!(check(TnError::BadPassword), ["Tank refused the sign-in"]);
        for e in [TnError::BadPassword, away(), TnError::BadPassword] {
            assert!(check(e).is_empty());
        }
        let r = evaluate(&server, &OverviewSnapshot::default(), &cfg, &state, 2);
        assert!(r.state.active.is_empty() && r.cancel.contains("one:unreachable"));
    }

    /// The keyring stays silent for a while: one notification, not one per check, and the note is sealed afterwards.
    #[test]
    fn a_silent_keyring_repeats_nothing() {
        let dir = std::env::temp_dir().join(format!("truectrl-notes-{}", std::process::id()));
        let file = dir.join("notify/one.json");
        let server = Server { id: "one".into(), ..Default::default() };
        let cfg = Config { p: Default::default(), many_servers: false };
        let k = [7; 32];
        let round = |notes: &cache::Notes, key: Option<[u8; 32]>| -> Result<usize, cache::Unknown> {
            let prev = notes.get(&dir, "notify", "one", || key.map(Some).ok_or(()))?.map(|s| serde_json::from_str(&s).unwrap()).unwrap_or_default();
            let r = unreachable(&server, &cfg, prev, &TnError::Unreachable("x".into()), 1);
            notes.set("notify", "one", serde_json::to_string(&r.state).unwrap());
            notes.save(&dir, key);
            Ok(r.post.len())
        };
        let notes = cache::Notes::default();
        let told: usize = (0..6).map(|_| round(&notes, None).unwrap()).sum();
        assert_eq!(told, 1);
        assert!(!file.exists(), "nothing in the open");
        // It answers: the note is sealed, and still nothing is told again, also after a new start.
        assert!(notes.save(&dir, Some(k)));
        assert!(std::fs::read(&file).unwrap().starts_with(b"TRUECTRL-REST1"));
        let new = cache::Notes::default();
        // Silent again: not "nothing told yet", so no check.
        assert_eq!(round(&new, None), Err(cache::Unknown));
        assert_eq!(round(&new, Some(k)), Ok(0));
        // Removed: also from memory.
        new.forget("one");
        std::fs::remove_file(&file).unwrap();
        assert_eq!(new.get(&dir, "notify", "one", || Err(())), Ok(None));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_silent_keyring_repeats_no_disk_problem() {
        let dir = std::env::temp_dir().join(format!("truectrl-disk-notes-{}", std::process::id()));
        let file = dir.join("disk-health/one.json");
        let pools = json!([{"name": "tank", "id": 1, "status": "DEGRADED", "healthy": false, "topology": {}}]);
        let found = findings(&disk_input(&pools, &Value::Null, &Value::Null));
        assert!(!found.is_empty());
        let k = [7; 32];
        let round = |notes: &cache::Notes, key: Option<[u8; 32]>, answers: bool| -> Result<usize, cache::Unknown> {
            let prev: DiskHealthState = notes.get(&dir, "disk-health", "one", || key.map(Some).ok_or(()))?.map(|s| serde_json::from_str(&s).unwrap()).unwrap_or_default();
            let told = if answers { not_told(&found, &prev).len() } else { 0 };
            let st = if answers { disk_checked(found.iter().map(|x| x.key.clone()).collect(), 1) } else { disk_failed(prev, 1) };
            notes.set("disk-health", "one", serde_json::to_string(&st).unwrap());
            notes.save(&dir, key);
            Ok(told)
        };
        let notes = cache::Notes::default();
        assert_eq!(round(&notes, None, true), Ok(found.len()));
        assert_eq!(round(&notes, None, true), Ok(0));
        // Also not after a check that the server didn't answer.
        assert_eq!(round(&notes, None, false), Ok(0));
        assert_eq!(round(&notes, None, true), Ok(0));
        assert!(!file.exists(), "nothing in the open");
        assert!(notes.save(&dir, Some(k)));
        assert!(std::fs::read(&file).unwrap().starts_with(b"TRUECTRL-REST1"));
        let new = cache::Notes::default();
        assert_eq!(round(&new, None, true), Err(cache::Unknown));
        assert_eq!(round(&new, Some(k), true), Ok(0));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn disk_alerts() {
        assert!(is_disk_alert("SMART"));
        assert!(is_disk_alert("SMARTFailedSelfTestAlertClass"));
        assert!(is_disk_alert("DiskTemperatureTooHot"));
        assert!(is_disk_alert("VolumeStatus"));
        assert!(!is_disk_alert("UPSBatteryLow"));
    }

    #[test]
    fn disk_findings() {
        let pools = json!([{"name": "tank", "id": 1, "status": "DEGRADED", "healthy": false, "topology": {"data": [{"type": "MIRROR", "children": [
            {"type": "DISK", "disk": "sda", "status": "ONLINE", "stats": {"read_errors": 0, "write_errors": 0, "checksum_errors": 3}},
            {"type": "DISK", "disk": "sdb", "status": "FAULTED", "stats": {}}
        ]}]}}]);
        let smart = json!([{"disk": "sdc", "tests": [{"status": "RUNNING"}, {"status": "FAILED", "status_verbose": "Read failure", "lifetime": 100}]}]);
        let alerts = json!([{"uuid": "u1", "klass": "SMART", "level": "CRITICAL", "formatted": "x"}, {"uuid": "u2", "klass": "SMART", "level": "INFO"}]);
        let f = findings(&disk_input(&pools, &alerts, &smart));
        let kinds: Vec<DiskProblem> = f.iter().map(|x| x.problem).collect();
        assert!(kinds.contains(&DiskProblem::PoolStatus));
        assert!(kinds.contains(&DiskProblem::DiskState));
        assert!(kinds.contains(&DiskProblem::DiskErrors));
        assert!(kinds.contains(&DiskProblem::SmartTest));
        assert_eq!(f.iter().filter(|x| x.problem == DiskProblem::Alert).count(), 1);
        assert!(f.iter().any(|x| x.key == "errors:tank:sda:0/0/3"));
    }

    #[test]
    fn ntfy_targets() {
        assert_eq!(ntfy_target("", "a", "", "").unwrap_err(), NtfyProblem::NoServer);
        assert_eq!(ntfy_target("ntfy.example.com", "", "", "").unwrap_err(), NtfyProblem::NoTopic);
        assert_eq!(ntfy_target("ntfy.example.com", "a b", "", "").unwrap_err(), NtfyProblem::BadTopic);
        assert_eq!(ntfy_target("http://ntfy.lan", "disks", "tk_x", "").unwrap_err(), NtfyProblem::TokenOverHttp);
        assert_eq!(ntfy_target("ntfy.example.com/", "disks", "", "").unwrap().server, "https://ntfy.example.com");
    }

    #[test]
    fn push_text() {
        let a = push_alert(r#"{"text": "*New alerts:*\n* Pool tank state is DEGRADED"}"#);
        assert_eq!(a.severity, Severity::Warning);
        assert!(a.text.contains("Pool tank state is DEGRADED"));
        let c = push_alert(r#"{"text": "Gone alerts:\nPool tank is fine"}"#);
        assert_eq!(c.severity, Severity::Info);
    }
}
