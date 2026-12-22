// SPDX-License-Identifier: GPL-3.0-only
//! SMB and NFS shares, the services behind them, and who's connected over SMB (SharingRepository.kt,
//! ShareForms.kt). TrueNAS 25.10 changed the SMB share shape (`readonly`, purpose `options`) and
//! moved service start/stop/restart to `service.control` (a job).

use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::api::{Capabilities, Connection, J, TnError, jobs};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ShareKind {
    #[serde(rename = "SMB")]
    Smb,
    #[serde(rename = "NFS")]
    Nfs,
}

impl ShareKind {
    pub fn parse(s: &str) -> Option<ShareKind> {
        match s.to_ascii_uppercase().as_str() {
            "SMB" => Some(ShareKind::Smb),
            "NFS" => Some(ShareKind::Nfs),
            _ => None,
        }
    }
    /// "SMB" or "NFS", as shown.
    pub fn label(self) -> &'static str {
        match self {
            ShareKind::Smb => "SMB",
            ShareKind::Nfs => "NFS",
        }
    }
    /// The method namespace.
    pub fn ns(self) -> &'static str {
        match self {
            ShareKind::Smb => "sharing.smb",
            ShareKind::Nfs => "sharing.nfs",
        }
    }
    /// The role that changes these shares.
    pub fn role(self) -> &'static str {
        match self {
            ShareKind::Smb => "SHARING_SMB_WRITE",
            ShareKind::Nfs => "SHARING_NFS_WRITE",
        }
    }
    /// The service behind these shares.
    pub fn service(self) -> &'static str {
        match self {
            ShareKind::Smb => "cifs",
            ShareKind::Nfs => "nfs",
        }
    }
}

/// An SMB or NFS share. NFS shares have no name; their path is shown instead.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ShareInfo {
    pub kind: ShareKind,
    pub id: i64,
    pub name: String,
    pub path: String,
    pub comment: String,
    pub enabled: bool,
    pub readonly: bool,
    /// The dataset is locked, so the share isn't available.
    #[serde(default)]
    pub locked: bool,
    /// SMB purpose (DEFAULT_SHARE, TIMEMACHINE_SHARE, …) or NFS networks and hosts.
    #[serde(default)]
    pub extra: String,
}

impl ShareInfo {
    pub fn smb(o: &Value) -> Option<ShareInfo> {
        Some(ShareInfo {
            kind: ShareKind::Smb,
            id: o.g("id").i()?,
            name: o.g("name").st(),
            path: o.g("path").st(),
            comment: o.g("comment").st(),
            enabled: o.g("enabled").b().unwrap_or(true),
            // 25.04 calls it `ro`, 25.10 `readonly`.
            readonly: o.g("readonly").b().or_else(|| o.g("ro").b()).unwrap_or(false),
            locked: o.g("locked").b().unwrap_or(false),
            extra: o.g("purpose").st(),
        })
    }

    pub fn nfs(o: &Value) -> Option<ShareInfo> {
        let path = o.g("path").s().map(str::to_string).or_else(|| o.g("paths").arr().first().and_then(|p| p.s()).map(str::to_string)).unwrap_or_default();
        let clients: Vec<String> = o.g("networks").arr().iter().chain(o.g("hosts").arr()).filter_map(|v| v.s().map(str::to_string)).collect();
        Some(ShareInfo {
            kind: ShareKind::Nfs,
            id: o.g("id").i()?,
            name: path.clone(),
            path,
            comment: o.g("comment").st(),
            enabled: o.g("enabled").b().unwrap_or(true),
            readonly: o.g("readonly").b().or_else(|| o.g("ro").b()).unwrap_or(false),
            locked: o.g("locked").b().unwrap_or(false),
            extra: clients.join(", "),
        })
    }

    /// The name, or the path when it has none.
    pub fn title(&self) -> &str {
        if self.name.trim().is_empty() { &self.path } else { &self.name }
    }
}

/// A TrueNAS service (Models.kt ServiceInfo).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ServiceInfo {
    pub id: i64,
    pub service: String,
    /// Starts on boot.
    pub enable: bool,
    pub state: String,
}

impl ServiceInfo {
    pub fn from(o: &Value) -> Option<ServiceInfo> {
        Some(ServiceInfo { id: o.g("id").i().unwrap_or(0), service: o.g("service").s()?.to_string(), enable: o.g("enable").b().unwrap_or(false), state: o.g("state").st() })
    }
    pub fn running(&self) -> bool {
        self.state == "RUNNING"
    }
}

/// A service's name as people know it (AttentionList.kt serviceLabel).
pub fn service_label(service: &str) -> String {
    match service.to_lowercase().as_str() {
        "cifs" => "SMB".into(),
        "nfs" => "NFS".into(),
        "ssh" => "SSH".into(),
        "ups" => "UPS".into(),
        "snmp" => "SNMP".into(),
        "ftp" => "FTP".into(),
        "iscsitarget" => "iSCSI".into(),
        "nvmet" => "NVMe-oF".into(),
        "smartd" => "S.M.A.R.T.".into(),
        _ => {
            let mut c = service.chars();
            c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
        }
    }
}

/// Someone connected to an SMB share, from smb.status.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SmbSession {
    pub user: String,
    pub machine: String,
    #[serde(default)]
    pub share: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SharingSnapshot {
    #[serde(default)]
    pub smb: Vec<ShareInfo>,
    #[serde(default)]
    pub nfs: Vec<ShareInfo>,
    #[serde(default)]
    pub services: Vec<ServiceInfo>,
    /// None when smb.status isn't available to this user or version.
    #[serde(default)]
    pub smb_sessions: Option<Vec<SmbSession>>,
}

impl SharingSnapshot {
    pub fn service_for(&self, kind: ShareKind) -> Option<&ServiceInfo> {
        self.services.iter().find(|s| s.service == kind.service())
    }
}

/// The offline copy: when it was read (Unix ms) and what.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SharingCache {
    pub updated_at: i64,
    pub snapshot: SharingSnapshot,
}

pub const CACHE_KIND: &str = "sharing";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServiceVerb {
    Start,
    Stop,
    Restart,
}

impl ServiceVerb {
    pub fn name(self) -> &'static str {
        match self {
            ServiceVerb::Start => "START",
            ServiceVerb::Stop => "STOP",
            ServiceVerb::Restart => "RESTART",
        }
    }
}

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

/// Shares, services and SMB sessions.
pub async fn read(c: &Connection, caps: Arc<Capabilities>) -> Result<SharingSnapshot, TnError> {
    let (smb, nfs, services, status) = tokio::join!(
        opt(c, &caps, "sharing.smb.query", json!([])),
        opt(c, &caps, "sharing.nfs.query", json!([])),
        opt(c, &caps, "service.query", json!([])),
        opt(c, &caps, "smb.status", json!(["SESSIONS"])),
    );
    let mut smb: Vec<ShareInfo> = smb?.unwrap_or_default().arr().iter().filter_map(ShareInfo::smb).collect();
    smb.sort_by_key(|s| s.name.to_lowercase());
    let mut nfs: Vec<ShareInfo> = nfs?.unwrap_or_default().arr().iter().filter_map(ShareInfo::nfs).collect();
    nfs.sort_by(|a, b| a.path.cmp(&b.path));
    let mut services: Vec<ServiceInfo> = services?.unwrap_or_default().arr().iter().filter_map(ServiceInfo::from).collect();
    services.sort_by(|a, b| a.service.cmp(&b.service));
    let smb_sessions = status?.map(|v| sessions_of(&v));
    Ok(SharingSnapshot { smb, nfs, services, smb_sessions })
}

/// smb.status("SESSIONS") is a list on some versions and a map keyed by session id on others.
pub fn sessions_of(j: &Value) -> Vec<SmbSession> {
    let items: Vec<&Value> = match j {
        Value::Array(a) => a.iter().collect(),
        Value::Object(o) => o.values().collect(),
        _ => return vec![],
    };
    items
        .into_iter()
        .filter_map(|o| {
            if !o.is_object() {
                return None;
            }
            let user = o.g("username").s().map(str::to_string).or_else(|| o.g("uid").s().map(str::to_string)).or_else(|| o.g("uid").i().map(|n| n.to_string()))?;
            let machine = o.g("remote_machine").s().or_else(|| o.g("hostname").s()).map(str::to_string).unwrap_or_else(|| o.g("remote_address").st());
            Some(SmbSession { user, machine, share: String::new() })
        })
        .collect()
}

pub async fn set_share_enabled(c: &Connection, kind: ShareKind, id: i64, enabled: bool) -> Result<(), TnError> {
    c.call(&format!("{}.update", kind.ns()), json!([id, {"enabled": enabled}])).await.map(|_| ())
}

/// TrueNAS 25.10 and newer: the new SMB share shape (`readonly`, purpose `options`).
pub fn smb_new_api(caps: Option<&Capabilities>) -> bool {
    caps.and_then(|c| c.version.as_ref()).map(|v| v.at_least(&[25, 10])).unwrap_or(true)
}

/// One share as TrueNAS returns it, for the editor (keeps fields TrueCtrl doesn't edit).
pub async fn share_raw(c: &Connection, kind: ShareKind, id: i64) -> Result<Option<Value>, TnError> {
    let v = c.call(&format!("{}.query", kind.ns()), json!([[["id", "=", id]]])).await?;
    Ok(v.arr().first().filter(|o| o.is_object()).cloned())
}

/// The SMB share purposes this server offers (sharing.smb.presets), as name → TrueNAS's own
/// description. Falls back to the default purpose when the call isn't available.
pub async fn smb_purposes(c: &Connection, caps: Arc<Capabilities>, new_api: bool) -> Vec<(String, String)> {
    let mut out = vec![];
    if caps.has("sharing.smb.presets") {
        if let Ok(Value::Object(o)) = c.call("sharing.smb.presets", json!([])).await {
            for (k, v) in o {
                // 25.04's "No presets" is the only purpose whose read-only, browsable and ABE settings
                // aren't overridden by the purpose; from 25.10 on it doesn't exist.
                if k == "NO_PRESET" && new_api {
                    continue;
                }
                let verbose = v.g("verbose_name").s().map(str::to_string).unwrap_or_else(|| k.clone());
                out.push((k, verbose));
            }
        }
    }
    if out.is_empty() {
        out.push((SmbForm::DEFAULT_PURPOSE.to_string(), SmbForm::DEFAULT_PURPOSE.to_string()));
    }
    out
}

pub async fn save_smb(c: &Connection, id: Option<i64>, form: &SmbForm, new_api: bool) -> Result<(), TnError> {
    let payload = form.to_payload(new_api);
    match id {
        None => c.call("sharing.smb.create", json!([payload])).await,
        Some(id) => c.call("sharing.smb.update", json!([id, payload])).await,
    }
    .map(|_| ())
}

pub async fn save_nfs(c: &Connection, id: Option<i64>, form: &NfsForm) -> Result<(), TnError> {
    let payload = form.to_payload();
    match id {
        None => c.call("sharing.nfs.create", json!([payload])).await,
        Some(id) => c.call("sharing.nfs.update", json!([id, payload])).await,
    }
    .map(|_| ())
}

/// Deletes the share only; the dataset and its files stay. SMB clients on it are disconnected.
pub async fn delete_share(c: &Connection, kind: ShareKind, id: i64) -> Result<(), TnError> {
    c.call(&format!("{}.delete", kind.ns()), json!([id])).await.map(|_| ())
}

/// Start automatically on boot.
pub async fn set_service_enabled(c: &Connection, service: &ServiceInfo, enabled: bool) -> Result<(), TnError> {
    c.call("service.update", json!([service.id, {"enable": enabled}])).await.map(|_| ())
}

/// Starts the service now and sets it to start on boot; each step only when needed.
pub async fn start_and_enable(c: &Connection, service: &ServiceInfo, has_control: bool) -> Result<(), TnError> {
    if !service.enable {
        set_service_enabled(c, service, true).await?;
    }
    if !service.running() {
        control(c, service, ServiceVerb::Start, has_control).await?;
    }
    Ok(())
}

/// Starts, stops or restarts a service: `service.control(verb, service)` (a job) from 25.10 on,
/// `service.start/stop/restart(service)` on 25.04. Fails when TrueNAS reports it didn't work.
pub async fn control(c: &Connection, service: &ServiceInfo, verb: ServiceVerb, has_control: bool) -> Result<(), TnError> {
    let options = json!({"silent": false});
    let result = if has_control {
        let r = c.call("service.control", json!([verb.name(), service.service, options])).await?;
        jobs::await_result(c, &r, Duration::from_secs(120)).await?
    } else {
        c.call(&format!("service.{}", verb.name().to_lowercase()), json!([service.service, options])).await?
    };
    // Both return whether the service ended up in the wanted state.
    if result.as_bool() == Some(false) {
        return Err(TnError::Call { errname: None, detail: None });
    }
    Ok(())
}

// ---------------------------------------------------------------- forms

/// What the SMB share editor edits. TrueNAS 25.10 moved `ro`/`abe` to `readonly` and
/// `access_based_share_enumeration`, and guest access into the purpose `options` (only the
/// LEGACY_SHARE purpose has it); 25.04 has them all as flat fields. [SmbForm::to_payload] writes the
/// right shape.
#[derive(Clone, Debug, PartialEq)]
pub struct SmbForm {
    pub name: String,
    pub path: String,
    pub purpose: String,
    pub comment: String,
    pub enabled: bool,
    pub readonly: bool,
    pub browsable: bool,
    pub abe: bool,
    pub guest_ok: bool,
    /// 25.10: the existing share's purpose options, kept as they are when the purpose doesn't change.
    pub options: Option<Map<String, Value>>,
    pub original_purpose: Option<String>,
}

impl Default for SmbForm {
    fn default() -> Self {
        SmbForm {
            name: String::new(),
            path: String::new(),
            purpose: SmbForm::DEFAULT_PURPOSE.into(),
            comment: String::new(),
            enabled: true,
            readonly: false,
            browsable: true,
            abe: false,
            guest_ok: false,
            options: None,
            original_purpose: None,
        }
    }
}

impl SmbForm {
    pub const DEFAULT_PURPOSE: &'static str = "DEFAULT_SHARE";
    pub const LEGACY_PURPOSE: &'static str = "LEGACY_SHARE";
    /// Purposes TrueCtrl doesn't offer for new shares: they need settings it doesn't edit, or TrueNAS Enterprise.
    pub const HIDDEN_PURPOSES: [&'static str; 3] = ["EXTERNAL_SHARE", "VEEAM_REPOSITORY_SHARE", "FCP_SHARE"];

    /// Guest access can be set: always on 25.04, only for the legacy purpose from 25.10 on.
    pub fn guest_available(&self, new_api: bool) -> bool {
        !new_api || self.purpose == Self::LEGACY_PURPOSE
    }

    pub fn to_payload(&self, new_api: bool) -> Value {
        let mut o = Map::new();
        o.insert("name".into(), json!(self.name.trim()));
        o.insert("path".into(), json!(self.path.trim()));
        o.insert("purpose".into(), json!(self.purpose));
        o.insert("comment".into(), json!(self.comment));
        o.insert("enabled".into(), json!(self.enabled));
        o.insert("browsable".into(), json!(self.browsable));
        if new_api {
            o.insert("readonly".into(), json!(self.readonly));
            o.insert("access_based_share_enumeration".into(), json!(self.abe));
            // TrueNAS needs `options` whenever `purpose` is sent. Keep the share's own options when the
            // purpose stays the same; a new purpose starts from its defaults.
            let mut opts = match (&self.options, &self.original_purpose) {
                (Some(op), Some(orig)) if *orig == self.purpose => op.clone(),
                _ => Map::new(),
            };
            opts.remove("purpose");
            if self.purpose == Self::LEGACY_PURPOSE {
                opts.insert("guestok".into(), json!(self.guest_ok));
            } else {
                opts.remove("guestok");
            }
            o.insert("options".into(), Value::Object(opts));
        } else {
            o.insert("ro".into(), json!(self.readonly));
            o.insert("abe".into(), json!(self.abe));
            o.insert("guestok".into(), json!(self.guest_ok));
        }
        Value::Object(o)
    }

    /// A share name TrueNAS accepts: up to 80 characters, none of `\ / [ ] : | < > + = ; , * ? " %`.
    pub fn name_valid(name: &str) -> bool {
        let n = name.trim();
        const ILLEGAL: &str = "\\/[]:|<>+=;,*?\"%";
        !n.is_empty() && n.chars().count() <= 80 && !n.chars().any(|c| ILLEGAL.contains(c) || c.is_control()) && !["global", "printers", "homes"].contains(&n.to_lowercase().as_str())
    }

    pub fn from(o: &Value) -> SmbForm {
        let opts = o.g("options").as_object().cloned();
        let purpose = o.g("purpose").s().unwrap_or(Self::DEFAULT_PURPOSE).to_string();
        SmbForm {
            name: o.g("name").st(),
            path: o.g("path").st(),
            purpose: purpose.clone(),
            comment: o.g("comment").st(),
            enabled: o.g("enabled").b().unwrap_or(true),
            readonly: o.g("readonly").b().or_else(|| o.g("ro").b()).unwrap_or(false),
            browsable: o.g("browsable").b().unwrap_or(true),
            abe: o.g("access_based_share_enumeration").b().or_else(|| o.g("abe").b()).unwrap_or(false),
            guest_ok: opts.as_ref().and_then(|m| m.get("guestok")).and_then(|v| v.as_bool()).or_else(|| o.g("guestok").b()).unwrap_or(false),
            options: opts,
            original_purpose: Some(purpose),
        }
    }
}

/// What the NFS share editor edits. The same fields on 25.04 and 25.10.
#[derive(Clone, Debug, PartialEq)]
pub struct NfsForm {
    pub path: String,
    pub comment: String,
    /// One network (CIDR) per line. Empty: every network.
    pub networks: String,
    /// One host or IP per line. Empty: every host.
    pub hosts: String,
    pub readonly: bool,
    pub enabled: bool,
    pub maproot_user: String,
    pub maproot_group: String,
    pub mapall_user: String,
    pub mapall_group: String,
    /// SYS, KRB5, KRB5I, KRB5P. Empty: TrueNAS's default.
    pub security: Vec<String>,
}

impl Default for NfsForm {
    fn default() -> Self {
        NfsForm {
            path: String::new(),
            comment: String::new(),
            networks: String::new(),
            hosts: String::new(),
            readonly: false,
            enabled: true,
            maproot_user: String::new(),
            maproot_group: String::new(),
            mapall_user: String::new(),
            mapall_group: String::new(),
            security: vec![],
        }
    }
}

fn split_list(text: &str) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for p in text.split(['\n', ',', ' ']).map(str::trim).filter(|s| !s.is_empty()) {
        if !out.iter().any(|x| x == p) {
            out.push(p.to_string());
        }
    }
    out
}

fn or_null(s: &str) -> Value {
    let t = s.trim();
    if t.is_empty() { Value::Null } else { json!(t) }
}

impl NfsForm {
    pub const SECURITY: [&'static str; 4] = ["SYS", "KRB5", "KRB5I", "KRB5P"];
    pub const MAX_ENTRIES: usize = 42;

    pub fn network_list(&self) -> Vec<String> {
        split_list(&self.networks)
    }
    pub fn host_list(&self) -> Vec<String> {
        split_list(&self.hosts)
    }

    /// Map root and map all can't both be set.
    pub fn mapping_conflict(&self) -> bool {
        (!self.maproot_user.trim().is_empty() || !self.maproot_group.trim().is_empty()) && (!self.mapall_user.trim().is_empty() || !self.mapall_group.trim().is_empty())
    }

    pub fn to_payload(&self) -> Value {
        json!({
            "path": self.path.trim(),
            "comment": self.comment,
            "networks": self.network_list(),
            "hosts": self.host_list(),
            "ro": self.readonly,
            "enabled": self.enabled,
            "maproot_user": or_null(&self.maproot_user),
            "maproot_group": or_null(&self.maproot_group),
            "mapall_user": or_null(&self.mapall_user),
            "mapall_group": or_null(&self.mapall_group),
            "security": Self::SECURITY.iter().filter(|s| self.security.iter().any(|x| x == *s)).collect::<Vec<_>>(),
        })
    }

    pub fn from(o: &Value) -> NfsForm {
        let lines = |k: &str| o.g(k).arr().iter().filter_map(|v| v.s()).collect::<Vec<_>>().join("\n");
        NfsForm {
            path: o.g("path").s().map(str::to_string).or_else(|| o.g("paths").arr().first().and_then(|p| p.s()).map(str::to_string)).unwrap_or_default(),
            comment: o.g("comment").st(),
            networks: lines("networks"),
            hosts: lines("hosts"),
            readonly: o.g("ro").b().or_else(|| o.g("readonly").b()).unwrap_or(false),
            enabled: o.g("enabled").b().unwrap_or(true),
            maproot_user: o.g("maproot_user").st(),
            maproot_group: o.g("maproot_group").st(),
            mapall_user: o.g("mapall_user").st(),
            mapall_group: o.g("mapall_group").st(),
            security: o.g("security").arr().iter().filter_map(|v| v.s().map(str::to_string)).collect(),
        }
    }
}

/// A dataset's path for a share: its mountpoint, or /mnt/<id> when TrueNAS didn't report one.
pub fn share_path(d: &crate::api::protection::DatasetLite) -> String {
    d.mountpoint.clone().filter(|m| m.starts_with("/mnt/")).unwrap_or_else(|| format!("/mnt/{}", d.id))
}

/// Datasets a share can point at: unlocked filesystems, without TrueNAS's own hidden ones (.system, ix-apps).
pub fn shareable(all: Vec<crate::api::protection::DatasetLite>) -> Vec<crate::api::protection::DatasetLite> {
    let mut v: Vec<_> = all
        .into_iter()
        .filter(|d| !d.is_zvol() && !d.locked)
        .filter(|d| !d.id.split('/').skip(1).any(|p| p.starts_with('.') || p == "ix-apps" || p == "ix-applications"))
        .collect();
    v.sort_by(|a, b| a.id.cmp(&b.id));
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn smb_payload_shapes() {
        let raw = json!({"id": 1, "name": "media", "path": "/mnt/tank/media", "purpose": "LEGACY_SHARE", "readonly": true,
            "options": {"guestok": true, "purpose": "LEGACY_SHARE", "hostsallow": ["10.0.0.0/8"]}});
        let f = SmbForm::from(&raw);
        assert!(f.guest_ok && f.readonly);
        let p = f.to_payload(true);
        assert_eq!(p["options"]["hostsallow"], json!(["10.0.0.0/8"]));
        assert!(p["options"].get("purpose").is_none());
        assert_eq!(p["readonly"], json!(true));
        let mut g = f.clone();
        g.purpose = "DEFAULT_SHARE".into();
        let p = g.to_payload(true);
        assert_eq!(p["options"], json!({}));
        let p = f.to_payload(false);
        assert_eq!(p["ro"], json!(true));
        assert_eq!(p["guestok"], json!(true));
        assert!(p.get("options").is_none());
        assert!(!SmbForm::default().guest_available(true));
        assert!(SmbForm::default().guest_available(false));
    }

    #[test]
    fn names_and_lists() {
        assert!(SmbForm::name_valid("media"));
        assert!(!SmbForm::name_valid("Homes"));
        assert!(!SmbForm::name_valid("a/b"));
        assert!(!SmbForm::name_valid(&"x".repeat(81)));
        let f = NfsForm { networks: "10.0.0.0/24, 10.0.0.0/24\n192.168.0.0/24".into(), maproot_user: "root".into(), mapall_group: "g".into(), security: vec!["KRB5".into(), "SYS".into()], ..Default::default() };
        assert_eq!(f.network_list(), vec!["10.0.0.0/24", "192.168.0.0/24"]);
        assert!(f.mapping_conflict());
        let p = f.to_payload();
        assert_eq!(p["security"], json!(["SYS", "KRB5"]));
        assert_eq!(p["mapall_user"], Value::Null);
    }

    #[test]
    fn sessions() {
        let a = sessions_of(&json!([{"username": "alex", "remote_machine": "laptop"}]));
        assert_eq!(a[0].machine, "laptop");
        let b = sessions_of(&json!({"1": {"uid": 1000, "remote_address": "10.0.0.2"}}));
        assert_eq!(b[0].user, "1000");
        assert_eq!(b[0].machine, "10.0.0.2");
    }
}
