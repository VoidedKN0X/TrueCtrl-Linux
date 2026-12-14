// SPDX-License-Identifier: GPL-3.0-only
//! Datasets and zvols (Datasets.kt): the tree, and creating, editing, locking, unlocking and
//! deleting them.

use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{kbool, klong, kstr};
use crate::api::{Connection, J, TnError, jobs};

/// A dataset or zvol from pool.dataset.query. Sizes are bytes; 0 quota means none.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct DatasetInfo {
    pub id: String,
    /// FILESYSTEM or VOLUME.
    pub kind: String,
    pub pool: String,
    pub used: Option<i64>,
    pub available: Option<i64>,
    pub quota: i64,
    #[allow(dead_code)]
    pub refquota: i64,
    pub reservation: i64,
    pub compression: Option<String>,
    pub compress_ratio: Option<String>,
    pub recordsize: Option<String>,
    pub volsize: Option<i64>,
    pub mountpoint: Option<String>,
    pub comments: String,
    pub encrypted: bool,
    pub encryption_root: Option<String>,
    pub locked: bool,
    /// PASSPHRASE or HEX.
    pub key_format: Option<String>,
    pub readonly: bool,
}

/// A size property: `parsed`, else `rawvalue` as a number, else the value itself.
fn bytes(j: &Value) -> Option<i64> {
    klong(j.g("parsed")).or_else(|| j.g("rawvalue").s().and_then(|s| s.trim().parse().ok())).or_else(|| klong(j))
}

/// A text property: its `value`, else the value itself.
fn text(j: &Value) -> Option<String> {
    kstr(j.g("value")).or_else(|| kstr(j))
}

impl DatasetInfo {
    pub fn from(j: &Value) -> Option<DatasetInfo> {
        j.as_object()?;
        let id = kstr(j.g("id")).or_else(|| kstr(j.g("name")))?;
        Some(DatasetInfo {
            kind: kstr(j.g("type")).unwrap_or_else(|| "FILESYSTEM".into()),
            pool: kstr(j.g("pool")).unwrap_or_else(|| id.split('/').next().unwrap_or("").to_string()),
            used: bytes(j.g("used")),
            available: bytes(j.g("available")),
            quota: bytes(j.g("quota")).unwrap_or(0),
            refquota: bytes(j.g("refquota")).unwrap_or(0),
            reservation: bytes(j.g("reservation")).unwrap_or(0),
            compression: text(j.g("compression")),
            compress_ratio: text(j.g("compressratio")),
            recordsize: text(j.g("recordsize")),
            volsize: bytes(j.g("volsize")),
            mountpoint: kstr(j.g("mountpoint")),
            comments: text(j.g("comments")).unwrap_or_default(),
            encrypted: kbool(j.g("encrypted")).unwrap_or(false),
            encryption_root: kstr(j.g("encryption_root")),
            locked: kbool(j.g("locked")).unwrap_or(false),
            key_format: text(j.g("key_format")),
            readonly: text(j.g("readonly")).is_some_and(|r| r.eq_ignore_ascii_case("ON")),
            id,
        })
    }
    /// The last path segment ("media" for "tank/media").
    pub fn name(&self) -> &str {
        self.id.rsplit('/').next().unwrap_or(&self.id)
    }
    pub fn depth(&self) -> usize {
        self.id.matches('/').count()
    }
    pub fn parent(&self) -> Option<&str> {
        self.id.rsplit_once('/').map(|(p, _)| p).filter(|p| !p.trim().is_empty())
    }
    pub fn is_zvol(&self) -> bool {
        self.kind == "VOLUME"
    }
    pub fn is_root(&self) -> bool {
        !self.id.contains('/')
    }
    /// This dataset is where encryption is set (so it can be locked or unlocked on its own).
    pub fn is_encryption_root(&self) -> bool {
        self.encrypted && self.encryption_root.as_deref().is_none_or(|r| r == self.id)
    }
}

/// What deleting a dataset would take with it, shown before asking for the typed confirmation.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DeletePreview {
    pub children: Vec<String>,
    pub snapshots: Option<i64>,
    /// Shares, tasks and apps using the dataset ("SMB share: media").
    pub attachments: Vec<String>,
    /// Processes with files open on it.
    pub processes: Vec<String>,
}

/// Presets for a new dataset, as in the TrueNAS web UI.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DatasetPreset {
    Generic,
    Smb,
    Nfs,
    Multiprotocol,
    Apps,
}

impl DatasetPreset {
    pub const ALL: [DatasetPreset; 5] = [DatasetPreset::Generic, DatasetPreset::Smb, DatasetPreset::Nfs, DatasetPreset::Multiprotocol, DatasetPreset::Apps];
    /// TrueNAS's `share_type`.
    pub fn share_type(self) -> &'static str {
        match self {
            DatasetPreset::Generic => "GENERIC",
            DatasetPreset::Smb => "SMB",
            DatasetPreset::Nfs => "NFS",
            DatasetPreset::Multiprotocol => "MULTIPROTOCOL",
            DatasetPreset::Apps => "APPS",
        }
    }
}

/// The offline copy: when it was read (Unix seconds) and what.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct DatasetsCache {
    pub updated_at: i64,
    pub datasets: Vec<DatasetInfo>,
}

/// Every dataset and zvol, sorted by path.
pub async fn read(c: &Connection) -> Result<Vec<DatasetInfo>, TnError> {
    let r = c.call("pool.dataset.query", json!([[], {"extra": {"flat": true, "retrieve_children": false}}])).await?;
    let mut list: Vec<DatasetInfo> = r.arr().iter().filter_map(DatasetInfo::from).collect();
    list.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(list)
}

/// Creates a dataset (or a zvol of `volsize` bytes). Names are full paths like "tank/media".
pub async fn create(c: &Connection, path: &str, preset: DatasetPreset, comments: &str, volsize: Option<i64>) -> Result<(), TnError> {
    let mut body = json!({"name": path});
    match volsize {
        Some(v) => {
            body["type"] = json!("VOLUME");
            body["volsize"] = json!(v);
        }
        None => {
            body["type"] = json!("FILESYSTEM");
            body["share_type"] = json!(preset.share_type());
        }
    }
    if !comments.trim().is_empty() {
        body["comments"] = json!(comments);
    }
    c.call("pool.dataset.create", json!([body])).await.map(|_| ())
}

/// Sets the quota (bytes, 0 = none; TrueNAS needs at least 1 GiB otherwise) and the comments.
pub async fn update(c: &Connection, id: &str, quota: Option<i64>, comments: Option<String>) -> Result<(), TnError> {
    let mut body = json!({});
    if let Some(q) = quota {
        body["quota"] = json!(q);
    }
    if let Some(cm) = comments {
        body["comments"] = json!(cm);
    }
    c.call("pool.dataset.update", json!([id, body])).await.map(|_| ())
}

/// What deleting `d` would take with it. `all` is the known dataset list (for the children).
pub async fn delete_preview(c: &Connection, d: &DatasetInfo, all: &[DatasetInfo]) -> DeletePreview {
    let prefix = format!("{}/", d.id);
    let children = all.iter().filter(|x| x.id.starts_with(&prefix)).map(|x| x.id.clone()).collect();
    let id = d.id.as_str();
    let (snapshots, attachments, processes) = tokio::join!(
        async { c.call("pool.dataset.snapshot_count", json!([id])).await.ok().and_then(|v| klong(&v)) },
        async {
            c.call("pool.dataset.attachments", json!([id]))
                .await
                .map(|v| {
                    v.arr()
                        .iter()
                        .flat_map(|a| {
                            let kind = kstr(a.g("type")).unwrap_or_default();
                            let items: Vec<String> = a.g("attachments").arr().iter().filter_map(kstr).collect();
                            if items.is_empty() { vec![kind] } else { items.into_iter().map(|i| format!("{kind}: {i}")).collect() }
                        })
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default()
        },
        async {
            c.call("pool.dataset.processes", json!([id]))
                .await
                .map(|v| {
                    v.arr()
                        .iter()
                        .filter_map(|p| {
                            let parts: Vec<String> = [kstr(p.g("service")), kstr(p.g("name")), klong(p.g("pid")).map(|n| format!("({n})"))].into_iter().flatten().collect();
                            let s = parts.join(" ");
                            (!s.trim().is_empty()).then_some(s)
                        })
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default()
        },
    );
    DeletePreview { children, snapshots, attachments, processes }
}

/// Deletes the dataset with all its children and snapshots.
pub async fn delete(c: &Connection, id: &str) -> Result<(), TnError> {
    c.call("pool.dataset.delete", json!([id, {"recursive": true}])).await.map(|_| ())
}

pub async fn lock(c: &Connection, id: &str) -> Result<(), TnError> {
    let job = c.call("pool.dataset.lock", json!([id])).await?;
    jobs::await_result(c, &job, Duration::from_secs(120)).await.map(|_| ())
}

/// Unlocks an encrypted dataset (and its children that share the key) with `passphrase`. The
/// passphrase is only sent; it's never kept, and its bytes are wiped once the request is built.
pub async fn unlock(c: &Connection, id: &str, passphrase: String) -> Result<(), TnError> {
    let mut bytes = passphrase.into_bytes();
    let params = json!([id, {"recursive": true, "datasets": [{"name": id, "passphrase": String::from_utf8_lossy(&bytes)}]}]);
    bytes.fill(0);
    let call = c.call("pool.dataset.unlock", params).await;
    let result = jobs::await_result(c, &call?, Duration::from_secs(120)).await?;
    if let Some(failed) = result.g("failed").as_object().filter(|f| !f.is_empty()) {
        let reason = failed.values().next().and_then(|v| kstr(v.g("error")).or_else(|| kstr(v)));
        return Err(TnError::Call { errname: Some("EINVAL".into()), detail: reason });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dataset() {
        let d = DatasetInfo::from(&json!({
            "id": "tank/media/films", "type": "FILESYSTEM", "pool": "tank",
            "used": {"parsed": 1024, "rawvalue": "1024", "value": "1K"},
            "available": {"rawvalue": "2048", "value": "2K"},
            "quota": {"parsed": null, "rawvalue": "0", "value": null},
            "compression": {"value": "LZ4"}, "compressratio": {"value": "1.32x"},
            "comments": {"value": "Films"}, "encrypted": true, "encryption_root": "tank/media", "locked": false,
            "key_format": {"value": "PASSPHRASE"}, "readonly": {"value": "OFF"}, "mountpoint": "/mnt/tank/media/films"
        }))
        .unwrap();
        assert_eq!(d.name(), "films");
        assert_eq!(d.depth(), 2);
        assert_eq!(d.parent(), Some("tank/media"));
        assert_eq!(d.used, Some(1024));
        assert_eq!(d.available, Some(2048));
        assert_eq!(d.quota, 0);
        assert_eq!(d.compression.as_deref(), Some("LZ4"));
        assert_eq!(d.comments, "Films");
        assert!(!d.is_encryption_root());
        assert!(!d.readonly);
        let root = DatasetInfo::from(&json!({"id": "tank", "encrypted": true, "encryption_root": null})).unwrap();
        assert!(root.is_root() && root.is_encryption_root());
        assert_eq!(root.parent(), None);
        assert_eq!(root.pool, "tank");
    }
}
