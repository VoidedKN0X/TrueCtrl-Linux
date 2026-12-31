// SPDX-License-Identifier: GPL-3.0-only
//! Periodic snapshot, replication, cloud sync, rsync and scrub tasks, and the snapshots themselves
//! (ProtectionModels.kt, ProtectionRepository.kt). Snapshot methods are `zfs.snapshot.*` on TrueNAS
//! 25.04 and `pool.snapshot.*` from 25.10 on ([crate::api::Capabilities::snapshot_namespace]).

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::api::{Capabilities, Connection, J, TnError, jobs};

/// A cron schedule as TrueNAS stores it on tasks.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Schedule {
    pub minute: String,
    pub hour: String,
    pub dom: String,
    pub month: String,
    pub dow: String,
}

impl Schedule {
    pub fn from(j: &Value) -> Option<Schedule> {
        if !j.is_object() {
            return None;
        }
        let field = |k: &str, d: &str| j.g(k).s().map(str::to_string).unwrap_or_else(|| d.to_string());
        Some(Schedule { minute: field("minute", "00"), hour: field("hour", "*"), dom: field("dom", "*"), month: field("month", "*"), dow: field("dow", "*") })
    }
}

/// The last run of a task: its state, when, the error, and progress while it runs.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct LastRun {
    /// FINISHED/SUCCESS, ERROR/FAILED, RUNNING, WAITING, PENDING, HOLD, ABORTED…
    pub state: String,
    pub at_ms: Option<i64>,
    pub error: Option<String>,
    /// 0–100 while running, when TrueNAS reports it.
    pub progress: Option<f64>,
}

impl LastRun {
    pub fn succeeded(&self) -> bool {
        self.state == "FINISHED" || self.state == "SUCCESS"
    }
    pub fn failed(&self) -> bool {
        self.state == "ERROR" || self.state == "FAILED"
    }
    pub fn running(&self) -> bool {
        self.state == "RUNNING" || self.state == "WAITING"
    }

    /// Replication and periodic snapshot tasks: `state: {state, datetime, error, progress?}`.
    pub fn from_state(j: &Value) -> Option<LastRun> {
        if !j.is_object() {
            return None;
        }
        Some(LastRun {
            state: j.g("state").st(),
            at_ms: j.g("datetime").epoch_ms(),
            error: j.g("error").s().filter(|e| !e.trim().is_empty()).map(str::to_string),
            progress: j.at("progress.percent").f().or_else(|| j.g("progress").f()),
        })
    }

    /// Cloud sync and rsync: the last job, `{state, time_started, time_finished, error, progress}`.
    pub fn from_job(j: &Value) -> Option<LastRun> {
        if !j.is_object() {
            return None;
        }
        Some(LastRun {
            state: j.g("state").st(),
            at_ms: j.g("time_finished").epoch_ms().or_else(|| j.g("time_started").epoch_ms()),
            error: j.g("error").s().and_then(|e| e.lines().find(|l| !l.trim().is_empty()).map(|l| l.trim().to_string())),
            progress: j.at("progress.percent").f(),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SnapshotTask {
    pub id: i64,
    pub dataset: String,
    pub recursive: bool,
    pub lifetime_value: i64,
    /// HOUR, DAY, WEEK, MONTH, YEAR.
    pub lifetime_unit: String,
    pub naming_schema: String,
    pub schedule: Option<Schedule>,
    pub enabled: bool,
    pub last: Option<LastRun>,
}

impl SnapshotTask {
    pub fn from(o: &Value) -> Option<SnapshotTask> {
        Some(SnapshotTask {
            id: o.g("id").i()?,
            dataset: o.g("dataset").st(),
            recursive: o.g("recursive").b().unwrap_or(false),
            lifetime_value: o.g("lifetime_value").i().unwrap_or(0),
            lifetime_unit: o.g("lifetime_unit").st(),
            naming_schema: o.g("naming_schema").st(),
            schedule: Schedule::from(o.g("schedule")),
            enabled: o.g("enabled").b().unwrap_or(true),
            last: LastRun::from_state(o.g("state")),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ReplicationTask {
    pub id: i64,
    pub name: String,
    pub direction: String,
    pub transport: String,
    pub sources: Vec<String>,
    pub target: String,
    pub enabled: bool,
    pub schedule: Option<Schedule>,
    pub last: Option<LastRun>,
    pub last_snapshot: Option<String>,
}

impl ReplicationTask {
    pub fn from(o: &Value) -> Option<ReplicationTask> {
        let state = o.g("state");
        // A running job's progress is more current than the stored state.
        let last = LastRun::from_state(state).map(|mut s| {
            if let Some(p) = o.at("job.progress.percent").f().filter(|_| s.running()) {
                s.progress = Some(p);
            }
            s
        });
        Some(ReplicationTask {
            id: o.g("id").i()?,
            name: o.g("name").st(),
            direction: o.g("direction").st(),
            transport: o.g("transport").st(),
            sources: o.g("source_datasets").arr().iter().filter_map(|v| v.s().map(str::to_string)).collect(),
            target: o.g("target_dataset").st(),
            enabled: o.g("enabled").b().unwrap_or(true),
            schedule: Schedule::from(o.g("schedule")),
            last,
            last_snapshot: state.g("last_snapshot").s().map(str::to_string),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CloudKind {
    #[serde(rename = "CLOUD_SYNC")]
    CloudSync,
    #[serde(rename = "RSYNC")]
    Rsync,
}

impl CloudKind {
    /// The key used to remember a task's last success ("CLOUD_SYNC", "RSYNC").
    pub fn name(self) -> &'static str {
        match self {
            CloudKind::CloudSync => "CLOUD_SYNC",
            CloudKind::Rsync => "RSYNC",
        }
    }
}

/// A cloud sync or rsync task.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TransferTask {
    pub kind: CloudKind,
    pub id: i64,
    pub name: String,
    pub path: String,
    /// PUSH or PULL.
    pub direction: String,
    /// The other end: the cloud credential's name or the rsync remote host and path.
    pub remote: String,
    pub enabled: bool,
    pub schedule: Option<Schedule>,
    pub last: Option<LastRun>,
}

impl TransferTask {
    pub fn cloud(o: &Value) -> Option<TransferTask> {
        let path = o.g("path").st();
        let bucket = o.at("attributes.bucket").s().map(|b| {
            let folder = o.at("attributes.folder").s().filter(|f| !f.trim().is_empty());
            format!("{b}{}", folder.map(|f| format!("/{f}")).unwrap_or_default())
        });
        let remote: Vec<String> = [o.at("credentials.name").s().map(str::to_string), bucket].into_iter().flatten().collect();
        Some(TransferTask {
            kind: CloudKind::CloudSync,
            id: o.g("id").i()?,
            name: o.g("description").s().filter(|d| !d.trim().is_empty()).map(str::to_string).unwrap_or_else(|| path.clone()),
            path,
            direction: o.g("direction").st(),
            remote: remote.join(": "),
            enabled: o.g("enabled").b().unwrap_or(true),
            schedule: Schedule::from(o.g("schedule")),
            last: LastRun::from_job(o.g("job")),
        })
    }

    pub fn rsync(o: &Value) -> Option<TransferTask> {
        let path = o.g("path").st();
        let host = o.g("remotehost").st();
        let remote_path = o.g("remotepath").s().or_else(|| o.g("remotemodule").s()).unwrap_or("").to_string();
        let remote: Vec<String> = [host, remote_path].into_iter().filter(|s| !s.trim().is_empty()).collect();
        Some(TransferTask {
            kind: CloudKind::Rsync,
            id: o.g("id").i()?,
            name: o.g("desc").s().filter(|d| !d.trim().is_empty()).map(str::to_string).unwrap_or_else(|| path.clone()),
            path,
            direction: o.g("direction").st(),
            remote: remote.join(":"),
            enabled: o.g("enabled").b().unwrap_or(true),
            schedule: Schedule::from(o.g("schedule")),
            last: LastRun::from_job(o.g("job")),
        })
    }
}

/// A pool's scrub schedule (Models.kt ScrubSchedule).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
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

impl ScrubSchedule {
    pub fn from(o: &Value) -> Option<ScrubSchedule> {
        let c = o.g("schedule");
        let field = |k: &str, d: &str| c.g(k).s().map(str::to_string).unwrap_or_else(|| d.to_string());
        Some(ScrubSchedule {
            pool_id: o.g("pool").i()?,
            pool_name: o.g("pool_name").st(),
            threshold_days: o.g("threshold").i().unwrap_or(35),
            enabled: o.g("enabled").b().unwrap_or(true),
            id: o.g("id").i().unwrap_or(0),
            minute: field("minute", "00"),
            hour: field("hour", "00"),
            dom: field("dom", "*"),
            month: field("month", "*"),
            dow: field("dow", "*"),
        })
    }

    pub fn schedule(&self) -> Schedule {
        Schedule { minute: self.minute.clone(), hour: self.hour.clone(), dom: self.dom.clone(), month: self.month.clone(), dow: self.dow.clone() }
    }
}

/// Everything on the Protection tab, kept between sessions.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ProtectionSnapshot {
    #[serde(default)]
    pub snapshot_tasks: Vec<SnapshotTask>,
    #[serde(default)]
    pub replications: Vec<ReplicationTask>,
    #[serde(default)]
    pub transfers: Vec<TransferTask>,
    #[serde(default)]
    pub scrubs: Vec<ScrubSchedule>,
    /// When each task last succeeded, remembered across runs ("kind:id" → ms), for the backup age.
    #[serde(default)]
    pub last_success: BTreeMap<String, i64>,
}

/// The offline copy: when it was read (Unix ms) and what.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ProtectionCache {
    pub updated_at: i64,
    pub snapshot: ProtectionSnapshot,
}

pub const CACHE_KIND: &str = "protection";

/// Key for remembering a task's last success.
pub fn success_key(kind: &str, id: i64) -> String {
    format!("{kind}:{id}")
}

/// One ZFS snapshot.
#[derive(Clone, Debug, PartialEq)]
pub struct SnapshotInfo {
    pub id: String,
    pub dataset: String,
    pub name: String,
    pub created_ms: Option<i64>,
    pub used: Option<i64>,
    pub referenced: Option<i64>,
    pub holds: bool,
}

/// A number, or a text holding one.
fn num(j: &Value) -> Option<i64> {
    j.i().or_else(|| j.s().and_then(|s| s.trim().parse().ok()))
}

/// A size property: `{parsed, rawvalue}` or a plain number.
fn prop_bytes(j: &Value) -> Option<i64> {
    num(j.g("parsed")).or_else(|| num(j.g("rawvalue"))).or_else(|| j.i())
}

impl SnapshotInfo {
    pub fn from(o: &Value) -> Option<SnapshotInfo> {
        let id = o.g("id").s().or_else(|| o.g("name").s())?.to_string();
        let props = o.g("properties");
        let created = props.at("creation.parsed").epoch_ms().or_else(|| props.at("creation.rawvalue").s().and_then(|s| s.trim().parse::<i64>().ok()).map(|s| s * 1000));
        let (ds, nm) = id.split_once('@').map(|(a, b)| (a.to_string(), b.to_string())).unwrap_or((id.clone(), id.clone()));
        Some(SnapshotInfo {
            dataset: o.g("dataset").s().map(str::to_string).unwrap_or(ds),
            name: o.g("snapshot_name").s().map(str::to_string).unwrap_or(nm),
            created_ms: created,
            used: prop_bytes(props.g("used")),
            referenced: prop_bytes(props.g("referenced")),
            holds: o.g("holds").as_object().is_some_and(|h| !h.is_empty()) || num(props.at("userrefs.parsed")).unwrap_or(0) > 0,
            id,
        })
    }
}

/// A dataset or zvol, as far as the dataset pickers need it (Datasets.kt DatasetInfo).
#[derive(Clone, Debug, PartialEq)]
pub struct DatasetLite {
    pub id: String,
    /// FILESYSTEM or VOLUME.
    pub kind: String,
    pub used: Option<i64>,
    pub available: Option<i64>,
    pub quota: i64,
    pub volsize: Option<i64>,
    pub mountpoint: Option<String>,
    pub encrypted: bool,
    pub locked: bool,
}

impl DatasetLite {
    pub fn from(o: &Value) -> Option<DatasetLite> {
        let id = o.g("id").s().or_else(|| o.g("name").s())?.to_string();
        Some(DatasetLite {
            kind: o.g("type").s().unwrap_or("FILESYSTEM").to_string(),
            used: prop_bytes(o.g("used")),
            available: prop_bytes(o.g("available")),
            quota: prop_bytes(o.g("quota")).unwrap_or(0),
            volsize: prop_bytes(o.g("volsize")),
            mountpoint: o.g("mountpoint").s().map(str::to_string),
            encrypted: o.g("encrypted").b().unwrap_or(false),
            locked: o.g("locked").b().unwrap_or(false),
            id,
        })
    }
    pub fn name(&self) -> &str {
        self.id.rsplit('/').next().unwrap_or(&self.id)
    }
    pub fn depth(&self) -> usize {
        self.id.matches('/').count()
    }
    pub fn is_zvol(&self) -> bool {
        self.kind == "VOLUME"
    }
    pub fn is_root(&self) -> bool {
        !self.id.contains('/')
    }
}

/// Every dataset and zvol, flat and sorted by path.
pub async fn datasets(c: &Connection) -> Result<Vec<DatasetLite>, TnError> {
    let v = c.call("pool.dataset.query", json!([[], {"extra": {"flat": true, "retrieve_children": false}}])).await?;
    let mut list: Vec<DatasetLite> = v.arr().iter().filter_map(DatasetLite::from).collect();
    list.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(list)
}

// ---------------------------------------------------------------- reading the tab

/// Calls `method` when this user has it; no permission, a missing method or a TrueNAS error is "none".
async fn opt(c: &Connection, caps: &Capabilities, method: &str) -> Result<Value, TnError> {
    if !caps.has(method) {
        return Ok(Value::Null);
    }
    match c.call(method, json!([])).await {
        Ok(v) => Ok(v),
        Err(TnError::Forbidden(_) | TnError::MethodMissing(_) | TnError::Call { .. }) => Ok(Value::Null),
        Err(e) => Err(e),
    }
}

/// Reads every task; `previous` carries the remembered last successes forward.
pub async fn read(c: &Connection, caps: Arc<Capabilities>, previous: &ProtectionSnapshot) -> Result<ProtectionSnapshot, TnError> {
    let (snaps, repl, cloud, rsync, scrubs) = tokio::join!(
        opt(c, &caps, "pool.snapshottask.query"),
        opt(c, &caps, "replication.query"),
        opt(c, &caps, "cloudsync.query"),
        opt(c, &caps, "rsynctask.query"),
        opt(c, &caps, "pool.scrub.query"),
    );
    let snapshot_tasks: Vec<SnapshotTask> = snaps?.arr().iter().filter_map(SnapshotTask::from).collect();
    let replications: Vec<ReplicationTask> = repl?.arr().iter().filter_map(ReplicationTask::from).collect();
    let mut transfers: Vec<TransferTask> = cloud?.arr().iter().filter_map(TransferTask::cloud).collect();
    transfers.extend(rsync?.arr().iter().filter_map(TransferTask::rsync));
    let scrubs: Vec<ScrubSchedule> = scrubs?.arr().iter().filter_map(ScrubSchedule::from).collect();

    // TrueNAS only keeps the latest run; remember each task's last success to show its age.
    let mut success = previous.last_success.clone();
    let mut note = |key: String, last: &Option<LastRun>| {
        if let Some(at) = last.as_ref().filter(|l| l.succeeded()).and_then(|l| l.at_ms) {
            success.insert(key, at);
        }
    };
    for t in &snapshot_tasks {
        note(success_key("snapshot", t.id), &t.last);
    }
    for t in &replications {
        note(success_key("replication", t.id), &t.last);
    }
    for t in &transfers {
        note(success_key(t.kind.name(), t.id), &t.last);
    }
    Ok(ProtectionSnapshot { snapshot_tasks, replications, transfers, scrubs, last_success: success })
}

// ---------------------------------------------------------------- task actions

pub async fn set_snapshot_task_enabled(c: &Connection, id: i64, enabled: bool) -> Result<(), TnError> {
    c.call("pool.snapshottask.update", json!([id, {"enabled": enabled}])).await.map(|_| ())
}

pub async fn set_scrub_enabled(c: &Connection, id: i64, enabled: bool) -> Result<(), TnError> {
    c.call("pool.scrub.update", json!([id, {"enabled": enabled}])).await.map(|_| ())
}

/// Takes the task's snapshot now.
pub async fn run_snapshot_task(c: &Connection, id: i64) -> Result<(), TnError> {
    c.call("pool.snapshottask.run", json!([id])).await.map(|_| ())
}

pub async fn run_replication(c: &Connection, id: i64) -> Result<(), TnError> {
    let r = c.call("replication.run", json!([id])).await?;
    jobs::await_start(c, &r, Duration::from_secs(3)).await
}

pub async fn run_transfer(c: &Connection, kind: CloudKind, id: i64) -> Result<(), TnError> {
    let method = if kind == CloudKind::CloudSync { "cloudsync.sync" } else { "rsynctask.run" };
    let r = c.call(method, json!([id])).await?;
    jobs::await_start(c, &r, Duration::from_secs(3)).await
}

pub async fn abort_cloud_sync(c: &Connection, id: i64) -> Result<(), TnError> {
    c.call("cloudsync.abort", json!([id])).await.map(|_| ())
}

// ---------------------------------------------------------------- snapshots

/// Snapshots of `dataset` (not its children), newest first.
pub async fn snapshots(c: &Connection, ns: &str, dataset: &str) -> Result<Vec<SnapshotInfo>, TnError> {
    let filter = json!([["dataset", "=", dataset]]);
    // Asking for just a few properties keeps the answer small; older versions that don't take the
    // list get the plain query.
    let with_props = json!({"extra": {"properties": ["used", "referenced", "creation", "userrefs"]}});
    let result = match c.call(&format!("{ns}.query"), json!([filter, with_props])).await {
        Err(TnError::Call { .. }) => c.call(&format!("{ns}.query"), json!([filter])).await?,
        r => r?,
    };
    let mut list: Vec<SnapshotInfo> = result.arr().iter().filter_map(SnapshotInfo::from).collect();
    sort_snapshots(&mut list);
    Ok(list)
}

pub fn sort_snapshots(list: &mut [SnapshotInfo]) {
    list.sort_by(|a, b| b.created_ms.unwrap_or(0).cmp(&a.created_ms.unwrap_or(0)).then_with(|| b.name.cmp(&a.name)));
}

pub async fn create_snapshot(c: &Connection, ns: &str, dataset: &str, name: &str, recursive: bool) -> Result<(), TnError> {
    c.call(&format!("{ns}.create"), json!([{"dataset": dataset, "name": name, "recursive": recursive}])).await.map(|_| ())
}

/// Deletes one snapshot, or several at once through core.bulk (a job).
pub async fn delete_snapshots(c: &Connection, ns: &str, ids: &[String]) -> Result<(), TnError> {
    let method = format!("{ns}.delete");
    if ids.len() == 1 {
        return c.call(&method, json!([ids[0]])).await.map(|_| ());
    }
    let params: Vec<Value> = ids.iter().map(|i| json!([i])).collect();
    let r = c.call("core.bulk", json!([method, params])).await?;
    let result = jobs::await_result(c, &r, Duration::from_secs(300)).await?;
    // core.bulk reports each call: [{result, error}, …]
    let errors: Vec<String> = result.arr().iter().filter_map(|r| r.g("error").s().filter(|e| !e.trim().is_empty()).map(str::to_string)).collect();
    if let Some(first) = errors.first() {
        return Err(TnError::call(format!("{}/{}: {}", errors.len(), ids.len(), first)));
    }
    Ok(())
}

/// Rolls the dataset back to `snapshot_id`. With `destroy_newer`, newer snapshots are destroyed
/// (ZFS can only roll back to the latest snapshot otherwise).
pub async fn rollback(c: &Connection, ns: &str, snapshot_id: &str, destroy_newer: bool) -> Result<(), TnError> {
    c.call(&format!("{ns}.rollback"), json!([snapshot_id, {"recursive": destroy_newer}])).await.map(|_| ())
}

/// Clones `snapshot_id` into a new dataset `target`.
pub async fn clone(c: &Connection, ns: &str, snapshot_id: &str, target: &str) -> Result<(), TnError> {
    c.call(&format!("{ns}.clone"), json!([{"snapshot": snapshot_id, "dataset_dst": target}])).await.map(|_| ())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SnapshotAction {
    Create,
    Delete,
    Rollback,
    Clone,
}

/// Whether this user may do `what` with snapshots on this version (25.04 needs Full Admin for
/// rollback and clone). Main thread.
pub fn can_snapshot(what: SnapshotAction) -> bool {
    use crate::data::session;
    let Some(caps) = session::caps() else { return false };
    let Some(ns) = caps.snapshot_namespace() else { return false };
    let legacy = ns == "zfs.snapshot";
    match what {
        SnapshotAction::Create => caps.has(&format!("{ns}.create")) && session::can_write(&["SNAPSHOT_WRITE"]),
        SnapshotAction::Delete => caps.has(&format!("{ns}.delete")) && session::can_write(&["SNAPSHOT_DELETE"]),
        SnapshotAction::Rollback => {
            caps.has(&format!("{ns}.rollback")) && if legacy { session::can_write(&["FULL_ADMIN"]) } else { session::can_write(&["SNAPSHOT_WRITE", "POOL_WRITE"]) }
        }
        SnapshotAction::Clone => {
            caps.has(&format!("{ns}.clone")) && if legacy { session::can_write(&["FULL_ADMIN"]) } else { session::can_write(&["SNAPSHOT_WRITE", "DATASET_WRITE"]) }
        }
    }
}

/// ZFS snapshot names: letters, digits and - _ . :
pub fn snap_name_valid(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || "_.:-".contains(c))
}

/// A new dataset path for a clone: at least two parts, each a valid name, in the same pool.
pub fn clone_target_valid(target: &str, source_dataset: &str) -> bool {
    let parts: Vec<&str> = target.split('/').collect();
    parts.len() >= 2 && parts.iter().all(|p| snap_name_valid(p)) && parts[0] == source_dataset.split('/').next().unwrap_or("") && target != source_dataset
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tasks() {
        let t = SnapshotTask::from(&json!({"id": 3, "dataset": "tank/media", "recursive": true, "lifetime_value": 2, "lifetime_unit": "WEEK",
            "schedule": {"minute": "0", "hour": "0", "dom": "*", "month": "*", "dow": "*"},
            "state": {"state": "FINISHED", "datetime": {"$date": 1700000000000i64}}}))
        .unwrap();
        assert!(t.last.as_ref().unwrap().succeeded());
        assert_eq!(t.last.unwrap().at_ms, Some(1700000000000));
        assert_eq!(t.schedule.unwrap().hour, "0");
        let r = ReplicationTask::from(&json!({"id": 1, "name": "offsite", "source_datasets": ["tank/a"], "target_dataset": "backup/a",
            "state": {"state": "RUNNING", "progress": {"percent": 10}}, "job": {"progress": {"percent": 42}}}))
        .unwrap();
        assert_eq!(r.last.unwrap().progress, Some(42.0));
        let c = TransferTask::cloud(&json!({"id": 2, "description": "", "path": "/mnt/tank/photos", "credentials": {"name": "B2"},
            "attributes": {"bucket": "bk", "folder": "nas"}, "job": {"state": "FAILED", "error": "\n  boom\nmore", "time_finished": {"$date": 5}}}))
        .unwrap();
        assert_eq!(c.name, "/mnt/tank/photos");
        assert_eq!(c.remote, "B2: bk/nas");
        assert_eq!(c.last.as_ref().unwrap().error.as_deref(), Some("boom"));
        let rs = TransferTask::rsync(&json!({"id": 4, "path": "/mnt/tank", "remotehost": "host", "remotemodule": "mod"})).unwrap();
        assert_eq!(rs.remote, "host:mod");
        assert!(rs.last.is_none());
    }

    #[test]
    fn snapshot_parse() {
        let s = SnapshotInfo::from(&json!({"id": "tank/media@auto-1", "properties": {"used": {"parsed": 1024}, "referenced": {"rawvalue": "2048"},
            "creation": {"rawvalue": "1700000000"}, "userrefs": {"parsed": "0"}}, "holds": {}}))
        .unwrap();
        assert_eq!(s.dataset, "tank/media");
        assert_eq!(s.name, "auto-1");
        assert_eq!(s.created_ms, Some(1700000000000));
        assert_eq!(s.used, Some(1024));
        assert_eq!(s.referenced, Some(2048));
        assert!(!s.holds);
        let h = SnapshotInfo::from(&json!({"name": "tank@x", "holds": {"keep": 1}})).unwrap();
        assert!(h.holds);
        assert_eq!(h.used, None);
    }

    #[test]
    fn names() {
        assert!(snap_name_valid("manual-2025-01-01_10-00"));
        assert!(!snap_name_valid("a b"));
        assert!(!snap_name_valid(""));
        assert!(clone_target_valid("tank/restore", "tank/media"));
        assert!(!clone_target_valid("other/restore", "tank/media"));
        assert!(!clone_target_valid("tank", "tank/media"));
        assert!(!clone_target_valid("tank//x", "tank/media"));
        assert!(!clone_target_valid("tank/media", "tank/media"));
    }
}
