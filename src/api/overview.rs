// SPDX-License-Identifier: GPL-3.0-only
//! Everything the Overview shows (Models.kt, OverviewReader.kt, Attention.kt), read leniently from
//! TrueNAS (a missing or new field never breaks anything) and kept as an offline copy, so the last
//! known state can be shown while TrueNAS can't be reached. Shared by the Overview screen and the
//! background check.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{Capabilities, Connection, J, TnError, UpdateApi};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, Hash)]
pub enum Severity {
    #[serde(rename = "CRITICAL")]
    Critical,
    #[serde(rename = "WARNING")]
    Warning,
    #[serde(rename = "INFO")]
    Info,
}

impl Severity {
    pub fn name(self) -> &'static str {
        match self {
            Severity::Critical => "CRITICAL",
            Severity::Warning => "WARNING",
            Severity::Info => "INFO",
        }
    }
    pub fn parse(s: &str) -> Option<Severity> {
        match s {
            "CRITICAL" => Some(Severity::Critical),
            "WARNING" => Some(Severity::Warning),
            "INFO" => Some(Severity::Info),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct ScanInfo {
    /// SCRUB or RESILVER.
    pub function: String,
    /// SCANNING, FINISHED or CANCELED.
    pub state: String,
    pub start_ms: Option<i64>,
    pub end_ms: Option<i64>,
    pub percentage: f64,
    pub errors: i64,
    pub paused: bool,
    pub seconds_left: Option<i64>,
}

impl ScanInfo {
    pub fn from(j: &Value) -> Option<ScanInfo> {
        if !j.is_object() {
            return None;
        }
        Some(ScanInfo {
            function: j.g("function").st(),
            state: j.g("state").st(),
            start_ms: j.g("start_time").epoch_ms(),
            end_ms: j.g("end_time").epoch_ms(),
            percentage: j.g("percentage").f().unwrap_or(0.0),
            errors: j.g("errors").i().unwrap_or(0),
            paused: j.g("pause").epoch_ms().is_some(),
            seconds_left: j.g("total_secs_left").i(),
        })
    }
    pub fn is_running(&self) -> bool {
        self.state == "SCANNING" && !self.paused
    }
    pub fn is_scrub(&self) -> bool {
        self.function == "SCRUB"
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct PoolInfo {
    pub id: i64,
    pub name: String,
    /// ONLINE, DEGRADED, FAULTED, OFFLINE, UNAVAIL, REMOVED.
    pub status: String,
    pub healthy: bool,
    pub warning: bool,
    pub status_detail: Option<String>,
    pub size: i64,
    pub allocated: i64,
    pub free: i64,
    pub fragmentation: Option<String>,
    pub scan: Option<ScanInfo>,
}

impl PoolInfo {
    pub fn from(j: &Value) -> Option<PoolInfo> {
        let name = j.g("name").s()?.to_string();
        Some(PoolInfo {
            id: j.g("id").i().unwrap_or(0),
            name,
            status: j.g("status").st(),
            healthy: j.g("healthy").b().unwrap_or(false),
            warning: j.g("warning").b().unwrap_or(false),
            status_detail: j.g("status_detail").s().map(str::to_string).filter(|s| !s.trim().is_empty()),
            size: j.g("size").i().unwrap_or(0),
            allocated: j.g("allocated").i().unwrap_or(0),
            free: j.g("free").i().unwrap_or(0),
            fragmentation: j.g("fragmentation").s().map(str::to_string),
            scan: ScanInfo::from(j.g("scan")),
        })
    }
    pub fn used_fraction(&self) -> Option<f64> {
        if self.size > 0 { Some(self.allocated as f64 / self.size as f64) } else { None }
    }
    pub fn is_online(&self) -> bool {
        self.status == "ONLINE"
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct AlertInfo {
    pub uuid: String,
    pub klass: String,
    /// INFO, NOTICE, WARNING, ERROR, CRITICAL, ALERT, EMERGENCY.
    pub level: String,
    pub text: String,
    pub source: String,
    pub at_ms: Option<i64>,
    pub dismissed: bool,
}

impl AlertInfo {
    pub fn from(j: &Value) -> Option<AlertInfo> {
        let uuid = j.g("uuid").s().or_else(|| j.g("id").s())?.to_string();
        Some(AlertInfo {
            uuid,
            klass: j.g("klass").st(),
            level: j.g("level").st(),
            // `formatted` has the alert's details filled in (with a little HTML); `text` is the template.
            text: j.g("formatted").s().or_else(|| j.g("text").s()).unwrap_or("").to_string(),
            source: j.g("source").st(),
            at_ms: j.g("last_occurrence").epoch_ms().or_else(|| j.g("datetime").epoch_ms()),
            dismissed: j.g("dismissed").b().unwrap_or(false),
        })
    }
    pub fn severity(&self) -> Severity {
        match self.level.to_uppercase().as_str() {
            "ERROR" | "CRITICAL" | "ALERT" | "EMERGENCY" => Severity::Critical,
            "WARNING" => Severity::Warning,
            _ => Severity::Info,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum TaskKind {
    #[default]
    #[serde(rename = "REPLICATION")]
    Replication,
    #[serde(rename = "SNAPSHOT")]
    Snapshot,
    #[serde(rename = "CLOUD_SYNC")]
    CloudSync,
    #[serde(rename = "RSYNC")]
    Rsync,
}

/// The last run of a data protection task.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct TaskRun {
    pub kind: TaskKind,
    pub id: i64,
    pub name: String,
    pub enabled: bool,
    /// FINISHED/ERROR/RUNNING/… for replication and snapshots, SUCCESS/FAILED/… for jobs.
    pub state: String,
    pub error: Option<String>,
    pub at_ms: Option<i64>,
}

impl TaskRun {
    pub fn failed(&self) -> bool {
        self.state == "ERROR" || self.state == "FAILED"
    }
    /// Replication and periodic snapshot tasks: `state: {state, datetime, error}`.
    pub fn from_state(kind: TaskKind, j: &Value, name: String) -> Option<TaskRun> {
        let s = j.g("state");
        Some(TaskRun {
            kind,
            id: j.g("id").i()?,
            name,
            enabled: j.g("enabled").b().unwrap_or(true),
            state: s.g("state").st(),
            error: s.g("error").s().map(str::to_string).filter(|e| !e.trim().is_empty()),
            at_ms: s.g("datetime").epoch_ms(),
        })
    }
    /// Cloud sync and rsync tasks: the last job, `job: {state, time_finished, error}`.
    pub fn from_job(kind: TaskKind, j: &Value, name: String) -> Option<TaskRun> {
        let job = j.g("job");
        Some(TaskRun {
            kind,
            id: j.g("id").i()?,
            name,
            enabled: j.g("enabled").b().unwrap_or(true),
            state: job.g("state").st(),
            error: job.g("error").s().and_then(|e| e.lines().find(|l| !l.trim().is_empty()).map(str::to_string)),
            at_ms: job.g("time_finished").epoch_ms().or_else(|| job.g("time_started").epoch_ms()),
        })
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct ServiceInfo {
    pub id: i64,
    pub service: String,
    pub enable: bool,
    pub state: String,
}

impl ServiceInfo {
    pub fn from(j: &Value) -> Option<ServiceInfo> {
        Some(ServiceInfo { id: j.g("id").i().unwrap_or(0), service: j.g("service").s()?.to_string(), enable: j.g("enable").b().unwrap_or(false), state: j.g("state").st() })
    }
    pub fn running(&self) -> bool {
        self.state == "RUNNING"
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct AppInfo {
    pub name: String,
    pub state: String,
    pub upgrade_available: bool,
}

impl AppInfo {
    pub fn from(j: &Value) -> Option<AppInfo> {
        Some(AppInfo { name: j.g("name").s()?.to_string(), state: j.g("state").st(), upgrade_available: j.g("upgrade_available").b().unwrap_or(false) })
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct ScrubSchedule {
    pub pool_id: i64,
    pub pool_name: String,
    /// A scheduled scrub only runs when the last one is at least this many days old.
    pub threshold_days: i64,
    pub enabled: bool,
    pub id: i64,
    pub minute: String,
    pub hour: String,
    pub dom: String,
    pub month: String,
    pub dow: String,
}

impl Default for ScrubSchedule {
    fn default() -> Self {
        Self { pool_id: 0, pool_name: String::new(), threshold_days: 35, enabled: true, id: 0, minute: "00".into(), hour: "00".into(), dom: "*".into(), month: "*".into(), dow: "7".into() }
    }
}

impl ScrubSchedule {
    pub fn from(j: &Value) -> Option<ScrubSchedule> {
        let c = j.g("schedule");
        let or = |v: &Value, d: &str| v.s().map(str::to_string).unwrap_or_else(|| d.to_string());
        Some(ScrubSchedule {
            pool_id: j.g("pool").i()?,
            pool_name: j.g("pool_name").st(),
            threshold_days: j.g("threshold").i().unwrap_or(35),
            enabled: j.g("enabled").b().unwrap_or(true),
            id: j.g("id").i().unwrap_or(0),
            minute: or(c.g("minute"), "00"),
            hour: or(c.g("hour"), "00"),
            dom: or(c.g("dom"), "*"),
            month: or(c.g("month"), "*"),
            dow: or(c.g("dow"), "*"),
        })
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct UpdateInfo {
    /// A newer TrueNAS version can be installed.
    pub available: bool,
    pub version: Option<String>,
    /// An update was already applied and needs a reboot.
    pub applied: bool,
}

/// The basics from system.info.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct SystemInfo {
    pub hostname: String,
    pub version: String,
    /// The CPU model.
    pub model: String,
    pub cores: i64,
    pub physmem: i64,
    pub uptime_seconds: i64,
    /// When `uptime_seconds` was read (ms), so uptime keeps counting while offline.
    pub read_at_ms: i64,
}

impl SystemInfo {
    pub fn from(j: &Value) -> Option<SystemInfo> {
        if !j.is_object() {
            return None;
        }
        Some(SystemInfo {
            hostname: j.g("hostname").st(),
            version: j.g("version").st(),
            model: j.g("model").st(),
            cores: j.g("cores").i().unwrap_or(0),
            physmem: j.g("physmem").i().unwrap_or(0),
            uptime_seconds: j.g("uptime_seconds").f().map(|f| f as i64).unwrap_or(0),
            read_at_ms: crate::fmt::now_ms(),
        })
    }
}

/// Everything the Overview shows that's worth keeping between sessions.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct OverviewSnapshot {
    pub info: Option<SystemInfo>,
    pub pools: Vec<PoolInfo>,
    pub alerts: Vec<AlertInfo>,
    pub tasks: Vec<TaskRun>,
    pub services: Vec<ServiceInfo>,
    pub apps: Vec<AppInfo>,
    pub scrubs: Vec<ScrubSchedule>,
    pub update: Option<UpdateInfo>,
    pub reboot_reasons: Vec<String>,
    /// IDs of pools that don't have every ZFS feature of this TrueNAS version enabled yet.
    pub upgradable_pools: Vec<i64>,
    pub certificates: Vec<Certificate>,
    /// The alerts or pools couldn't be read this time (TrueNAS refused the call): "All good" can't be said.
    pub incomplete: bool,
}

/// A certificate TrueNAS holds, and when it ends.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Certificate {
    pub name: String,
    pub until_ms: i64,
    /// TrueNAS renews it by itself (ACME) this many days before its end.
    pub renew_days: Option<i64>,
}

impl Certificate {
    /// None for a signing request, a certificate authority, or one without a readable end.
    fn from(j: &Value) -> Option<Certificate> {
        if j.g("cert_type").s().is_some_and(|t| t != "CERTIFICATE") {
            return None;
        }
        let name = j.g("name").s().filter(|s| !s.trim().is_empty())?.to_string();
        let acme = j.g("acme_uri").s().is_some_and(|s| !s.is_empty());
        Some(Certificate { name, until_ms: c_time_ms(j.g("until").s()?)?, renew_days: acme.then(|| j.g("renew_days").i().unwrap_or(10)) })
    }
}

/// "Sat Dec 14 10:00:00 2026" (UTC), as TrueNAS writes a certificate's dates.
fn c_time_ms(s: &str) -> Option<i64> {
    let w: Vec<&str> = s.split_whitespace().collect();
    let [_, month, day, time, year] = w[..] else { return None };
    let month = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"].iter().position(|m| *m == month)? as i32 + 1;
    let mut hms = time.split(':').map(|x| x.parse::<i32>().ok());
    let (h, m, sec) = (hms.next()??, hms.next()??, hms.next()??);
    gtk::glib::DateTime::from_utc(year.parse().ok()?, month, day.parse().ok()?, h, m, sec as f64).ok().map(|d| d.to_unix() * 1000)
}

/// Reasons a reboot is pending, from system.reboot.info.
pub fn reboot_reasons(j: &Value) -> Vec<String> {
    j.g("reboot_required_reasons").arr().iter().filter_map(|r| r.g("reason").s().or_else(|| r.s()).map(str::to_string)).collect()
}

/// The offline copy: when it was read, and what.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct OverviewCache {
    pub updated_at: i64,
    pub snapshot: OverviewSnapshot,
}

/// Calls `method` when this user may; None when not allowed, not on this version, or refused.
async fn opt(c: &Connection, caps: &Capabilities, method: &str, params: Value) -> Result<Option<Value>, TnError> {
    if !caps.has(method) {
        return Ok(None);
    }
    match c.call(method, params).await {
        Ok(v) => Ok(Some(v)),
        Err(TnError::Forbidden(_) | TnError::MethodMissing(_) | TnError::Call { .. }) => Ok(None),
        Err(e) => Err(e),
    }
}

/// Reads everything the Overview and the background check need in one go (OverviewReader.read):
/// system, pools, alerts, protection tasks, services, apps, scrub schedules, updates and a pending
/// reboot. Network failures fail the read; methods this user can't call are skipped.
pub async fn read(c: &Connection, caps: &Capabilities, previous: &OverviewSnapshot, check_legacy_update: bool) -> Result<OverviewSnapshot, TnError> {
    let e = json!([]);
    let (info, reboot, pools, alerts, scrubs, replication, snapshot_tasks, cloud, rsync, services, apps, certs, update) = tokio::join!(
        opt(c, caps, "system.info", e.clone()),
        opt(c, caps, "system.reboot.info", e.clone()),
        opt(c, caps, "pool.query", e.clone()),
        opt(c, caps, "alert.list", e.clone()),
        opt(c, caps, "pool.scrub.query", e.clone()),
        opt(c, caps, "replication.query", e.clone()),
        opt(c, caps, "pool.snapshottask.query", e.clone()),
        opt(c, caps, "cloudsync.query", e.clone()),
        opt(c, caps, "rsynctask.query", e.clone()),
        opt(c, caps, "service.query", e.clone()),
        opt(c, caps, "app.query", e.clone()),
        // Only these fields: a certificate's whole entry can hold its private key.
        opt(c, caps, "certificate.query", json!([[], { "select": ["name", "cert_type", "until", "acme_uri", "renew_days"] }])),
        read_update(c, caps, check_legacy_update, previous.update.clone()),
    );
    let (info, reboot, pools, alerts, scrubs) = (info?, reboot?, pools?, alerts?, scrubs?);
    // Refused, or TrueNAS didn't even send the list of methods this user may call.
    let unknown = caps.methods.is_empty();
    let incomplete = ((caps.has("alert.list") || unknown) && alerts.is_none()) || ((caps.has("pool.query") || unknown) && pools.is_none());
    let (replication, snapshot_tasks, cloud, rsync, services, apps) = (replication?, snapshot_tasks?, cloud?, rsync?, services?, apps?);
    let arr = |v: &Option<Value>| v.as_ref().map(|v| v.arr().to_vec()).unwrap_or_default();
    let mut tasks = vec![];
    for j in arr(&replication) {
        tasks.extend(TaskRun::from_state(TaskKind::Replication, &j, j.g("name").st()));
    }
    for j in arr(&snapshot_tasks) {
        tasks.extend(TaskRun::from_state(TaskKind::Snapshot, &j, j.g("dataset").st()));
    }
    let nonblank = |v: &Value| v.s().map(str::to_string).filter(|s| !s.trim().is_empty());
    for j in arr(&cloud) {
        let name = nonblank(j.g("description")).unwrap_or_else(|| j.g("path").st());
        tasks.extend(TaskRun::from_job(TaskKind::CloudSync, &j, name));
    }
    for j in arr(&rsync) {
        let name = nonblank(j.g("desc")).unwrap_or_else(|| j.g("path").st());
        tasks.extend(TaskRun::from_job(TaskKind::Rsync, &j, name));
    }
    let pool_list: Vec<PoolInfo> = arr(&pools).iter().filter_map(PoolInfo::from).collect();
    // pool.is_upgraded per pool (documented for 25.04 and 25.10; going away in 27, where this stays empty).
    let mut upgradable = vec![];
    if caps.has("pool.is_upgraded") {
        let checks = pool_list.iter().map(|p| async move { (p.id, c.call("pool.is_upgraded", json!([p.id])).await.ok().and_then(|v| v.b())) });
        for (id, up) in futures_util::future::join_all(checks).await {
            if up == Some(false) {
                upgradable.push(id);
            }
        }
    }
    Ok(OverviewSnapshot {
        info: info.as_ref().and_then(SystemInfo::from).or_else(|| previous.info.clone()),
        pools: pool_list,
        alerts: arr(&alerts).iter().filter_map(AlertInfo::from).collect(),
        incomplete,
        tasks,
        services: arr(&services).iter().filter_map(ServiceInfo::from).collect(),
        apps: arr(&apps).iter().filter_map(AppInfo::from).collect(),
        scrubs: arr(&scrubs).iter().filter_map(ScrubSchedule::from).collect(),
        update,
        reboot_reasons: reboot.as_ref().map(reboot_reasons).unwrap_or_default(),
        upgradable_pools: upgradable,
        // An extra: when TrueNAS doesn't answer this one, the Overview does without.
        certificates: certs.ok().flatten().map(|v| v.arr().iter().filter_map(Certificate::from).collect()).unwrap_or_default(),
    })
}

/// 25.10 and later: update.status is cheap (TrueNAS checks in the background). 25.04: the update
/// check asks the update server, so it runs once per connection and then every 6 hours.
async fn read_update(c: &Connection, caps: &Capabilities, check_legacy: bool, previous: Option<UpdateInfo>) -> Option<UpdateInfo> {
    let r = match caps.update_api() {
        UpdateApi::Profiles => c.call("update.status", json!([])).await.map(|r| {
            let version = r.at("status.new_version.version").s().map(str::to_string);
            Some(UpdateInfo { available: version.is_some(), version, applied: false })
        }),
        UpdateApi::Legacy => {
            if !check_legacy && previous.is_some() {
                return previous;
            }
            c.call("update.check_available", json!([])).await.map(|r| {
                Some(match r.g("status").s() {
                    Some("AVAILABLE") => UpdateInfo { available: true, version: r.g("version").s().map(str::to_string), applied: false },
                    Some("REBOOT_REQUIRED") => UpdateInfo { applied: true, ..Default::default() },
                    _ => UpdateInfo::default(),
                })
            })
        }
        UpdateApi::None => Ok(None),
    };
    r.unwrap_or(previous)
}

/// Re-reads only the alerts.
pub async fn alerts(c: &Connection) -> Result<Vec<AlertInfo>, TnError> {
    Ok(c.call("alert.list", json!([])).await?.arr().iter().filter_map(AlertInfo::from).collect())
}

/// Dismisses (`dismiss`) or restores an alert.
pub async fn set_dismissed(c: &Connection, uuid: &str, dismiss: bool) -> Result<(), TnError> {
    c.call(if dismiss { "alert.dismiss" } else { "alert.restore" }, json!([uuid])).await.map(|_| ())
}

/// An alert's text as plain lines (AlertText.kt): TrueNAS formats some with a little HTML.
pub fn alert_text(raw: &str) -> String {
    if !raw.contains('<') && !raw.contains('&') {
        return raw.trim().to_string();
    }
    let mut out = String::new();
    let mut rest = raw;
    while let Some(i) = rest.find('<') {
        out.push_str(&rest[..i]);
        let Some(j) = rest[i..].find('>') else {
            out.push_str(&rest[i..]);
            rest = "";
            break;
        };
        let tag = rest[i + 1..i + j].trim().to_lowercase();
        if tag.starts_with("br") || tag == "p" || tag == "/p" || tag == "li" || tag == "/div" {
            out.push('\n');
        }
        rest = &rest[i + j + 1..];
    }
    out.push_str(rest);
    let decoded = out.replace("&nbsp;", " ").replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&#39;", "'").replace("&#x27;", "'").replace("&amp;", "&").replace('\u{a0}', " ");
    let lines: Vec<String> = decoded.lines().map(|l| l.trim().to_string()).collect();
    let mut joined = lines.join("\n");
    while joined.contains("\n\n\n") {
        joined = joined.replace("\n\n\n", "\n\n");
    }
    joined.trim().to_string()
}

// ---------------------------------------------------------------- attention list

/// One thing on the Overview's attention list (AttentionItem).
#[derive(Clone, Debug)]
pub enum AttentionItem {
    /// An active (not dismissed) TrueNAS alert. SMART failures, disk temperatures and quotas arrive this way.
    Alert(AlertInfo),
    /// A few lower-level alerts folded into one line.
    MoreAlerts(usize),
    PoolUnhealthy(PoolInfo),
    PoolFull(PoolInfo, f64, Severity),
    ScrubErrors(PoolInfo, i64),
    /// No finished scrub within the schedule's threshold plus a week of slack.
    ScrubOverdue(PoolInfo, Option<i64>),
    /// A backup task whose last success is older than the limit.
    BackupStale(TaskRun, u32),
    TaskFailed(TaskRun),
    /// Set to start on boot, but not running.
    ServiceStopped(ServiceInfo),
    AppCrashed(AppInfo),
    UpdateAvailable(Option<String>),
    /// The pool doesn't have every ZFS feature of this TrueNAS version enabled: it can be upgraded.
    PoolUpgradable(PoolInfo),
    RebootPending(Vec<String>),
    /// Ends within this many days (below 0: it ended).
    CertificateEnds(Certificate, i64),
}

impl AttentionItem {
    pub fn severity(&self) -> Severity {
        match self {
            AttentionItem::Alert(a) => a.severity(),
            AttentionItem::MoreAlerts(_) | AttentionItem::UpdateAvailable(_) | AttentionItem::PoolUpgradable(_) => Severity::Info,
            AttentionItem::PoolUnhealthy(p) => {
                if p.is_online() {
                    Severity::Warning
                } else {
                    Severity::Critical
                }
            }
            AttentionItem::PoolFull(_, _, s) => *s,
            AttentionItem::CertificateEnds(_, days) if *days < 0 => Severity::Critical,
            AttentionItem::CertificateEnds(_, days) if *days < 14 => Severity::Warning,
            AttentionItem::CertificateEnds(..) => Severity::Info,
            AttentionItem::ScrubErrors(..) | AttentionItem::TaskFailed(_) | AttentionItem::AppCrashed(_) => Severity::Critical,
            AttentionItem::ScrubOverdue(..) | AttentionItem::BackupStale(..) | AttentionItem::ServiceStopped(_) | AttentionItem::RebootPending(_) => Severity::Warning,
        }
    }
}

const DAY_MS: i64 = 24 * 60 * 60 * 1000;
/// Info alerts beyond this many are folded into one line.
const MAX_INFO_ALERTS: usize = 2;
/// A certificate that has to be replaced by hand is mentioned this many days before its end. TrueNAS's
/// own alert comes 9 days before.
const CERT_DAYS: i64 = 30;

/// Everything that needs a look, most serious first (Attention.compute). `pool_warn` is the user's
/// pool usage warning; critical from 95 % or 10 points above it, whichever is lower.
pub fn attention(s: &OverviewSnapshot, pool_warn: u32, now: i64, backup_max_age_days: u32) -> Vec<AttentionItem> {
    let mut items = vec![];
    let mut alerts: Vec<&AlertInfo> = s.alerts.iter().filter(|a| !a.dismissed).collect();
    alerts.sort_by(|a, b| a.severity().cmp(&b.severity()).then(b.at_ms.unwrap_or(0).cmp(&a.at_ms.unwrap_or(0))));
    let (important, info): (Vec<_>, Vec<_>) = alerts.into_iter().partition(|a| a.severity() != Severity::Info);
    items.extend(important.into_iter().cloned().map(AttentionItem::Alert));
    items.extend(info.iter().take(MAX_INFO_ALERTS).map(|a| AttentionItem::Alert((*a).clone())));
    if info.len() > MAX_INFO_ALERTS {
        items.push(AttentionItem::MoreAlerts(info.len() - MAX_INFO_ALERTS));
    }
    let critical = (pool_warn + 10).min(95) as f64;
    for pool in &s.pools {
        if !pool.is_online() || !pool.healthy {
            items.push(AttentionItem::PoolUnhealthy(pool.clone()));
        }
        if let Some(f) = pool.used_fraction() {
            let pct = f * 100.0;
            if pct >= critical {
                items.push(AttentionItem::PoolFull(pool.clone(), f, Severity::Critical));
            } else if pct >= pool_warn as f64 {
                items.push(AttentionItem::PoolFull(pool.clone(), f, Severity::Warning));
            }
        }
        if let Some(scan) = &pool.scan {
            if scan.is_scrub() && scan.errors > 0 {
                items.push(AttentionItem::ScrubErrors(pool.clone(), scan.errors));
            }
        }
        let schedule = s.scrubs.iter().find(|x| x.enabled && (x.pool_id == pool.id || x.pool_name == pool.name));
        if let Some(schedule) = schedule {
            if !pool.scan.as_ref().is_some_and(|x| x.is_running()) {
                let last = pool.scan.as_ref().filter(|x| x.is_scrub() && x.state == "FINISHED").and_then(|x| x.end_ms);
                let limit = (schedule.threshold_days + 7) * DAY_MS;
                if last.is_none_or(|l| now - l > limit) {
                    items.push(AttentionItem::ScrubOverdue(pool.clone(), last));
                }
            }
        }
    }
    items.extend(s.tasks.iter().filter(|t| t.enabled && t.failed()).cloned().map(AttentionItem::TaskFailed));
    items.extend(
        s.tasks
            .iter()
            .filter(|t| t.enabled && t.kind != TaskKind::Snapshot && !t.failed() && (t.state == "FINISHED" || t.state == "SUCCESS") && t.at_ms.is_some_and(|a| now - a > backup_max_age_days as i64 * DAY_MS))
            .map(|t| AttentionItem::BackupStale(t.clone(), backup_max_age_days)),
    );
    items.extend(s.services.iter().filter(|x| x.enable && !x.running()).cloned().map(AttentionItem::ServiceStopped));
    items.extend(s.apps.iter().filter(|a| a.state == "CRASHED").cloned().map(AttentionItem::AppCrashed));
    for c in &s.certificates {
        let days = (c.until_ms - now).div_euclid(DAY_MS);
        // One TrueNAS renews itself only counts once that should have happened (with a day to do it).
        let limit = c.renew_days.map_or(CERT_DAYS, |d| (d - 1).min(CERT_DAYS));
        // Not twice: TrueNAS's alerts name the certificate too.
        let told = s.alerts.iter().any(|a| !a.dismissed && a.klass.starts_with("Certificate") && a.text.contains(&c.name));
        if days < limit && !told {
            items.push(AttentionItem::CertificateEnds(c.clone(), days));
        }
    }
    if !s.reboot_reasons.is_empty() || s.update.as_ref().is_some_and(|u| u.applied) {
        items.push(AttentionItem::RebootPending(s.reboot_reasons.clone()));
    }
    if let Some(u) = s.update.as_ref().filter(|u| u.available) {
        items.push(AttentionItem::UpdateAvailable(u.version.clone()));
    }
    // Only for a pool that's fine otherwise: an unhealthy pool has more urgent things to say.
    items.extend(s.pools.iter().filter(|p| s.upgradable_pools.contains(&p.id) && p.is_online() && p.healthy).cloned().map(AttentionItem::PoolUpgradable));
    // Stable: the order above stays within each severity.
    items.sort_by_key(|i| i.severity());
    items
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pool(id: i64, status: &str, size: i64, allocated: i64) -> PoolInfo {
        PoolInfo { id, name: format!("p{id}"), status: status.into(), healthy: status == "ONLINE", size, allocated, ..Default::default() }
    }

    #[test]
    fn certificates() {
        let c = Certificate::from(&json!({ "name": "web", "cert_type": "CERTIFICATE", "until": "Sat Dec 14 10:00:05 2030", "acme_uri": null, "renew_days": 10 })).unwrap();
        assert_eq!((c.until_ms, c.renew_days), (1_923_472_805_000, None));
        // A day below 10 comes as "Dec  4" or "Dec 04".
        assert_eq!(c_time_ms("Wed Dec  4 00:00:00 2030"), c_time_ms("Wed Dec 04 00:00:00 2030"));
        assert_eq!(c_time_ms("soon"), None);
        assert!(Certificate::from(&json!({ "name": "request", "cert_type": "CSR", "until": null })).is_none());
        assert!(Certificate::from(&json!({ "name": "request", "until": null })).is_none());

        let now = 1_000 * DAY_MS;
        let cert = |name: &str, days: i64, renew: Option<i64>| Certificate { name: name.into(), until_ms: now + days * DAY_MS, renew_days: renew };
        let mut s = OverviewSnapshot {
            certificates: vec![cert("far", 31, None), cert("near", 20, None), cert("close", 5, None), cert("over", -2, None), cert("acme-fine", 20, Some(10)), cert("acme-late", 6, Some(10))],
            ..Default::default()
        };
        let named = |s: &OverviewSnapshot| -> Vec<(String, i64, Severity)> {
            attention(s, 80, now, 7).iter().filter_map(|i| if let AttentionItem::CertificateEnds(c, d) = i { Some((c.name.clone(), *d, i.severity())) } else { None }).collect()
        };
        assert_eq!(named(&s), vec![("over".into(), -2, Severity::Critical), ("close".into(), 5, Severity::Warning), ("acme-late".into(), 6, Severity::Warning), ("near".into(), 20, Severity::Info)]);
        // TrueNAS's own alert about it is enough.
        s.alerts = vec![AlertInfo { uuid: "x".into(), klass: "CertificateIsExpiring".into(), text: "Certificate 'close' is expiring within 5 days.".into(), ..Default::default() }];
        assert!(!named(&s).iter().any(|c| c.0 == "close"));
    }

    #[test]
    fn attention_order_and_limits() {
        let now = 1_000 * DAY_MS;
        let s = OverviewSnapshot {
            pools: vec![pool(1, "ONLINE", 100, 82), pool(2, "DEGRADED", 100, 10), pool(3, "ONLINE", 100, 96)],
            alerts: vec![
                AlertInfo { uuid: "a".into(), level: "INFO".into(), ..Default::default() },
                AlertInfo { uuid: "b".into(), level: "INFO".into(), ..Default::default() },
                AlertInfo { uuid: "c".into(), level: "NOTICE".into(), ..Default::default() },
                AlertInfo { uuid: "d".into(), level: "CRITICAL".into(), ..Default::default() },
                AlertInfo { uuid: "e".into(), level: "WARNING".into(), dismissed: true, ..Default::default() },
            ],
            tasks: vec![
                TaskRun { kind: TaskKind::CloudSync, id: 1, enabled: true, state: "SUCCESS".into(), at_ms: Some(now - 10 * DAY_MS), ..Default::default() },
                TaskRun { kind: TaskKind::Snapshot, id: 2, enabled: true, state: "FINISHED".into(), at_ms: Some(now - 10 * DAY_MS), ..Default::default() },
                TaskRun { kind: TaskKind::Rsync, id: 3, enabled: true, state: "FAILED".into(), ..Default::default() },
            ],
            services: vec![ServiceInfo { id: 1, service: "cifs".into(), enable: true, state: "STOPPED".into() }],
            update: Some(UpdateInfo { available: true, version: Some("25.10.2".into()), applied: false }),
            upgradable_pools: vec![1, 2],
            ..Default::default()
        };
        let items = attention(&s, 80, now, 7);
        let sev: Vec<Severity> = items.iter().map(|i| i.severity()).collect();
        let mut sorted = sev.clone();
        sorted.sort();
        assert_eq!(sev, sorted);
        assert!(matches!(items[0], AttentionItem::Alert(ref a) if a.uuid == "d"));
        assert_eq!(items.iter().filter(|i| matches!(i, AttentionItem::Alert(_))).count(), 3);
        assert!(items.iter().any(|i| matches!(i, AttentionItem::MoreAlerts(1))));
        assert!(items.iter().any(|i| matches!(i, AttentionItem::PoolFull(p, _, Severity::Warning) if p.id == 1)));
        assert!(items.iter().any(|i| matches!(i, AttentionItem::PoolFull(p, _, Severity::Critical) if p.id == 3)));
        assert!(items.iter().any(|i| matches!(i, AttentionItem::PoolUnhealthy(p) if p.id == 2)));
        assert_eq!(items.iter().filter(|i| matches!(i, AttentionItem::BackupStale(..))).count(), 1);
        assert!(items.iter().any(|i| matches!(i, AttentionItem::TaskFailed(_))));
        assert!(items.iter().any(|i| matches!(i, AttentionItem::ServiceStopped(_))));
        assert_eq!(alert_text("Pool <b>tank</b> is DEGRADED<br>Check &amp; fix"), "Pool tank is DEGRADED\nCheck & fix");
        // Only the healthy pool may be upgraded.
        assert_eq!(items.iter().filter(|i| matches!(i, AttentionItem::PoolUpgradable(_))).count(), 1);
    }
}
