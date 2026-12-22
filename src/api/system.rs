// SPDX-License-Identifier: GPL-3.0-only
//! The System tab's data (SystemRepository.kt, ShellSession.kt, and the parts of OverviewReader.kt the
//! System tab shows): the server at a glance, jobs, updates, network interfaces with live traffic,
//! power, and the web shell's socket. Data here is read when a screen opens (and polled while it's
//! visible) rather than cached, as it changes often.

use std::collections::HashMap;
use std::time::Duration;

use serde_json::{Value, json};

use super::jobs::{self, JobInfo};
use super::{Capabilities, Connection, J, TnError, UpdateApi, ws};

// ---------------------------------------------------------------- the server at a glance

/// The basics from system.info, read leniently.
#[derive(Clone, Debug, Default)]
pub struct SystemInfo {
    pub hostname: String,
    pub version: String,
    /// The CPU model.
    pub model: String,
    pub cores: i64,
    pub physmem: i64,
    pub uptime_seconds: i64,
    /// When `uptime_seconds` was read (Unix ms), so uptime keeps counting.
    pub read_at_ms: i64,
}

impl SystemInfo {
    pub fn from(j: &Value, now_ms: i64) -> Option<SystemInfo> {
        j.as_object()?;
        Some(SystemInfo {
            hostname: j.g("hostname").st(),
            version: j.g("version").st(),
            model: j.g("model").st(),
            cores: j.g("cores").i().unwrap_or(0),
            physmem: j.g("physmem").i().unwrap_or(0),
            uptime_seconds: j.g("uptime_seconds").f().map(|f| f as i64).unwrap_or(0),
            read_at_ms: now_ms,
        })
    }
}

/// An installed app, for the counts on the System tab.
#[derive(Clone, Debug)]
pub struct AppBrief {
    #[allow(dead_code)]
    pub name: String,
    /// RUNNING, DEPLOYING, STOPPED, STOPPING, CRASHED.
    pub state: String,
    pub upgrade_available: bool,
}

impl AppBrief {
    pub fn from(j: &Value) -> Option<AppBrief> {
        Some(AppBrief { name: j.g("name").s()?.to_string(), state: j.g("state").st(), upgrade_available: j.g("upgrade_available").b().unwrap_or(false) })
    }
}

/// An alert, for the count on the System tab and the UPS screen.
#[derive(Clone, Debug)]
pub struct AlertBrief {
    pub klass: String,
    /// INFO, NOTICE, WARNING, ERROR, CRITICAL, ALERT, EMERGENCY.
    pub level: String,
    pub text: String,
    pub dismissed: bool,
}

impl AlertBrief {
    pub fn from(j: &Value) -> Option<AlertBrief> {
        j.g("uuid").s().or_else(|| j.g("id").s())?;
        Some(AlertBrief {
            klass: j.g("klass").st(),
            level: j.g("level").st(),
            // `formatted` has the alert's details filled in (with a little HTML); `text` is the template.
            text: j.g("formatted").s().or_else(|| j.g("text").s()).unwrap_or("").to_string(),
            dismissed: j.g("dismissed").b().unwrap_or(false),
        })
    }
    /// "critical", "warning" or "info".
    pub fn severity(&self) -> &'static str {
        match self.level.to_uppercase().as_str() {
            "ERROR" | "CRITICAL" | "ALERT" | "EMERGENCY" => "critical",
            "WARNING" => "warning",
            _ => "info",
        }
    }
}

/// Whether a newer TrueNAS can be installed (the System tab's Updates row).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct UpdateInfo {
    pub available: bool,
    pub version: Option<String>,
    /// An update was already applied and needs a reboot (25.04).
    pub applied: bool,
}

/// What the System tab shows (the parts of the Overview snapshot it uses).
#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    pub info: Option<SystemInfo>,
    pub apps: Vec<AppBrief>,
    pub alerts: Vec<AlertBrief>,
    pub update: Option<UpdateInfo>,
    pub reboot_reasons: Vec<String>,
}

/// Reasons a reboot is pending, from system.reboot.info.
pub fn reboot_reasons(j: &Value) -> Vec<String> {
    j.g("reboot_required_reasons").arr().iter().filter_map(|r| r.g("reason").s().or_else(|| r.s()).map(str::to_string)).collect()
}

/// Calls `method` when this user may; None when not allowed, not on this version or it failed.
async fn opt(c: &Connection, caps: &Capabilities, method: &str, params: Value) -> Option<Value> {
    if !caps.has(method) {
        return None;
    }
    c.call(method, params).await.ok()
}

/// Reads system info, apps, alerts, the update state and a pending reboot. Methods this user can't call
/// are skipped. 25.04's update check asks the update server, so it only runs when `check_legacy` is set;
/// otherwise `previous` is kept.
pub async fn snapshot(c: &Connection, caps: &Capabilities, check_legacy: bool, previous: Option<UpdateInfo>, now_ms: i64) -> Result<Snapshot, TnError> {
    // system.info doubles as the check that the server answers at all.
    let info = if caps.has("system.info") { Some(c.call("system.info", json!([])).await?) } else { None };
    let (reboot, apps, alerts, update) = tokio::join!(
        opt(c, caps, "system.reboot.info", json!([])),
        opt(c, caps, "app.query", json!([])),
        opt(c, caps, "alert.list", json!([])),
        read_update(c, caps, check_legacy, previous),
    );
    Ok(Snapshot {
        info: info.as_ref().and_then(|i| SystemInfo::from(i, now_ms)),
        apps: apps.as_ref().map(|a| a.arr().iter().filter_map(AppBrief::from).collect()).unwrap_or_default(),
        alerts: alerts.as_ref().map(|a| a.arr().iter().filter_map(AlertBrief::from).collect()).unwrap_or_default(),
        update,
        reboot_reasons: reboot.as_ref().map(reboot_reasons).unwrap_or_default(),
    })
}

async fn read_update(c: &Connection, caps: &Capabilities, check_legacy: bool, previous: Option<UpdateInfo>) -> Option<UpdateInfo> {
    let r = match caps.update_api() {
        UpdateApi::Profiles => c.call("update.status", json!([])).await.map(|r| {
            let version = r.at("status.new_version.version").s().map(str::to_string);
            UpdateInfo { available: version.is_some(), version, applied: false }
        }),
        UpdateApi::Legacy => {
            if !check_legacy && previous.is_some() {
                return previous;
            }
            c.call("update.check_available", json!([])).await.map(|r| legacy_update(&r))
        }
        UpdateApi::None => return None,
    };
    r.ok().or(previous)
}

fn legacy_update(r: &Value) -> UpdateInfo {
    match r.g("status").s() {
        Some("AVAILABLE") => UpdateInfo { available: true, version: r.g("version").s().map(str::to_string), applied: false },
        Some("REBOOT_REQUIRED") => UpdateInfo { applied: true, ..Default::default() },
        _ => UpdateInfo::default(),
    }
}

// ---------------------------------------------------------------- jobs

/// The newest 100 jobs.
pub async fn jobs(c: &Connection) -> Result<Vec<JobInfo>, TnError> {
    let r = c.call("core.get_jobs", json!([[], {"order_by": ["-id"], "limit": 100}])).await?;
    Ok(r.arr().iter().filter_map(JobInfo::from).collect())
}

pub async fn abort_job(c: &Connection, id: i64) -> Result<(), TnError> {
    c.call("core.job_abort", json!([id])).await.map(|_| ())
}

// ---------------------------------------------------------------- updates

/// What the Updates screen shows.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct UpdateStatus {
    pub current: Option<String>,
    pub new_version: Option<String>,
    pub release_notes_url: Option<String>,
    /// Download already running, 0–100.
    pub download_percent: Option<f64>,
    /// TrueNAS couldn't check (no internet, update server down…).
    pub error: Option<String>,
    /// 25.04: an update was applied and waits for a reboot.
    pub reboot_required: bool,
}

/// 25.10+: update.status; 25.04: update.check_available. None when this server has neither.
pub async fn update_status(c: &Connection, caps: &Capabilities) -> Result<Option<UpdateStatus>, TnError> {
    let current = caps.version.as_ref().map(|v| v.label.clone());
    Ok(match caps.update_api() {
        UpdateApi::Profiles => Some(profiles_status(&c.call("update.status", json!([])).await?, current)),
        UpdateApi::Legacy => Some(legacy_status(&c.call("update.check_available", json!([])).await?, current)),
        UpdateApi::None => None,
    })
}

fn profiles_status(r: &Value, current: Option<String>) -> UpdateStatus {
    let s = |v: &Value| v.s().map(str::to_string);
    UpdateStatus {
        current,
        new_version: s(r.at("status.new_version.version")),
        release_notes_url: s(r.at("status.new_version.release_notes_url")),
        download_percent: r.at("update_download_progress.percent").f(),
        error: if r.g("code").s() == Some("ERROR") { s(r.at("error.reason")).or_else(|| s(r.at("error.errname"))) } else { None },
        reboot_required: false,
    }
}

fn legacy_status(r: &Value, current: Option<String>) -> UpdateStatus {
    match r.g("status").s() {
        Some("AVAILABLE") => UpdateStatus {
            current,
            new_version: r.g("version").s().map(str::to_string),
            release_notes_url: r.g("notes").s().filter(|n| n.starts_with("http")).or_else(|| r.g("release_notes_url").s()).map(str::to_string),
            ..Default::default()
        },
        Some("REBOOT_REQUIRED") => UpdateStatus { current, reboot_required: true, ..Default::default() },
        _ => UpdateStatus { current, ..Default::default() },
    }
}

/// update.run (25.10+) or update.update (25.04), when this user may call one.
pub fn update_method(caps: &Capabilities) -> Option<&'static str> {
    if caps.has("update.run") {
        Some("update.run")
    } else if caps.has("update.update") {
        Some("update.update")
    } else {
        None
    }
}

/// Starts the update as a job. TrueNAS reboots afterwards when `reboot`. Downloading and applying can
/// take a long time (and a reboot ends the connection anyway): only an early failure is reported.
pub async fn run_update(c: &Connection, caps: &Capabilities, reboot: bool) -> Result<(), TnError> {
    let method = update_method(caps).ok_or_else(|| TnError::MethodMissing("update.run".into()))?;
    let r = c.call(method, json!([{"reboot": reboot}])).await?;
    jobs::await_start(c, &r, Duration::from_secs(8)).await
}

// ---------------------------------------------------------------- network

/// A network interface with its addresses.
#[derive(Clone, Debug)]
pub struct NetInterface {
    pub name: String,
    pub kind: String,
    pub description: String,
    pub link_up: bool,
    pub mtu: Option<i64>,
    pub addresses: Vec<String>,
    pub dhcp: bool,
}

impl NetInterface {
    pub fn from(j: &Value) -> Option<NetInterface> {
        let name = j.g("name").s()?.to_string();
        let state = j.g("state");
        let aliases = if state.g("aliases").as_array().is_some() { state.g("aliases").arr() } else { j.g("aliases").arr() };
        let addresses = aliases
            .iter()
            .filter_map(|a| {
                if let Some(t) = a.g("type").s() {
                    if t != "INET" && t != "INET6" {
                        return None;
                    }
                }
                let addr = a.g("address").s()?;
                // Skip IPv6 link-local addresses: not useful to reach the server.
                if addr.to_lowercase().starts_with("fe80") {
                    return None;
                }
                let mask = a.g("netmask").i().map(|m| m.to_string()).or_else(|| a.g("netmask").s().map(str::to_string)).filter(|m| !m.trim().is_empty());
                Some(match mask {
                    Some(m) => format!("{addr}/{m}"),
                    None => addr.to_string(),
                })
            })
            .collect();
        Some(NetInterface {
            name,
            kind: j.g("type").st(),
            description: j.g("description").st(),
            link_up: state.g("link_state").s().is_some_and(|s| s.to_uppercase().contains("UP")),
            mtu: state.g("mtu").i().or_else(|| j.g("mtu").i()),
            addresses,
            dhcp: j.g("ipv4_dhcp").b().unwrap_or(false),
        })
    }
}

pub async fn interfaces(c: &Connection) -> Result<Vec<NetInterface>, TnError> {
    let r = c.call("interface.query", json!([])).await?;
    let mut list: Vec<NetInterface> = r.arr().iter().filter_map(NetInterface::from).collect();
    list.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(list)
}

/// Live traffic per interface, bytes per second.
#[derive(Clone, Debug, PartialEq)]
pub struct NetRate {
    pub rx: f64,
    pub tx: f64,
    pub speed_mbps: Option<i64>,
}

/// The subscription for live traffic: reporting.realtime every 2 seconds.
pub const REALTIME_EVENT: &str = "reporting.realtime:{\"interval\":2}";

/// The rates in one reporting.realtime event; None when it has no interfaces.
pub fn net_rates(fields: &Value) -> Option<HashMap<String, NetRate>> {
    let ifaces = fields.g("interfaces").as_object()?;
    Some(
        ifaces
            .iter()
            .map(|(k, v)| {
                (k.clone(), NetRate { rx: v.g("received_bytes_rate").f().unwrap_or(0.0), tx: v.g("sent_bytes_rate").f().unwrap_or(0.0), speed_mbps: v.g("speed").i().filter(|s| *s > 0) })
            })
            .collect(),
    )
}

// ---------------------------------------------------------------- power

/// system.reboot / system.shutdown (Full Admin). The connection drops right after.
pub async fn power(c: &Connection, shutdown: bool) -> Result<(), TnError> {
    let method = if shutdown { "system.shutdown" } else { "system.reboot" };
    let r = c.call(method, json!(["Requested from TrueCtrl", {}])).await?;
    let _ = jobs::await_start(c, &r, Duration::from_secs(3)).await;
    Ok(())
}

// ---------------------------------------------------------------- the web shell

/// The TrueNAS web shell (`wss://<host>/websocket/shell`), opened by the app so it uses the pinned
/// certificate. It signs in with a short-lived token from auth.generate_token, sent as the first
/// message; TrueNAS answers `{"msg": "connected", "id": …}` and from then on carries the terminal's
/// bytes both ways. Returns the socket and the shell's id (for core.resize_shell).
pub async fn open_shell(c: &Connection) -> Result<(ws::Reader, ws::Sender, String), TnError> {
    // One minute is plenty to open the socket; the token isn't kept anywhere.
    let token = c.call("auth.generate_token", json!([60, {}, true])).await?;
    let token = token.s().ok_or(TnError::Call { errname: None, detail: None })?.to_string();
    let (mut reader, sender) = c.open_ws("/websocket/shell").await?;
    sender.text(json!({"token": token, "options": {}}).to_string());
    loop {
        match tokio::time::timeout(Duration::from_secs(20), reader.next()).await {
            Err(_) => {
                sender.close();
                return Err(TnError::Unreachable("timeout".into()));
            }
            Ok(ws::Message::Text(t)) => {
                let m: Value = serde_json::from_str(&t).unwrap_or(Value::Null);
                match m.g("msg").s() {
                    Some("connected") => return Ok((reader, sender, m.g("id").st())),
                    Some("failed") => {
                        sender.close();
                        let reason = m.at("error.reason").s().or_else(|| m.g("error").s()).map(str::to_string);
                        return Err(if reason.as_deref().is_some_and(|r| r.to_lowercase().contains("web_shell")) {
                            TnError::Forbidden(reason)
                        } else {
                            TnError::Call { errname: None, detail: reason }
                        });
                    }
                    _ => {}
                }
            }
            Ok(ws::Message::Close) => return Err(TnError::Unreachable("closed".into())),
            Ok(_) => {}
        }
    }
}

/// Sets the shell's terminal size.
#[cfg_attr(not(feature = "vte"), allow(dead_code))]
pub async fn resize_shell(c: &Connection, id: &str, cols: i64, rows: i64) {
    if !id.is_empty() {
        let _ = c.call("core.resize_shell", json!([id, cols, rows])).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interface_parsing() {
        let j = json!({"name": "enp1s0", "type": "PHYSICAL", "description": "", "ipv4_dhcp": true,
            "state": {"link_state": "LINK_STATE_UP", "mtu": 1500, "aliases": [
                {"type": "INET", "address": "192.168.0.10", "netmask": 24},
                {"type": "INET6", "address": "fe80::1", "netmask": 64},
                {"type": "LINK", "address": "aa:bb:cc:dd:ee:ff"}]}});
        let i = NetInterface::from(&j).unwrap();
        assert!(i.link_up && i.dhcp);
        assert_eq!(i.mtu, Some(1500));
        assert_eq!(i.addresses, vec!["192.168.0.10/24".to_string()]);
    }

    #[test]
    fn rates() {
        let r = net_rates(&json!({"interfaces": {"eno1": {"received_bytes_rate": 10.5, "sent_bytes_rate": 2, "speed": 0}}})).unwrap();
        assert_eq!(r["eno1"], NetRate { rx: 10.5, tx: 2.0, speed_mbps: None });
        assert!(net_rates(&json!({"cpu": {}})).is_none());
    }

    #[test]
    fn updates() {
        let p = profiles_status(
            &json!({"code": "NORMAL", "status": {"new_version": {"version": "25.10.2", "release_notes_url": "https://example.org/n"}}, "update_download_progress": {"percent": 40}}),
            Some("25.10.1".into()),
        );
        assert_eq!(p.new_version.as_deref(), Some("25.10.2"));
        assert_eq!(p.download_percent, Some(40.0));
        assert!(p.error.is_none());
        let e = profiles_status(&json!({"code": "ERROR", "error": {"errname": "ENONET", "reason": "No network"}}), None);
        assert_eq!(e.error.as_deref(), Some("No network"));
        let l = legacy_status(&json!({"status": "AVAILABLE", "version": "25.04.3", "notes": "not a link"}), None);
        assert_eq!(l.new_version.as_deref(), Some("25.04.3"));
        assert!(l.release_notes_url.is_none());
        assert!(legacy_status(&json!({"status": "REBOOT_REQUIRED"}), None).reboot_required);
        assert_eq!(legacy_update(&json!({"status": "UNAVAILABLE"})), UpdateInfo::default());
        assert_eq!(reboot_reasons(&json!({"reboot_required_reasons": [{"code": "X", "reason": "FIPS changed"}]})), vec!["FIPS changed".to_string()]);
    }
}
