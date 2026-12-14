// SPDX-License-Identifier: GPL-3.0-only
//! Pools (with their layout) and disks (with temperatures, graphs, and SMART on TrueNAS 25.04)
//! (StorageRepository.kt, StorageModels.kt and the pool models of Models.kt). Datasets are in
//! [datasets]. Everything here runs on Tokio; the screens keep the state ([crate::ui::storage]).

pub mod datasets;

use std::collections::BTreeMap;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::api::{Capabilities, Connection, J, TnError, jobs};

// ---------------------------------------------------------------- lenient readers like TnJson.kt

/// A JSON primitive's content as text (numbers and booleans too), like Kotlin's `str()`.
pub(crate) fn kstr(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

/// A whole number, also from a numeric text, like Kotlin's `long()`.
pub(crate) fn klong(v: &Value) -> Option<i64> {
    match v {
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)),
        Value::String(s) => s.trim().parse::<i64>().ok().or_else(|| s.trim().parse::<f64>().ok().map(|f| f as i64)),
        _ => None,
    }
}

/// A number, also from a numeric text, like Kotlin's `double()`.
pub(crate) fn kdouble(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    }
}

pub(crate) fn kbool(v: &Value) -> Option<bool> {
    match v {
        Value::Bool(b) => Some(*b),
        Value::String(s) if s == "true" => Some(true),
        Value::String(s) if s == "false" => Some(false),
        _ => None,
    }
}

fn nonblank(v: Option<String>) -> Option<String> {
    v.filter(|s| !s.trim().is_empty())
}

// ---------------------------------------------------------------- pools (Models.kt)

/// A scrub or resilver, running or the last one.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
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
        j.as_object()?;
        Some(ScanInfo {
            function: kstr(j.g("function")).unwrap_or_default(),
            state: kstr(j.g("state")).unwrap_or_default(),
            start_ms: j.g("start_time").epoch_ms(),
            end_ms: j.g("end_time").epoch_ms(),
            percentage: kdouble(j.g("percentage")).unwrap_or(0.0),
            errors: klong(j.g("errors")).unwrap_or(0),
            paused: j.g("pause").epoch_ms().is_some(),
            seconds_left: klong(j.g("total_secs_left")),
        })
    }
    pub fn is_running(&self) -> bool {
        self.state == "SCANNING" && !self.paused
    }
    pub fn is_scrub(&self) -> bool {
        self.function == "SCRUB"
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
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
        j.as_object()?;
        let name = kstr(j.g("name"))?;
        Some(PoolInfo {
            id: klong(j.g("id")).unwrap_or(0),
            name,
            status: kstr(j.g("status")).unwrap_or_default(),
            healthy: kbool(j.g("healthy")).unwrap_or(false),
            warning: kbool(j.g("warning")).unwrap_or(false),
            status_detail: nonblank(kstr(j.g("status_detail"))),
            size: klong(j.g("size")).unwrap_or(0),
            allocated: klong(j.g("allocated")).unwrap_or(0),
            free: klong(j.g("free")).unwrap_or(0),
            fragmentation: kstr(j.g("fragmentation")),
            scan: ScanInfo::from(j.g("scan")),
        })
    }
    pub fn used_fraction(&self) -> Option<f64> {
        (self.size > 0).then(|| self.allocated as f64 / self.size as f64)
    }
    pub fn is_online(&self) -> bool {
        self.status == "ONLINE"
    }
}

/// A pool's scrub task: when it runs, and how old the last scrub must be first.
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
    pub fn from(j: &Value) -> Option<ScrubSchedule> {
        j.as_object()?;
        let c = j.g("schedule");
        Some(ScrubSchedule {
            pool_id: klong(j.g("pool"))?,
            pool_name: kstr(j.g("pool_name")).unwrap_or_default(),
            threshold_days: klong(j.g("threshold")).unwrap_or(35),
            enabled: kbool(j.g("enabled")).unwrap_or(true),
            id: klong(j.g("id")).unwrap_or(0),
            minute: kstr(c.g("minute")).unwrap_or_else(|| "00".into()),
            hour: kstr(c.g("hour")).unwrap_or_else(|| "00".into()),
            dom: kstr(c.g("dom")).unwrap_or_else(|| "*".into()),
            month: kstr(c.g("month")).unwrap_or_else(|| "*".into()),
            dow: kstr(c.g("dow")).unwrap_or_else(|| "*".into()),
        })
    }
}

// ---------------------------------------------------------------- layout (StorageModels.kt)

/// One node of a pool's layout: a vdev (MIRROR, RAIDZ1, …) or a disk inside it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Vdev {
    /// MIRROR, RAIDZ1, RAIDZ2, RAIDZ3, DRAID1…, DISK, FILE, SPARE, REPLACING.
    pub kind: String,
    pub name: String,
    /// ONLINE, DEGRADED, FAULTED, OFFLINE, UNAVAIL, REMOVED.
    pub status: String,
    /// The disk name (sda) for a disk, when TrueNAS knows it.
    pub disk: Option<String>,
    pub read_errors: i64,
    pub write_errors: i64,
    pub checksum_errors: i64,
    pub children: Vec<Vdev>,
    /// The vdev's GUID: what pool.offline, pool.online and pool.replace take as its label.
    pub guid: Option<String>,
}

impl Vdev {
    pub fn from(j: &Value) -> Option<Vdev> {
        j.as_object()?;
        let stats = j.g("stats");
        Some(Vdev {
            kind: kstr(j.g("type")).unwrap_or_default().to_uppercase(),
            name: kstr(j.g("name")).unwrap_or_default(),
            status: kstr(j.g("status")).unwrap_or_default(),
            disk: kstr(j.g("disk")).or_else(|| kstr(j.at("unavail_disk.name"))),
            read_errors: klong(stats.g("read_errors")).unwrap_or(0),
            write_errors: klong(stats.g("write_errors")).unwrap_or(0),
            checksum_errors: klong(stats.g("checksum_errors")).unwrap_or(0),
            children: j.g("children").arr().iter().filter_map(Vdev::from).collect(),
            guid: nonblank(kstr(j.g("guid"))),
        })
    }
    pub fn errors(&self) -> i64 {
        self.read_errors + self.write_errors + self.checksum_errors
    }
    /// Every disk in this vdev, at any depth.
    pub fn disks(&self) -> Vec<&Vdev> {
        if self.children.is_empty() { vec![self] } else { self.children.iter().flat_map(|c| c.disks()).collect() }
    }
    /// The name a disk goes by: its device (sda), or the vdev name.
    pub fn label(&self) -> &str {
        self.disk.as_deref().unwrap_or(&self.name)
    }
}

/// Vdev groups by role, in the order they're shown.
pub const GROUPS: [&str; 6] = ["data", "special", "dedup", "log", "cache", "spare"];

/// A pool with its layout, as the Storage tab shows it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PoolDetail {
    pub info: PoolInfo,
    /// Vdev groups by role: data, log, cache, spare, special, dedup (only the ones in use).
    pub topology: BTreeMap<String, Vec<Vdev>>,
    /// Root dataset compression ratio, like "1.32x".
    pub compress_ratio: Option<String>,
    /// False when the pool can be upgraded to enable newer ZFS features.
    pub is_upgraded: Option<bool>,
}

impl PoolDetail {
    pub fn from(j: &Value) -> Option<PoolDetail> {
        let info = PoolInfo::from(j)?;
        let topo = j.g("topology");
        let topology = GROUPS
            .iter()
            .map(|g| (g.to_string(), topo.g(g).arr().iter().filter_map(Vdev::from).collect::<Vec<_>>()))
            .filter(|(_, v)| !v.is_empty())
            .collect();
        Some(PoolDetail { info, topology, compress_ratio: None, is_upgraded: kbool(j.g("is_upgraded")) })
    }
    pub fn all_disks(&self) -> Vec<&Vdev> {
        self.topology.values().flatten().flat_map(|v| v.disks()).collect()
    }
    pub fn group(&self, g: &str) -> &[Vdev] {
        self.topology.get(g).map(|v| v.as_slice()).unwrap_or(&[])
    }
}

/// A physical disk from disk.query.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct DiskInfo {
    pub identifier: String,
    pub name: String,
    pub serial: String,
    pub model: String,
    pub size: i64,
    /// HDD or SSD.
    pub kind: String,
    pub rotation_rate: Option<i64>,
    /// The pool the disk belongs to, if any.
    pub pool: Option<String>,
    pub devname: String,
    #[allow(dead_code)]
    pub description: String,
    pub bus: String,
}

impl DiskInfo {
    pub fn from(j: &Value) -> Option<DiskInfo> {
        j.as_object()?;
        let name = kstr(j.g("name"))?;
        Some(DiskInfo {
            identifier: kstr(j.g("identifier")).unwrap_or_else(|| name.clone()),
            serial: kstr(j.g("serial")).unwrap_or_default(),
            model: kstr(j.g("model")).unwrap_or_default(),
            size: klong(j.g("size")).unwrap_or(0),
            kind: kstr(j.g("type")).unwrap_or_default(),
            rotation_rate: klong(j.g("rotationrate")).filter(|r| *r > 0),
            pool: nonblank(kstr(j.g("pool"))),
            devname: kstr(j.g("devname")).unwrap_or_default(),
            description: kstr(j.g("description")).unwrap_or_default(),
            bus: kstr(j.g("bus")).unwrap_or_default(),
            name,
        })
    }
}

/// A disk that isn't part of any imported pool (disk.details, type UNUSED): a candidate to replace a failed one.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct UnusedDisk {
    pub name: String,
    pub size: i64,
    pub serial: String,
    pub model: String,
    /// An exported pool this disk still belongs to; using it needs "force".
    pub exported_pool: Option<String>,
    /// Other disks reporting the same serial number (usually a sign of a multipath or USB bridge).
    pub duplicate_serial: Vec<String>,
}

impl UnusedDisk {
    pub fn from(j: &Value) -> Option<UnusedDisk> {
        j.as_object()?;
        let name = kstr(j.g("name")).or_else(|| kstr(j.g("devname")))?;
        Some(UnusedDisk {
            name,
            size: klong(j.g("size")).unwrap_or(0),
            serial: kstr(j.g("serial")).unwrap_or_default(),
            model: kstr(j.g("model")).unwrap_or_default(),
            exported_pool: nonblank(kstr(j.g("exported_zpool"))),
            duplicate_serial: j.g("duplicate_serial").arr().iter().filter_map(kstr).collect(),
        })
    }
}

/// One SMART self-test result (TrueNAS 25.04).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SmartTest {
    pub description: String,
    /// SUCCESS, RUNNING, ABORTED, FAILED, …
    pub status: String,
    pub status_text: String,
    /// Power-on hours when it ran.
    pub lifetime: Option<i64>,
}

impl SmartTest {
    pub fn from(j: &Value) -> Option<SmartTest> {
        j.as_object()?;
        Some(SmartTest {
            description: kstr(j.g("description")).unwrap_or_default(),
            status: kstr(j.g("status")).unwrap_or_default(),
            status_text: kstr(j.g("status_verbose")).or_else(|| kstr(j.g("status"))).unwrap_or_default(),
            lifetime: klong(j.g("lifetime")),
        })
    }
}

/// SMART for one disk on TrueNAS 25.04: test history and a running test's progress.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SmartInfo {
    pub tests: Vec<SmartTest>,
    pub running_progress: Option<i64>,
}

/// One SMART attribute (ATA disks), or a health value for NVMe/SCSI.
#[derive(Clone, Debug, PartialEq)]
pub struct SmartAttribute {
    pub id: Option<i64>,
    pub name: String,
    #[allow(dead_code)]
    pub value: String,
    #[allow(dead_code)]
    pub worst: Option<String>,
    #[allow(dead_code)]
    pub threshold: Option<String>,
    pub raw: String,
}

impl SmartAttribute {
    /// ATA disks return a table; NVMe and SCSI return a single object of named values.
    pub fn list(j: &Value) -> Vec<SmartAttribute> {
        if let Some(table) = j.as_array() {
            return table
                .iter()
                .filter(|e| e.is_object())
                .map(|o| SmartAttribute {
                    id: klong(o.g("id")),
                    name: kstr(o.g("name")).unwrap_or_default().replace('_', " "),
                    value: kstr(o.g("value")).unwrap_or_default(),
                    worst: klong(o.g("worst")).map(|v| v.to_string()),
                    threshold: klong(o.g("thresh")).map(|v| v.to_string()),
                    raw: kstr(o.at("raw.string")).or_else(|| klong(o.at("raw.value")).map(|v| v.to_string())).unwrap_or_default(),
                })
                .collect();
        }
        let Some(obj) = j.as_object() else { return vec![] };
        obj.iter()
            .filter_map(|(k, v)| {
                let text = match v {
                    Value::Number(n) if n.is_i64() || n.is_u64() => n.to_string(),
                    Value::Number(n) => format!("{:?}", n.as_f64()?),
                    other => kstr(other)?,
                };
                let name = k.replace('_', " ");
                let mut c = name.chars();
                let name = match c.next() {
                    Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
                    None => name,
                };
                Some(SmartAttribute { id: None, name, value: text.clone(), worst: None, threshold: None, raw: text })
            })
            .collect()
    }
}

/// Everything the Storage tab shows that's worth keeping between sessions.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct StorageSnapshot {
    pub pools: Vec<PoolDetail>,
    pub disks: Vec<DiskInfo>,
    /// Current temperature per disk name in °C; missing when the disk doesn't report one.
    pub temps: BTreeMap<String, f64>,
    pub scrubs: Vec<ScrubSchedule>,
    /// SMART per disk name (TrueNAS 25.04 only).
    pub smart: BTreeMap<String, SmartInfo>,
}

/// The offline copy: when it was read (Unix seconds) and what.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct StorageCache {
    pub updated_at: i64,
    pub snapshot: StorageSnapshot,
}

/// Reads a disk temperature value: a number, or [temperature, critical] with thresholds.
pub fn temp_of(j: &Value) -> Option<f64> {
    kdouble(j).or_else(|| j.arr().first().and_then(kdouble))
}

/// Time range of a disk graph.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GraphRange {
    Hour,
    Day,
    Week,
    Month,
}

impl GraphRange {
    pub const ALL: [GraphRange; 4] = [GraphRange::Hour, GraphRange::Day, GraphRange::Week, GraphRange::Month];
    pub fn unit(self) -> &'static str {
        match self {
            GraphRange::Hour => "HOUR",
            GraphRange::Day => "DAY",
            GraphRange::Week => "WEEK",
            GraphRange::Month => "MONTH",
        }
    }
}

/// One graph from TrueNAS reporting: timestamps (s) and a series per legend entry, in legend order.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Graph {
    pub times: Vec<i64>,
    pub series: Vec<(String, Vec<Option<f64>>)>,
}

impl Graph {
    pub fn get(&self, name: &str) -> Option<&Vec<Option<f64>>> {
        self.series.iter().find(|(n, _)| n == name).map(|(_, v)| v)
    }
    pub fn nth(&self, i: usize) -> Vec<Option<f64>> {
        self.series.get(i).map(|(_, v)| v.clone()).unwrap_or_default()
    }

    /// Reads a reporting answer item: `legend` (time first) and `data` rows.
    pub fn from(r: &Value) -> Option<Graph> {
        let legend: Vec<String> = r.g("legend").arr().iter().filter_map(kstr).collect();
        let rows = r.g("data").arr();
        if legend.len() < 2 || rows.is_empty() {
            return None;
        }
        let times = rows.iter().map(|row| row.arr().first().and_then(klong).unwrap_or(0)).collect();
        let series = legend[1..]
            .iter()
            .enumerate()
            .map(|(i, name)| (name.clone(), rows.iter().map(|row| row.arr().get(i + 1).and_then(kdouble)).collect()))
            .collect();
        Some(Graph { times, series })
    }
}

/// Temperature over the last week: lowest, average and highest.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TempStats {
    pub min: Option<f64>,
    pub avg: Option<f64>,
    pub max: Option<f64>,
}

// ---------------------------------------------------------------- reading

/// A call that may not be there or allowed for this user: None then, like the Android app's `opt`.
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

/// Pools with their layout, disks, temperatures, scrub schedules and (25.04) SMART results.
pub async fn read(c: &Connection, caps: &Capabilities) -> Result<StorageSnapshot, TnError> {
    let none = Value::Null;
    let (pools, disks, temps, scrubs, smart) = tokio::join!(
        opt(c, caps, "pool.query", json!([])),
        opt(c, caps, "disk.query", json!([[], {"extra": {"pools": true}}])),
        opt(c, caps, "disk.temperatures", json!([])),
        opt(c, caps, "pool.scrub.query", json!([])),
        async { if caps.has_smart_api() { opt(c, caps, "smart.test.results", json!([])).await } else { Ok(None) } },
    );
    let pool_list: Vec<PoolDetail> = pools?.as_ref().unwrap_or(&none).arr().iter().filter_map(PoolDetail::from).collect();
    let (disks, temps, scrubs, smart) = (disks?, temps?, scrubs?, smart?);

    // The root dataset's compression ratio for each pool.
    let mut ratios: BTreeMap<String, String> = BTreeMap::new();
    if !pool_list.is_empty() && caps.has("pool.dataset.query") {
        let names: Vec<&str> = pool_list.iter().map(|p| p.info.name.as_str()).collect();
        let params = json!([[["id", "in", names]], {"extra": {"retrieve_children": false, "properties": ["compressratio"]}}]);
        if let Ok(list) = c.call("pool.dataset.query", params).await {
            for d in list.arr() {
                let Some(name) = kstr(d.g("id")) else { continue };
                let r = d.g("compressratio");
                let ratio = r.g("value").s().map(str::to_string).or_else(|| kdouble(r.g("parsed")).map(|v| format!("{v:.2}x")));
                if let Some(ratio) = ratio {
                    ratios.insert(name, ratio);
                }
            }
        }
    }

    // pool.query only says whether a pool is upgraded when asked through `extra`; pool.is_upgraded
    // is the documented call for it (deprecated from TrueNAS 27 on, then this simply stays unknown).
    let mut upgraded: BTreeMap<i64, bool> = BTreeMap::new();
    if caps.has("pool.is_upgraded") {
        let calls = pool_list.iter().map(|p| {
            let id = p.info.id;
            async move { (id, c.call("pool.is_upgraded", json!([id])).await.ok().and_then(|v| kbool(&v))) }
        });
        for (id, v) in futures_util::future::join_all(calls).await {
            if let Some(v) = v {
                upgraded.insert(id, v);
            }
        }
    }

    let temps: BTreeMap<String, f64> = temps
        .as_ref()
        .and_then(|t| t.as_object())
        .map(|o| o.iter().filter_map(|(k, v)| temp_of(v).map(|t| (k.clone(), t))).collect())
        .unwrap_or_default();
    let smart: BTreeMap<String, SmartInfo> = smart
        .as_ref()
        .unwrap_or(&none)
        .arr()
        .iter()
        .filter_map(|e| {
            let disk = kstr(e.g("disk"))?;
            Some((disk, SmartInfo { tests: e.g("tests").arr().iter().filter_map(SmartTest::from).collect(), running_progress: klong(e.at("current_test.progress")) }))
        })
        .collect();
    let mut disk_list: Vec<DiskInfo> = disks.as_ref().unwrap_or(&none).arr().iter().filter_map(DiskInfo::from).collect();
    disk_list.sort_by(|a, b| (a.name.len(), &a.name).cmp(&(b.name.len(), &b.name)));

    Ok(StorageSnapshot {
        pools: pool_list
            .into_iter()
            .map(|mut p| {
                p.compress_ratio = ratios.get(&p.info.name).cloned();
                p.is_upgraded = upgraded.get(&p.info.id).copied().or(p.is_upgraded);
                p
            })
            .collect(),
        disks: disk_list,
        temps,
        scrubs: scrubs.as_ref().unwrap_or(&none).arr().iter().filter_map(ScrubSchedule::from).collect(),
        smart,
    })
}

/// A scan event's pool name and scan (`zfs.pool.scan` before TrueNAS 26, `pool.scan` from 26 on).
pub fn scan_update(fields: &Value) -> Option<(String, ScanInfo)> {
    Some((kstr(fields.g("name"))?, ScanInfo::from(fields.g("scan"))?))
}

// ---------------------------------------------------------------- changes

/// Starts, pauses or stops a scrub (`action` START, PAUSE or STOP); fails when TrueNAS refuses.
pub async fn scrub(c: &Connection, pool_id: i64, action: &str) -> Result<(), TnError> {
    let job = c.call("pool.scrub", json!([pool_id, action])).await?;
    jobs::await_start(c, &job, Duration::from_secs(4)).await
}

/// pool.upgrade: turns on every ZFS feature this TrueNAS version supports. It can't be undone, and
/// older TrueNAS versions can't import the pool afterwards.
pub async fn upgrade_pool(c: &Connection, pool_id: i64) -> Result<(), TnError> {
    c.call_timeout("pool.upgrade", json!([pool_id]), Duration::from_secs(15)).await.map(|_| ())
}

/// pool.offline / pool.online for one disk of a pool; `label` is the vdev's GUID.
pub async fn set_disk_online(c: &Connection, pool_id: i64, label: &str, online: bool) -> Result<(), TnError> {
    c.call(if online { "pool.online" } else { "pool.offline" }, json!([pool_id, {"label": label}])).await.map(|_| ())
}

/// Disks that aren't in any imported pool (disk.details with type UNUSED), shortest name first.
pub async fn unused_disks(c: &Connection) -> Result<Vec<UnusedDisk>, TnError> {
    let r = c.call("disk.details", json!([{"join_partitions": false, "type": "UNUSED"}])).await?;
    // UNUSED gives a list; BOTH would give {used, unused}. Accept either.
    let list = if r.is_array() { r.arr() } else { r.g("unused").arr() };
    let mut out: Vec<UnusedDisk> = list.iter().filter_map(UnusedDisk::from).collect();
    out.sort_by(|a, b| (a.name.len(), &a.name).cmp(&(b.name.len(), &b.name)));
    Ok(out)
}

/// pool.replace: swaps the disk `label` (vdev GUID) of a pool for `new_disk` and starts a resilver.
/// An early failure (disk too small, in use) is returned; otherwise the replacement counts as started.
pub async fn replace_disk(c: &Connection, pool_id: i64, label: &str, new_disk: &str, force: bool) -> Result<(), TnError> {
    let job = c.call("pool.replace", json!([pool_id, {"label": label, "disk": new_disk, "force": force}])).await?;
    jobs::await_start(c, &job, Duration::from_secs(10)).await
}

/// Starts a SMART test on TrueNAS 25.04 (SHORT or LONG); fails when TrueNAS refuses.
pub async fn run_smart_test(c: &Connection, identifier: &str, kind: &str) -> Result<(), TnError> {
    let r = c.call("smart.test.manual_test", json!([[{"identifier": identifier, "type": kind}]])).await?;
    match r.arr().first().and_then(|e| kstr(e.g("error"))).filter(|e| !e.trim().is_empty()) {
        Some(e) => Err(TnError::Call { errname: None, detail: Some(e) }),
        None => Ok(()),
    }
}

/// SMART attributes for one disk (TrueNAS 25.04, Full Admin).
pub async fn smart_attributes(c: &Connection, disk: &str) -> Result<Vec<SmartAttribute>, TnError> {
    Ok(SmartAttribute::list(&c.call("disk.smart_attributes", json!([disk])).await?))
}

/// Temperature over the last `days` days; None when unknown.
pub async fn temp_stats(c: &Connection, caps: &Capabilities, disk: &str, days: i64) -> Option<TempStats> {
    if !caps.has("disk.temperature_agg") {
        return None;
    }
    let r = c.call("disk.temperature_agg", json!([[disk], days])).await.ok()?;
    let e = r.g(disk);
    if !e.is_object() {
        return None;
    }
    let s = TempStats { min: kdouble(e.g("min")), avg: kdouble(e.g("avg")), max: kdouble(e.g("max")) };
    (s.min.is_some() || s.avg.is_some() || s.max.is_some()).then_some(s)
}

/// A disk's I/O ("disk", KiB/s read and written) or temperature ("disktemp", °C) graph.
/// TrueNAS names disk graphs "sda | Type: … | Model: … | Serial: …", so the identifier is looked
/// up first. None when this disk has no such graph.
pub async fn disk_graph(c: &Connection, caps: &Capabilities, graph: &str, disk: &str, range: GraphRange) -> Option<Graph> {
    let list_method = ["reporting.netdata_graphs", "reporting.graphs"].into_iter().find(|m| caps.has(m))?;
    let data_method = ["reporting.netdata_get_data", "reporting.get_data"].into_iter().find(|m| caps.has(m))?;
    let graphs = c.call(list_method, json!([[["name", "=", graph]]])).await.ok()?;
    let identifier = graphs
        .arr()
        .first()?
        .g("identifiers")
        .arr()
        .iter()
        .filter_map(kstr)
        .find(|i| i == disk || i.split(" |").next().unwrap_or("").trim() == disk)?;
    let r = c
        .call(data_method, json!([[{"name": graph, "identifier": identifier}], {"unit": range.unit(), "page": 1, "aggregate": false}]))
        .await
        .ok()?;
    Graph::from(r.arr().first()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pool_and_layout() {
        let j = json!({
            "id": 1, "name": "tank", "status": "ONLINE", "healthy": true, "size": 1000, "allocated": 250, "free": 750,
            "fragmentation": "3", "scan": {"function": "SCRUB", "state": "FINISHED", "start_time": {"$date": 1000}, "end_time": {"$date": 61000}, "percentage": 100.0, "errors": 0, "pause": null},
            "topology": {"data": [{"type": "MIRROR", "name": "mirror-0", "status": "ONLINE", "stats": {"read_errors": 0, "write_errors": 0, "checksum_errors": 0},
                "children": [{"type": "DISK", "name": "sda1", "disk": "sda", "status": "ONLINE", "guid": "123", "stats": {"read_errors": 1, "write_errors": 0, "checksum_errors": 2}, "children": []},
                             {"type": "DISK", "name": "sdb1", "disk": null, "unavail_disk": {"name": "sdb"}, "status": "UNAVAIL", "guid": "", "children": []}]}],
                "cache": [], "log": []}
        });
        let p = PoolDetail::from(&j).unwrap();
        assert_eq!(p.info.used_fraction(), Some(0.25));
        assert_eq!(p.info.fragmentation.as_deref(), Some("3"));
        assert!(!p.info.scan.as_ref().unwrap().paused);
        assert_eq!(p.topology.len(), 1);
        let disks = p.all_disks();
        assert_eq!(disks.len(), 2);
        assert_eq!(disks[0].errors(), 3);
        assert_eq!(disks[0].guid.as_deref(), Some("123"));
        assert_eq!(disks[1].disk.as_deref(), Some("sdb"));
        assert_eq!(disks[1].guid, None);
        let paused = ScanInfo::from(&json!({"function": "SCRUB", "state": "SCANNING", "pause": {"$date": 5}})).unwrap();
        assert!(paused.paused && !paused.is_running());
    }

    #[test]
    fn smart_and_temps() {
        assert_eq!(temp_of(&json!(38.0)), Some(38.0));
        assert_eq!(temp_of(&json!([41, 60])), Some(41.0));
        assert_eq!(temp_of(&json!(null)), None);
        let ata = SmartAttribute::list(&json!([{"id": 5, "name": "Reallocated_Sector_Ct", "value": 100, "worst": 100, "thresh": 10, "raw": {"value": 0, "string": "0"}}]));
        assert_eq!(ata[0].name, "Reallocated Sector Ct");
        assert_eq!(ata[0].raw, "0");
        let nvme = SmartAttribute::list(&json!({"percentage_used": 3, "temperature": 35.5}));
        assert_eq!(nvme.iter().find(|a| a.name == "Percentage used").unwrap().raw, "3");
        assert_eq!(nvme.iter().find(|a| a.name == "Temperature").unwrap().raw, "35.5");
    }

    #[test]
    fn graph() {
        let g = Graph::from(&json!({"legend": ["time", "reads", "writes"], "data": [[1, 2.0, null], [2, 3.0, 4.0]]})).unwrap();
        assert_eq!(g.times, vec![1, 2]);
        assert_eq!(g.get("writes").unwrap(), &vec![None, Some(4.0)]);
        assert!(Graph::from(&json!({"legend": ["time"], "data": [[1]]})).is_none());
    }

    #[test]
    fn scrub_schedule() {
        let s = ScrubSchedule::from(&json!({"id": 1, "pool": 1, "pool_name": "tank", "threshold": 35, "enabled": true, "schedule": {"minute": "00", "hour": "00", "dom": "*", "month": "*", "dow": "7"}})).unwrap();
        assert_eq!(s.dow, "7");
        assert_eq!(s.threshold_days, 35);
    }
}
