// SPDX-License-Identifier: GPL-3.0-only
//! The Storage area's state for the active server (StorageRepository.kt and DatasetRepository.kt):
//! pools and disks in one store, datasets in another. Each starts from its offline copy (sealed,
//! read on Tokio), is refreshed by whichever screen is on screen, and tells the screens watching it
//! after every change. Scrub and resilver progress comes in live through the scan event while a
//! Storage screen is on screen.

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use adw::prelude::*;

use crate::api::storage::datasets::{self, DatasetInfo, DatasetsCache};
use crate::api::storage::{self, StorageCache, StorageSnapshot};
use crate::api::{RpcEvent, TnError};
use crate::data::{cache, session};
use crate::rt;

/// One store's state.
#[derive(Clone, Default)]
pub struct Slot<T: Clone + Default> {
    pub server_id: String,
    pub data: T,
    /// When `data` was read (Unix seconds); 0 when nothing was read yet.
    pub updated_at: i64,
    pub error: Option<TnError>,
    pub loading: bool,
}

type Watchers = RefCell<Vec<(gtk::glib::WeakRef<gtk::Widget>, std::rc::Weak<dyn Fn()>)>>;

thread_local! {
    static STORAGE: RefCell<Slot<StorageSnapshot>> = RefCell::new(Slot::default());
    static DATASETS: RefCell<Slot<Vec<DatasetInfo>>> = RefCell::new(Slot::default());
    static STORAGE_WATCHERS: Watchers = const { RefCell::new(Vec::new()) };
    static DATASET_WATCHERS: Watchers = const { RefCell::new(Vec::new()) };
}

fn notify(list: &'static std::thread::LocalKey<Watchers>) {
    let fs: Vec<Rc<dyn Fn()>> = list.with(|w| {
        let mut w = w.borrow_mut();
        w.retain(|(r, f)| r.upgrade().is_some() && f.strong_count() > 0);
        w.iter().filter_map(|(_, f)| f.upgrade()).collect()
    });
    for f in fs {
        f();
    }
}

fn add_watcher(list: &'static std::thread::LocalKey<Watchers>, owner: &impl IsA<gtk::Widget>, f: impl Fn() + 'static) {
    let weak = owner.upcast_ref::<gtk::Widget>().downgrade();
    list.with(|w| w.borrow_mut().push((weak, crate::ui::release::tie(owner, Rc::new(f)))));
}

fn active_id() -> String {
    session::active().map(|s| s.id).unwrap_or_default()
}

/// Reads an offline copy on Tokio (the key may come from the keyring).
async fn read_cache<T: serde::de::DeserializeOwned + Send + 'static>(kind: &'static str, id: String) -> Option<T> {
    rt::run(async move { tokio::task::spawn_blocking(move || cache::read_json::<T>(kind, &id)).await.ok().flatten() }).await
}

fn write_cache<T: serde::Serialize + Send + 'static>(kind: &'static str, id: String, value: T) {
    rt::rt().spawn(async move {
        let _ = tokio::task::spawn_blocking(move || cache::write_json(kind, &id, &value)).await;
    });
}

// ---------------------------------------------------------------- pools and disks

/// Pools and disks for the active server (switching to another server starts from its offline copy).
pub fn storage() -> Slot<StorageSnapshot> {
    switch_storage();
    STORAGE.with(|s| s.borrow().clone())
}

/// Calls `f` after every change of the pools and disks while `owner` is alive.
pub fn watch_storage(owner: &impl IsA<gtk::Widget>, f: impl Fn() + 'static) {
    add_watcher(&STORAGE_WATCHERS, owner, f);
}

fn switch_storage() {
    let id = active_id();
    if STORAGE.with(|s| s.borrow().server_id == id) {
        return;
    }
    STORAGE.with(|s| s.replace(Slot { server_id: id.clone(), ..Default::default() }));
    if id.is_empty() {
        return;
    }
    rt::spawn_local(async move {
        let cached: Option<StorageCache> = read_cache("storage", id.clone()).await;
        let Some(c) = cached else { return };
        let applied = STORAGE.with(|s| {
            let mut s = s.borrow_mut();
            if s.server_id == id && s.updated_at == 0 {
                s.data = c.snapshot;
                s.updated_at = c.updated_at;
                true
            } else {
                false
            }
        });
        if applied {
            notify(&STORAGE_WATCHERS);
        }
    });
}

/// Reads pools and disks again. Resolves to false when it failed (the error is in the state).
pub async fn refresh_storage() -> bool {
    switch_storage();
    let id = active_id();
    if id.is_empty() {
        return false;
    }
    // One refresh at a time: a second caller waits for the running one.
    if STORAGE.with(|s| s.borrow().loading) {
        while STORAGE.with(|s| s.borrow().loading) {
            gtk::glib::timeout_future(std::time::Duration::from_millis(150)).await;
        }
        return STORAGE.with(|s| s.borrow().error.is_none());
    }
    let (Some(caps), Ok(conn)) = (session::caps(), session::require()) else {
        let err = session::access().error;
        STORAGE.with(|s| s.borrow_mut().error = err);
        notify(&STORAGE_WATCHERS);
        return false;
    };
    STORAGE.with(|s| s.borrow_mut().loading = true);
    notify(&STORAGE_WATCHERS);
    let r = rt::run(async move { storage::read(&conn, &caps).await }).await;
    let ok = r.is_ok();
    let still = STORAGE.with(|s| {
        let mut s = s.borrow_mut();
        s.loading = false;
        if s.server_id != id {
            return false;
        }
        match r {
            Ok(snapshot) => {
                s.data = snapshot;
                s.updated_at = crate::fmt::now();
                s.error = None;
                write_cache("storage", id.clone(), StorageCache { updated_at: s.updated_at, snapshot: s.data.clone() });
            }
            Err(e) => s.error = Some(e),
        }
        true
    });
    notify(&STORAGE_WATCHERS);
    still && ok
}

/// Refreshes in the background (after a change).
pub fn refresh_storage_soon() {
    rt::spawn_local(async {
        refresh_storage().await;
    });
}

fn apply_scan(server_id: &str, ev: &RpcEvent) {
    let Some((name, scan)) = storage::scan_update(&ev.fields) else { return };
    let changed = STORAGE.with(|s| {
        let mut s = s.borrow_mut();
        if s.server_id != server_id {
            return false;
        }
        let mut changed = false;
        for p in s.data.pools.iter_mut().filter(|p| p.info.name == name) {
            if p.info.scan.as_ref() != Some(&scan) {
                p.info.scan = Some(scan.clone());
                changed = true;
            }
        }
        changed
    });
    if changed {
        notify(&STORAGE_WATCHERS);
    }
}

/// Follows scrub and resilver progress while `owner` is on screen. The event is `zfs.pool.scan`
/// before TrueNAS 26 and `pool.scan` from 26 on.
pub fn follow_scans(owner: &impl IsA<gtk::Widget>) {
    let owner = owner.upcast_ref::<gtk::Widget>().clone();
    let holder: Rc<RefCell<Option<rt::TaskGuard>>> = Rc::new(RefCell::new(None));
    let start = {
        let weak: Weak<RefCell<Option<rt::TaskGuard>>> = Rc::downgrade(&holder);
        let w = owner.downgrade();
        move || {
            let (Some(holder), Some(w)) = (weak.upgrade(), w.upgrade()) else { return };
            holder.replace(None);
            if !w.is_mapped() {
                return;
            }
            let (Some(conn), Some(caps)) = (session::conn(), session::caps()) else { return };
            let event = caps.scan_event().to_string();
            let server_id = conn.server().id.clone();
            let guard = rt::forward(move || conn.subscribe(&event), move |ev: RpcEvent| apply_scan(&server_id, &ev));
            holder.replace(Some(guard));
        }
    };
    let start = Rc::new(start);
    {
        let s = start.clone();
        owner.connect_map(move |_| s());
    }
    {
        let weak = Rc::downgrade(&holder);
        owner.connect_unmap(move |_| {
            if let Some(h) = weak.upgrade() {
                h.replace(None);
            }
        });
    }
    {
        let s = start.clone();
        session::watch_active(&owner, move || s());
    }
    {
        let s = start.clone();
        session::on_connected(&owner, move || s());
    }
    start();
    // The subscription lives (at most) as long as the screen.
    unsafe { owner.set_data("storage-scan-follow", holder) };
}

// ---------------------------------------------------------------- datasets

/// Datasets and zvols for the active server.
pub fn datasets() -> Slot<Vec<DatasetInfo>> {
    switch_datasets();
    DATASETS.with(|s| s.borrow().clone())
}

pub fn watch_datasets(owner: &impl IsA<gtk::Widget>, f: impl Fn() + 'static) {
    add_watcher(&DATASET_WATCHERS, owner, f);
}

fn switch_datasets() {
    let id = active_id();
    if DATASETS.with(|s| s.borrow().server_id == id) {
        return;
    }
    DATASETS.with(|s| s.replace(Slot { server_id: id.clone(), ..Default::default() }));
    if id.is_empty() {
        return;
    }
    rt::spawn_local(async move {
        let cached: Option<DatasetsCache> = read_cache("datasets", id.clone()).await;
        let Some(c) = cached else { return };
        let applied = DATASETS.with(|s| {
            let mut s = s.borrow_mut();
            if s.server_id == id && s.updated_at == 0 {
                s.data = c.datasets;
                s.updated_at = c.updated_at;
                true
            } else {
                false
            }
        });
        if applied {
            notify(&DATASET_WATCHERS);
        }
    });
}

/// Reads the datasets again. Resolves to false when it failed (the error is in the state).
pub async fn refresh_datasets() -> bool {
    switch_datasets();
    let id = active_id();
    if id.is_empty() {
        return false;
    }
    if DATASETS.with(|s| s.borrow().loading) {
        while DATASETS.with(|s| s.borrow().loading) {
            gtk::glib::timeout_future(std::time::Duration::from_millis(150)).await;
        }
        return DATASETS.with(|s| s.borrow().error.is_none());
    }
    let caps = session::caps();
    let conn = session::require();
    let (Some(_), Ok(conn)) = (caps.filter(|c| c.has("pool.dataset.query")), conn) else {
        let err = session::access().error;
        DATASETS.with(|s| s.borrow_mut().error = err);
        notify(&DATASET_WATCHERS);
        return false;
    };
    DATASETS.with(|s| s.borrow_mut().loading = true);
    notify(&DATASET_WATCHERS);
    let r = rt::run(async move { datasets::read(&conn).await }).await;
    let ok = r.is_ok();
    let still = DATASETS.with(|s| {
        let mut s = s.borrow_mut();
        s.loading = false;
        if s.server_id != id {
            return false;
        }
        match r {
            Ok(list) => {
                s.data = list;
                s.updated_at = crate::fmt::now();
                s.error = None;
                write_cache("datasets", id.clone(), DatasetsCache { updated_at: s.updated_at, datasets: s.data.clone() });
            }
            Err(e) => s.error = Some(e),
        }
        true
    });
    notify(&DATASET_WATCHERS);
    still && ok
}

pub fn refresh_datasets_soon() {
    rt::spawn_local(async {
        refresh_datasets().await;
    });
}
