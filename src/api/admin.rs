// SPDX-License-Identifier: GPL-3.0-only
//! The System tab's administration screens (Admin.kt): virtual machines and containers, users and
//! groups, the UPS, iSCSI, the audit log, boot environments, cron jobs and the configuration backup.
//! Everything is read when its screen opens instead of being cached, and read leniently: a missing or
//! new field never breaks a screen.
//!
//! Method names and arguments are the ones documented for TrueNAS 25.10 (and, for virt.instance, its
//! middleware source); each feature is only offered when core.get_methods lists its method for this user.

use std::collections::HashMap;
use std::time::Duration;

use serde_json::{Value, json};

use super::jobs;
use super::{Capabilities, Connection, J, TnError};

fn int(v: &Value) -> Option<i64> {
    v.i()
}

fn strings(v: &Value) -> Vec<String> {
    v.arr().iter().filter_map(|x| x.s().map(str::to_string)).collect()
}

fn ids(v: &Value) -> Vec<i64> {
    v.arr().iter().filter_map(int).collect()
}

fn nonblank(v: &Value) -> Option<String> {
    v.s().filter(|s| !s.trim().is_empty()).map(str::to_string)
}

/// A TrueNAS service from service.query.
#[derive(Clone, Debug)]
pub struct ServiceInfo {
    #[allow(dead_code)]
    pub service: String,
    pub enable: bool,
    pub state: String,
}

impl ServiceInfo {
    pub fn from(j: &Value) -> Option<ServiceInfo> {
        Some(ServiceInfo { service: j.g("service").s()?.to_string(), enable: j.g("enable").b().unwrap_or(false), state: j.g("state").st() })
    }
    pub fn running(&self) -> bool {
        self.state == "RUNNING"
    }
}

async fn list(c: &Connection, method: &str, params: Value) -> Result<Vec<Value>, TnError> {
    Ok(c.call(method, params).await?.arr().to_vec())
}

async fn service(c: &Connection, name: &str) -> Option<ServiceInfo> {
    list(c, "service.query", json!([[["service", "=", name]]])).await.ok()?.iter().find_map(ServiceInfo::from)
}

// ---------------------------------------------------------------- virtual machines and containers

/// A virtual machine from vm.query.
#[derive(Clone, Debug)]
pub struct VmInfo {
    pub id: i64,
    pub name: String,
    pub description: String,
    /// RUNNING, STOPPED or SUSPENDED.
    pub state: String,
    pub vcpus: i64,
    pub cores: i64,
    pub threads: i64,
    /// Memory in MiB.
    pub memory_mib: i64,
    pub autostart: bool,
}

impl VmInfo {
    pub fn from(j: &Value) -> Option<VmInfo> {
        Some(VmInfo {
            id: j.g("id").i()?,
            name: j.g("name").s()?.to_string(),
            description: j.g("description").st(),
            state: j.at("status.state").st(),
            vcpus: j.g("vcpus").i().unwrap_or(1),
            cores: j.g("cores").i().unwrap_or(1),
            threads: j.g("threads").i().unwrap_or(1),
            memory_mib: j.g("memory").i().unwrap_or(0),
            autostart: j.g("autostart").b().unwrap_or(false),
        })
    }
    pub fn running(&self) -> bool {
        self.state == "RUNNING"
    }
    /// Virtual CPUs the guest sees: sockets × cores × threads.
    pub fn cpu_count(&self) -> i64 {
        self.vcpus.max(1) * self.cores.max(1) * self.threads.max(1)
    }
}

/// A container (or an instance VM) from virt.instance.query, TrueNAS 25.04 and 25.10.
#[derive(Clone, Debug)]
pub struct InstanceInfo {
    pub id: String,
    pub name: String,
    /// CONTAINER or VM.
    pub kind: String,
    /// RUNNING, STOPPED, UNKNOWN, ERROR, FROZEN, STARTING, STOPPING, FREEZING, THAWED, ABORTING.
    pub status: String,
    #[allow(dead_code)]
    pub cpu: Option<String>,
    /// Memory limit in bytes; None when it has none.
    pub memory: Option<i64>,
    pub autostart: bool,
    pub addresses: Vec<String>,
    /// What it was made from, like "debian trixie".
    pub image: String,
}

impl InstanceInfo {
    pub fn from(j: &Value) -> Option<InstanceInfo> {
        let id = j.g("id").s()?.to_string();
        let image = j.g("image");
        let made: Vec<String> = [image.g("os").s(), image.g("release").s()].into_iter().flatten().filter(|s| !s.trim().is_empty()).map(str::to_string).collect();
        let made = made.join(" ");
        Some(InstanceInfo {
            name: j.g("name").s().map(str::to_string).unwrap_or_else(|| id.clone()),
            id,
            kind: j.g("type").st(),
            status: j.g("status").st(),
            cpu: nonblank(j.g("cpu")),
            memory: j.g("memory").i().filter(|m| *m > 0),
            autostart: j.g("autostart").b().unwrap_or(false),
            addresses: j.g("aliases").arr().iter().filter_map(|a| a.g("address").s().map(str::to_string)).collect(),
            image: if made.trim().is_empty() { image.g("description").st() } else { made },
        })
    }
    pub fn running(&self) -> bool {
        self.status == "RUNNING"
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GuestVerb {
    Start,
    Stop,
    PowerOff,
    Restart,
}

/// Virtual machines and containers together; None means this server or user doesn't have that kind.
#[derive(Clone, Debug)]
pub struct Guests {
    pub vms: Option<Vec<VmInfo>>,
    pub instances: Option<Vec<InstanceInfo>>,
}

pub async fn guests(c: &Connection, caps: &Capabilities) -> Result<Guests, TnError> {
    let vms = if caps.has("vm.query") {
        let mut v: Vec<VmInfo> = list(c, "vm.query", json!([])).await?.iter().filter_map(VmInfo::from).collect();
        v.sort_by_key(|x| x.name.to_lowercase());
        Some(v)
    } else {
        None
    };
    // Containers are optional: a server where they were never set up answers with an error or nothing.
    let instances = if caps.has("virt.instance.query") {
        match list(c, "virt.instance.query", json!([])).await {
            Ok(l) => {
                let mut v: Vec<InstanceInfo> = l.iter().filter_map(InstanceInfo::from).collect();
                v.sort_by_key(|x| x.name.to_lowercase());
                Some(v)
            }
            Err(e @ TnError::Call { .. }) => {
                if vms.is_none() {
                    return Err(e);
                }
                Some(vec![])
            }
            Err(e) => return Err(e),
        }
    } else {
        None
    };
    Ok(Guests { vms, instances })
}

/// vm.start, vm.stop (asks the guest to shut down), vm.poweroff (pulls the plug) and vm.restart.
/// Stop and restart are jobs; an early failure is returned, otherwise the action counts as started.
pub async fn vm(c: &Connection, id: i64, verb: GuestVerb) -> Result<(), TnError> {
    let r = match verb {
        GuestVerb::Start => c.call("vm.start", json!([id, {"overcommit": false}])).await?,
        GuestVerb::Stop => c.call("vm.stop", json!([id, {"force": false, "force_after_timeout": false}])).await?,
        GuestVerb::PowerOff => c.call("vm.poweroff", json!([id])).await?,
        GuestVerb::Restart => c.call("vm.restart", json!([id])).await?,
    };
    jobs::await_start(c, &r, Duration::from_secs(5)).await
}

/// How long a container gets to shut down by itself before TrueNAS gives up on a stop or restart.
pub const GRACEFUL_SECONDS: i64 = 30;

/// virt.instance.start / stop / restart (all jobs). A stop without force must name a timeout, so the
/// guest gets [GRACEFUL_SECONDS] to shut down; PowerOff stops it at once.
pub async fn instance(c: &Connection, id: &str, verb: GuestVerb) -> Result<(), TnError> {
    let graceful = json!({"timeout": GRACEFUL_SECONDS, "force": false});
    let r = match verb {
        GuestVerb::Start => c.call("virt.instance.start", json!([id])).await?,
        GuestVerb::Stop => c.call("virt.instance.stop", json!([id, graceful])).await?,
        GuestVerb::PowerOff => c.call("virt.instance.stop", json!([id, {"timeout": -1, "force": true}])).await?,
        GuestVerb::Restart => c.call("virt.instance.restart", json!([id, graceful])).await?,
    };
    jobs::await_start(c, &r, Duration::from_secs(5)).await
}

// ---------------------------------------------------------------- users and groups

/// A TrueNAS user from user.query. Password hashes are never read.
#[derive(Clone, Debug)]
pub struct UserInfo {
    pub id: i64,
    pub uid: i64,
    pub username: String,
    pub full_name: String,
    pub builtin: bool,
    pub local: bool,
    pub locked: bool,
    pub password_disabled: bool,
    pub smb: bool,
    pub ssh_password: bool,
    pub has_ssh_key: bool,
    /// The public keys, for changing them.
    pub ssh_key: String,
    /// TrueNAS doesn't let this account be changed (root and services keep most of their settings).
    pub immutable: bool,
    pub home: String,
    pub shell: String,
    pub email: Option<String>,
    /// The primary group's name.
    pub group: String,
    /// API IDs of the other groups.
    pub group_ids: Vec<i64>,
    pub roles: Vec<String>,
    pub two_factor: bool,
    pub sudo: bool,
    pub api_keys: usize,
    pub password_changed_ms: Option<i64>,
}

fn sudo(j: &Value) -> bool {
    !j.g("sudo_commands").arr().is_empty() || !j.g("sudo_commands_nopasswd").arr().is_empty()
}

impl UserInfo {
    pub fn from(j: &Value) -> Option<UserInfo> {
        Some(UserInfo {
            id: j.g("id").i()?,
            uid: j.g("uid").i().unwrap_or(0),
            username: j.g("username").s()?.to_string(),
            full_name: j.g("full_name").st(),
            builtin: j.g("builtin").b().unwrap_or(false),
            local: j.g("local").b().unwrap_or(true),
            locked: j.g("locked").b().unwrap_or(false),
            password_disabled: j.g("password_disabled").b().unwrap_or(false),
            smb: j.g("smb").b().unwrap_or(false),
            ssh_password: j.g("ssh_password_enabled").b().unwrap_or(false),
            has_ssh_key: j.g("sshpubkey").s().is_some_and(|k| !k.trim().is_empty()),
            ssh_key: j.g("sshpubkey").st(),
            immutable: j.g("immutable").b().unwrap_or(false),
            home: j.g("home").st(),
            shell: j.g("shell").st(),
            email: nonblank(j.g("email")),
            group: j.at("group.bsdgrp_group").s().or_else(|| j.at("group.name").s()).unwrap_or("").to_string(),
            group_ids: ids(j.g("groups")),
            roles: strings(j.g("roles")),
            two_factor: j.g("twofactor_auth_configured").b().unwrap_or(false),
            sudo: sudo(j),
            api_keys: j.g("api_keys").arr().len(),
            password_changed_ms: j.g("last_password_change").epoch_ms(),
        })
    }
}

/// A TrueNAS group from group.query.
#[derive(Clone, Debug)]
pub struct GroupInfo {
    pub id: i64,
    pub gid: i64,
    pub name: String,
    pub builtin: bool,
    pub local: bool,
    pub smb: bool,
    pub roles: Vec<String>,
    /// API IDs of its local members.
    pub user_ids: Vec<i64>,
    pub sudo: bool,
}

impl GroupInfo {
    pub fn from(j: &Value) -> Option<GroupInfo> {
        Some(GroupInfo {
            id: j.g("id").i()?,
            gid: j.g("gid").i().unwrap_or(0),
            name: j.g("name").s().or_else(|| j.g("group").s())?.to_string(),
            builtin: j.g("builtin").b().unwrap_or(false),
            local: j.g("local").b().unwrap_or(true),
            smb: j.g("smb").b().unwrap_or(false),
            roles: strings(j.g("roles")),
            user_ids: ids(j.g("users")),
            sudo: sudo(j),
        })
    }
}

#[derive(Clone, Debug)]
pub struct Accounts {
    pub users: Vec<UserInfo>,
    pub groups: Vec<GroupInfo>,
}

pub async fn accounts(c: &Connection, caps: &Capabilities) -> Result<Accounts, TnError> {
    let mut users: Vec<UserInfo> = if caps.has("user.query") { list(c, "user.query", json!([])).await?.iter().filter_map(UserInfo::from).collect() } else { vec![] };
    let mut groups: Vec<GroupInfo> = if caps.has("group.query") { list(c, "group.query", json!([])).await?.iter().filter_map(GroupInfo::from).collect() } else { vec![] };
    users.sort_by_key(|u| u.username.to_lowercase());
    groups.sort_by_key(|g| g.name.to_lowercase());
    Ok(Accounts { users, groups })
}

// ---------------------------------------------------------------- UPS

/// The UPS service: how it's set up, whether it runs, and the UPS's latest readings from reporting.
#[derive(Clone, Debug, Default)]
pub struct UpsStatus {
    pub service: Option<ServiceInfo>,
    pub identifier: String,
    pub description: String,
    /// MASTER (the UPS is plugged into this server) or SLAVE (another server shares it).
    pub mode: String,
    pub driver: String,
    pub port: String,
    pub remote_host: String,
    /// LOWBATT (shut down when the battery is low) or BATT (when it goes on battery).
    pub shutdown: String,
    pub shutdown_timer: Option<i64>,
    /// Battery charge in percent.
    pub charge: Option<f64>,
    /// Estimated runtime on battery, in seconds.
    pub runtime_seconds: Option<f64>,
    /// Load in percent.
    pub load: Option<f64>,
    pub input_voltage: Option<f64>,
    pub battery_voltage: Option<f64>,
    pub output_voltage: Option<f64>,
    pub temperature: Option<f64>,
}

impl UpsStatus {
    pub fn has_readings(&self) -> bool {
        [self.charge, self.runtime_seconds, self.load, self.input_voltage, self.battery_voltage, self.output_voltage, self.temperature].iter().any(Option::is_some)
    }
}

/// The newest value in reporting rows `[time, value]` (the newest rows can still be empty).
fn newest(result: &Value) -> Option<f64> {
    result.arr().first()?.g("data").arr().iter().rev().find_map(|row| row.arr().get(1).and_then(|v| v.f()))
}

pub async fn ups(c: &Connection, caps: &Capabilities) -> Result<UpsStatus, TnError> {
    let config = c.call("ups.config", json!([])).await?;
    let data_method = caps.has("reporting.netdata_get_data");
    let service = service(c, "ups").await;
    // Without the service nothing is measured: don't ask for graphs that can't exist.
    let running = service.as_ref().is_some_and(|s| s.running());
    let latest = |graph: &'static str, identifier: Option<&'static str>| {
        let c = c.clone();
        async move {
            if !(running && data_method) {
                return None;
            }
            let mut g = json!({"name": graph});
            if let Some(i) = identifier {
                g["identifier"] = json!(i);
            }
            c.call("reporting.netdata_get_data", json!([[g], {"unit": "HOUR", "page": 1, "aggregate": false}])).await.ok().as_ref().and_then(newest)
        }
    };
    let (charge, runtime, load, vin, vbat, vout, temp) = tokio::join!(
        latest("upscharge", None),
        latest("upsruntime", None),
        latest("upsload", None),
        latest("upsvoltage", Some("input")),
        latest("upsvoltage", Some("battery")),
        latest("upsvoltage", Some("output")),
        latest("upstemperature", None),
    );
    Ok(UpsStatus {
        service,
        identifier: config.g("identifier").st(),
        description: config.g("description").st(),
        mode: config.g("mode").st(),
        driver: config.g("driver").st(),
        port: config.g("port").st(),
        remote_host: config.g("remotehost").st(),
        shutdown: config.g("shutdown").st(),
        shutdown_timer: config.g("shutdowntimer").i(),
        charge,
        runtime_seconds: runtime,
        load,
        input_voltage: vin,
        battery_voltage: vbat,
        output_voltage: vout,
        temperature: temp,
    })
}

// ---------------------------------------------------------------- iSCSI

#[derive(Clone, Debug)]
pub struct IscsiExtent {
    pub id: i64,
    pub name: String,
    /// DISK (a zvol) or FILE.
    pub kind: String,
    /// The zvol ("zvol/tank/vm-disk") or the file's path.
    pub source: String,
    pub enabled: bool,
    pub read_only: bool,
    pub comment: String,
    pub locked: bool,
}

#[derive(Clone, Debug)]
pub struct IscsiLun {
    pub lun_id: i64,
    pub extent: Option<IscsiExtent>,
}

#[derive(Clone, Debug)]
pub struct IscsiGroup {
    pub portal: String,
    pub initiators: Option<String>,
    pub auth_method: String,
}

#[derive(Clone, Debug)]
pub struct IscsiTarget {
    #[allow(dead_code)]
    pub id: i64,
    pub name: String,
    pub alias: Option<String>,
    /// ISCSI, FC or BOTH.
    pub mode: String,
    pub groups: Vec<IscsiGroup>,
    pub luns: Vec<IscsiLun>,
    pub networks: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct IscsiSession {
    pub initiator: String,
    pub address: String,
    pub alias: Option<String>,
    pub target: String,
}

#[derive(Clone, Debug)]
pub struct IscsiOverview {
    pub service: Option<ServiceInfo>,
    pub basename: String,
    pub listen_port: Option<i64>,
    pub targets: Vec<IscsiTarget>,
    pub extents: Vec<IscsiExtent>,
    pub sessions: Option<Vec<IscsiSession>>,
}

pub async fn iscsi(c: &Connection, caps: &Capabilities) -> Result<IscsiOverview, TnError> {
    // A list this user may not see (or this version lacks) is simply empty.
    let opt = |method: &'static str| {
        let c = c.clone();
        let has = caps.has(method);
        async move {
            if !has {
                return Ok(vec![]);
            }
            match list(&c, method, json!([])).await {
                Ok(l) => Ok(l),
                Err(TnError::Forbidden(_)) | Err(TnError::MethodMissing(_)) => Ok(vec![]),
                Err(e) => Err(e),
            }
        }
    };
    let targets = list(c, "iscsi.target.query", json!([])).await?;
    let extents: Vec<IscsiExtent> = opt("iscsi.extent.query")
        .await?
        .iter()
        .filter_map(|o| {
            Some(IscsiExtent {
                id: o.g("id").i()?,
                name: o.g("name").st(),
                kind: o.g("type").st(),
                source: o.g("disk").s().or_else(|| o.g("path").s()).unwrap_or("").to_string(),
                enabled: o.g("enabled").b().unwrap_or(true),
                read_only: o.g("ro").b().unwrap_or(false),
                comment: o.g("comment").st(),
                locked: o.g("locked").b().unwrap_or(false),
            })
        })
        .collect();
    let by_id: HashMap<i64, IscsiExtent> = extents.iter().map(|e| (e.id, e.clone())).collect();
    let links = opt("iscsi.targetextent.query").await?;
    let portals: HashMap<i64, String> = opt("iscsi.portal.query")
        .await?
        .iter()
        .filter_map(|p| {
            let id = p.g("id").i()?;
            let listen: Vec<String> = p
                .g("listen")
                .arr()
                .iter()
                .filter_map(|l| {
                    let ip = l.g("ip").s()?;
                    Some(match l.g("port").i() {
                        Some(port) => format!("{ip}:{port}"),
                        None => ip.to_string(),
                    })
                })
                .collect();
            Some((id, listen.join(", ")))
        })
        .collect();
    let initiators: HashMap<i64, String> = opt("iscsi.initiator.query").await?.iter().filter_map(|i| Some((i.g("id").i()?, strings(i.g("initiators")).join(", ")))).collect();
    let global = if caps.has("iscsi.global.config") { c.call("iscsi.global.config", json!([])).await.ok() } else { None };
    let sessions = if caps.has("iscsi.global.sessions") {
        match list(c, "iscsi.global.sessions", json!([])).await {
            Ok(l) => Some(
                l.iter()
                    .filter_map(|s| {
                        Some(IscsiSession {
                            initiator: s.g("initiator").s()?.to_string(),
                            address: s.g("initiator_addr").st(),
                            alias: nonblank(s.g("initiator_alias")),
                            target: s.g("target").st(),
                        })
                    })
                    .collect(),
            ),
            Err(TnError::Forbidden(_)) => None,
            // The service isn't running: nobody is connected.
            Err(TnError::Call { .. }) => Some(vec![]),
            Err(e) => return Err(e),
        }
    } else {
        None
    };
    let mut targets: Vec<IscsiTarget> = targets
        .iter()
        .filter_map(|t| {
            let id = t.g("id").i()?;
            let mut luns: Vec<IscsiLun> =
                links.iter().filter(|l| l.g("target").i() == Some(id)).map(|l| IscsiLun { lun_id: l.g("lunid").i().unwrap_or(0), extent: l.g("extent").i().and_then(|e| by_id.get(&e).cloned()) }).collect();
            luns.sort_by_key(|l| l.lun_id);
            Some(IscsiTarget {
                id,
                name: t.g("name").st(),
                alias: nonblank(t.g("alias")),
                mode: t.g("mode").st(),
                groups: t
                    .g("groups")
                    .arr()
                    .iter()
                    .map(|g| {
                        let portal_id = g.g("portal").i();
                        IscsiGroup {
                            portal: portal_id.and_then(|p| portals.get(&p).filter(|s| !s.trim().is_empty()).cloned()).or_else(|| portal_id.map(|p| p.to_string())).unwrap_or_default(),
                            initiators: g.g("initiator").i().and_then(|i| initiators.get(&i).cloned()),
                            auth_method: g.g("authmethod").st(),
                        }
                    })
                    .collect(),
                luns,
                networks: strings(t.g("auth_networks")),
            })
        })
        .collect();
    targets.sort_by_key(|t| t.name.to_lowercase());
    let mut extents = extents;
    extents.sort_by_key(|e| e.name.to_lowercase());
    let global = global.unwrap_or(Value::Null);
    Ok(IscsiOverview {
        service: service(c, "iscsitarget").await,
        basename: global.g("basename").st(),
        listen_port: global.g("listen_port").i(),
        targets,
        extents,
        sessions,
    })
}

// ---------------------------------------------------------------- audit log

pub const AUDIT_PAGE: usize = 100;
pub const AUDIT_SERVICES: [&str; 4] = ["MIDDLEWARE", "SMB", "SUDO", "SYSTEM"];

/// One line of the audit log (audit.query).
#[derive(Clone, Debug)]
pub struct AuditEntry {
    #[allow(dead_code)]
    pub id: String,
    pub at_ms: Option<i64>,
    pub username: String,
    pub address: String,
    /// MIDDLEWARE, SMB, SUDO or SYSTEM.
    pub service: String,
    pub event: String,
    /// What happened in words, when TrueNAS says so (the method's description for a middleware call).
    pub summary: Option<String>,
    pub success: bool,
    /// event_data as TrueNAS sent it (it redacts secrets itself), for the detail view.
    pub data: Value,
}

impl AuditEntry {
    pub fn from(j: &Value, index: usize) -> Option<AuditEntry> {
        j.as_object()?;
        let data = j.g("event_data").clone();
        Some(AuditEntry {
            id: j.g("audit_id").s().map(str::to_string).unwrap_or_else(|| format!("row-{index}")),
            at_ms: j.g("timestamp").epoch_ms().or_else(|| j.g("message_timestamp").i().map(|s| s * 1000)),
            username: j.g("username").st(),
            address: j.g("address").st(),
            service: j.g("service").st(),
            event: j.g("event").st(),
            summary: nonblank(data.g("description")).or_else(|| nonblank(data.g("method"))).or_else(|| nonblank(data.g("proctitle"))),
            success: j.g("success").b().unwrap_or(true),
            data,
        })
    }
}

/// [AUDIT_PAGE] entries of `service`, newest first, starting at `offset`; only failed ones with `failed_only`.
pub async fn audit(c: &Connection, service: &str, failed_only: bool, offset: usize) -> Result<Vec<AuditEntry>, TnError> {
    let filters = if failed_only { json!([["success", "=", false]]) } else { json!([]) };
    let data = json!({
        "services": [service],
        "query-filters": filters,
        "query-options": {"order_by": ["-message_timestamp"], "offset": offset, "limit": AUDIT_PAGE},
    });
    let r = c.call_timeout("audit.query", json!([data]), Duration::from_secs(15)).await?;
    Ok(r.arr().iter().enumerate().filter_map(|(i, j)| AuditEntry::from(j, offset + i)).collect())
}

// ---------------------------------------------------------------- boot environments

/// A boot environment (boot.environment.query): one installed TrueNAS version the server can start from.
#[derive(Clone, Debug)]
pub struct BootEnv {
    pub id: String,
    /// The one running now.
    pub active: bool,
    /// The one the next boot uses.
    pub activated: bool,
    pub created_ms: Option<i64>,
    pub used_bytes: i64,
    /// Protected from being cleaned up by the updater.
    pub keep: bool,
    pub can_activate: bool,
}

impl BootEnv {
    pub fn from(j: &Value) -> Option<BootEnv> {
        Some(BootEnv {
            id: j.g("id").s()?.to_string(),
            active: j.g("active").b().unwrap_or(false),
            activated: j.g("activated").b().unwrap_or(false),
            created_ms: j.g("created").epoch_ms(),
            used_bytes: j.g("used_bytes").i().unwrap_or(0),
            keep: j.g("keep").b().unwrap_or(false),
            can_activate: j.g("can_activate").b().unwrap_or(false),
        })
    }
}

pub async fn boot_envs(c: &Connection) -> Result<Vec<BootEnv>, TnError> {
    let mut l: Vec<BootEnv> = list(c, "boot.environment.query", json!([])).await?.iter().filter_map(BootEnv::from).collect();
    l.sort_by_key(|e| std::cmp::Reverse(e.created_ms.unwrap_or(0)));
    Ok(l)
}

/// Makes `id` the one the next boot starts from.
pub async fn activate_boot_env(c: &Connection, id: &str) -> Result<(), TnError> {
    c.call("boot.environment.activate", json!([{"id": id}])).await.map(|_| ())
}

/// Protects `id` from the updater's clean-up, or stops protecting it.
pub async fn keep_boot_env(c: &Connection, id: &str, keep: bool) -> Result<(), TnError> {
    c.call("boot.environment.keep", json!([{"id": id, "value": keep}])).await.map(|_| ())
}

/// Deletes `id` for good. TrueNAS refuses the running one and the one for the next boot.
pub async fn destroy_boot_env(c: &Connection, id: &str) -> Result<(), TnError> {
    c.call("boot.environment.destroy", json!([{"id": id}])).await.map(|_| ())
}

// ---------------------------------------------------------------- cron jobs

/// A cron schedule's five fields.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Schedule {
    pub minute: String,
    pub hour: String,
    pub dom: String,
    pub month: String,
    pub dow: String,
}

impl Schedule {
    pub fn from(j: &Value) -> Option<Schedule> {
        j.as_object()?;
        let field = |k: &str, d: &str| j.g(k).s().unwrap_or(d).to_string();
        Some(Schedule { minute: field("minute", "00"), hour: field("hour", "*"), dom: field("dom", "*"), month: field("month", "*"), dow: field("dow", "*") })
    }
}

/// A cron job (cronjob.query).
#[derive(Clone, Debug)]
pub struct CronJob {
    pub id: i64,
    pub enabled: bool,
    pub command: String,
    pub description: String,
    pub user: String,
    pub schedule: Option<Schedule>,
}

impl CronJob {
    pub fn from(j: &Value) -> Option<CronJob> {
        Some(CronJob {
            id: j.g("id").i()?,
            enabled: j.g("enabled").b().unwrap_or(true),
            command: j.g("command").st(),
            description: j.g("description").st(),
            user: j.g("user").st(),
            schedule: Schedule::from(j.g("schedule")),
        })
    }
    /// The description, or the command when it has none.
    pub fn name(&self) -> &str {
        if self.description.trim().is_empty() { &self.command } else { &self.description }
    }
}

pub async fn cron_jobs(c: &Connection) -> Result<Vec<CronJob>, TnError> {
    Ok(list(c, "cronjob.query", json!([])).await?.iter().filter_map(CronJob::from).collect())
}

pub async fn set_cron_enabled(c: &Connection, id: i64, enabled: bool) -> Result<(), TnError> {
    c.call("cronjob.update", json!([id, {"enabled": enabled}])).await.map(|_| ())
}

/// Runs the cron job's command now, as a job (it shows under Jobs).
pub async fn run_cron(c: &Connection, id: i64) -> Result<(), TnError> {
    let r = c.call("cronjob.run", json!([id, false])).await?;
    jobs::await_start(c, &r, Duration::from_secs(3)).await
}

// ---------------------------------------------------------------- configuration backup

/// Downloads the server's configuration (config.save through core.download). With `secret_seed` or
/// `root_keys` TrueNAS makes a tar file that also holds those; without them it's the configuration
/// database alone. The download address works once and is only fetched from this server, with its
/// pinned certificate.
pub async fn download_config(c: &Connection, secret_seed: bool, root_keys: bool, file_name: &str) -> Result<Vec<u8>, TnError> {
    let options = json!({"secretseed": secret_seed, "pool_keys": false, "root_authorized_keys": root_keys});
    let r = c.call("core.download", json!(["config.save", [options], file_name, false])).await?;
    let path = r.arr().get(1).and_then(|p| p.s()).filter(|p| p.starts_with('/')).ok_or(TnError::Call { errname: None, detail: None })?.to_string();
    c.download(&path).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn models() {
        let vm = VmInfo::from(&json!({"id": 3, "name": "web", "status": {"state": "RUNNING"}, "vcpus": 2, "cores": 2, "threads": 1, "memory": 4096})).unwrap();
        assert!(vm.running());
        assert_eq!(vm.cpu_count(), 4);
        let i = InstanceInfo::from(&json!({"id": "ct1", "type": "CONTAINER", "status": "STOPPED", "memory": 0, "image": {"os": "debian", "release": "trixie"}, "aliases": [{"address": "10.0.0.5"}]})).unwrap();
        assert_eq!(i.name, "ct1");
        assert_eq!(i.image, "debian trixie");
        assert_eq!(i.memory, None);
        let u = UserInfo::from(&json!({"id": 70, "uid": 3000, "username": "alex", "group": {"bsdgrp_group": "alex"}, "groups": [40, 41], "sudo_commands": ["ALL"], "sshpubkey": " ", "api_keys": [1, 2]})).unwrap();
        assert!(u.sudo && !u.has_ssh_key && u.local);
        assert_eq!(u.group, "alex");
        assert_eq!(u.api_keys, 2);
        let g = GroupInfo::from(&json!({"id": 40, "gid": 3000, "group": "media", "users": [70]})).unwrap();
        assert_eq!(g.name, "media");
        let e = AuditEntry::from(&json!({"message_timestamp": 1700000000, "event_data": {"method": "pool.query", "description": ""}, "success": false}), 7).unwrap();
        assert_eq!(e.id, "row-7");
        assert_eq!(e.at_ms, Some(1700000000000));
        assert_eq!(e.summary.as_deref(), Some("pool.query"));
        let b = BootEnv::from(&json!({"id": "25.10.1", "active": true, "created": {"$date": 1700000000000i64}, "used_bytes": 100})).unwrap();
        assert!(b.active && !b.activated);
        let c = CronJob::from(&json!({"id": 1, "command": "echo hi", "description": "", "schedule": {"minute": "0", "hour": "3"}})).unwrap();
        assert_eq!(c.name(), "echo hi");
        assert_eq!(c.schedule.unwrap().dow, "*");
        assert_eq!(newest(&json!([{"data": [[1, 90.0], [2, 95.5], [3, null]]}])), Some(95.5));
    }
}
