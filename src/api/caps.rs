// SPDX-License-Identifier: GPL-3.0-only
//! What the signed-in user can do on this server, and which method names its TrueNAS version uses
//! (Capabilities.kt, TnVersion.kt). This is the compatibility layer: screens ask here instead of
//! hard-coding a version's names, and hide a feature when its method is missing.

use std::collections::HashSet;

/// A TrueNAS version, compared number by number: 25.04 < 25.04.2.6 < 25.10 < 26.0.
/// `label` is what's shown, without the "TrueNAS-" or "v" prefix.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TnVersion {
    pub parts: Vec<u32>,
    pub label: String,
}

impl TnVersion {
    /// The oldest version TrueCtrl supports: the first with the versioned JSON-RPC API it needs.
    pub fn minimum() -> TnVersion {
        TnVersion { parts: vec![25, 4], label: "25.04".into() }
    }

    /// Reads "TrueNAS-25.10.1", "TrueNAS-SCALE-25.04.2", "v25.10.5" or "27.0.0-RC.1".
    pub fn parse(text: &str) -> Option<TnVersion> {
        let t = text.trim();
        if t.is_empty() {
            return None;
        }
        // The first run of digits with at least one dot: (\d+)\.(\d+)(\.(\d+))?(\.(\d+))?
        let b = t.as_bytes();
        let mut i = 0;
        while i < b.len() {
            if b[i].is_ascii_digit() {
                let mut parts = vec![];
                let mut j = i;
                loop {
                    let start = j;
                    while j < b.len() && b[j].is_ascii_digit() {
                        j += 1;
                    }
                    if j == start {
                        break;
                    }
                    parts.push(t[start..j].parse::<u32>().unwrap_or(0));
                    if parts.len() == 4 || j >= b.len() || b[j] != b'.' || j + 1 >= b.len() || !b[j + 1].is_ascii_digit() {
                        break;
                    }
                    j += 1;
                }
                if parts.len() >= 2 {
                    let label = t.trim_start_matches("TrueNAS-SCALE-").trim_start_matches("TrueNAS-").trim_start_matches('v').to_string();
                    return Some(TnVersion { parts, label });
                }
                i = j.max(i + 1);
            } else {
                i += 1;
            }
        }
        None
    }

    pub fn major(&self) -> u32 {
        self.parts.first().copied().unwrap_or(0)
    }

    pub fn at_least(&self, p: &[u32]) -> bool {
        cmp(&self.parts, p) != std::cmp::Ordering::Less
    }
}

fn cmp(a: &[u32], b: &[u32]) -> std::cmp::Ordering {
    for i in 0..a.len().max(b.len()) {
        let d = a.get(i).copied().unwrap_or(0).cmp(&b.get(i).copied().unwrap_or(0));
        if d != std::cmp::Ordering::Equal {
            return d;
        }
    }
    std::cmp::Ordering::Equal
}

impl PartialOrd for TnVersion {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(cmp(&self.parts, &other.parts))
    }
}

impl std::fmt::Display for TnVersion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.label)
    }
}

/// Which update API a server has: 25.04's trains, or the profiles API from 25.10 on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpdateApi {
    Legacy,
    Profiles,
    None,
}

pub const FULL_ADMIN: &str = "FULL_ADMIN";

/// Namespaces whose methods are listed at connect time. core.get_methods returns full method docs,
/// so asking per namespace keeps the download small.
pub const NAMESPACES: &[&str] = &[
    "system", "system.reboot", "pool", "pool.dataset", "pool.scrub", "pool.snapshot", "zfs.snapshot", "pool.snapshottask",
    "disk", "smart.test", "replication", "cloudsync", "rsynctask", "sharing.smb", "sharing.nfs",
    "service", "smb", "app", "catalog", "alert", "alertservice", "update", "interface", "reporting",
    // The System tab's administration screens.
    "vm", "virt.instance", "user", "group", "ups", "audit", "boot.environment", "cronjob", "config",
    "iscsi.global", "iscsi.target", "iscsi.extent", "iscsi.targetextent", "iscsi.portal", "iscsi.initiator",
];

#[derive(Clone, Debug, Default)]
pub struct Capabilities {
    pub version: Option<TnVersion>,
    /// Public methods this user may call, from core.get_methods for the namespaces the app uses.
    pub methods: HashSet<String>,
    /// The user's roles from auth.me, already expanded by TrueNAS (FULL_ADMIN includes every role).
    pub roles: HashSet<String>,
    /// The user's privilege allows the web shell.
    pub web_shell: bool,
}

impl Capabilities {
    pub fn has(&self, method: &str) -> bool {
        self.methods.contains(method)
    }
    pub fn has_role(&self, role: &str) -> bool {
        self.roles.contains(FULL_ADMIN) || self.roles.contains(role)
    }
    pub fn has_all_roles(&self, roles: &[&str]) -> bool {
        roles.iter().all(|r| self.has_role(r))
    }
    pub fn is_full_admin(&self) -> bool {
        self.roles.contains(FULL_ADMIN)
    }
    /// Can't change anything at all: suggest read-only mode.
    pub fn is_read_only(&self) -> bool {
        !self.is_full_admin() && !self.roles.iter().any(|r| r.ends_with("_WRITE") || r.ends_with("_DELETE"))
    }
    /// Nothing to see: the user has no roles.
    pub fn is_empty(&self) -> bool {
        self.roles.is_empty()
    }
    /// `zfs.snapshot` on 25.04, `pool.snapshot` from 25.10 on; None when this user can't see snapshots.
    pub fn snapshot_namespace(&self) -> Option<&'static str> {
        if self.has("pool.snapshot.query") {
            Some("pool.snapshot")
        } else if self.has("zfs.snapshot.query") {
            Some("zfs.snapshot")
        } else {
            None
        }
    }
    /// Scrub and resilver progress event: renamed from `zfs.pool.scan` to `pool.scan` in 26.
    pub fn scan_event(&self) -> &'static str {
        if self.version.as_ref().is_some_and(|v| v.at_least(&[26])) { "pool.scan" } else { "zfs.pool.scan" }
    }
    /// `service.control(verb, service)` from 25.10 on; 25.04 has `service.start/stop/restart`.
    pub fn has_service_control(&self) -> bool {
        self.has("service.control")
    }
    pub fn update_api(&self) -> UpdateApi {
        if self.has("update.status") {
            UpdateApi::Profiles
        } else if self.has("update.check_available") {
            UpdateApi::Legacy
        } else {
            UpdateApi::None
        }
    }
    /// SMART attributes, test results and manual tests: 25.04 only (25.10 removed them from the API).
    pub fn has_smart_api(&self) -> bool {
        self.has("smart.test.query")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        let v = TnVersion::parse("TrueNAS-SCALE-25.04.2").unwrap();
        assert_eq!(v.parts, vec![25, 4, 2]);
        assert_eq!(v.label, "25.04.2");
        assert_eq!(TnVersion::parse("v25.10.5").unwrap().label, "25.10.5");
        assert_eq!(TnVersion::parse("27.0.0-RC.1").unwrap().parts, vec![27, 0, 0]);
        assert!(TnVersion::parse("nothing").is_none());
        assert!(TnVersion::parse("25.04").unwrap() < TnVersion::parse("25.04.2.6").unwrap());
        assert!(TnVersion::parse("25.10").unwrap() < TnVersion::parse("26.0").unwrap());
        assert!(TnVersion::parse("24.10.2").unwrap() < TnVersion::minimum());
        assert!(TnVersion::parse("26.0").unwrap().at_least(&[26]));
    }
}
