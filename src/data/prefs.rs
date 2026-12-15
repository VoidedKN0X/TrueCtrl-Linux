// SPDX-License-Identifier: GPL-3.0-only
//! The app's settings (AppSettings.kt, NotifySettings.kt): a JSON file
//! in ~/.config/truectrl. Nothing secret: logins live in servers.rs, the lock's keys in lock.rs.

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// Notification events (NotifyEvent names), in the order the Notifications screen lists them.
pub const EVENTS: [&str; 9] = ["NEW_ALERT", "POOL_UNHEALTHY", "POOL_FULL", "SMART", "SCRUB_ERRORS", "TASK_FAILED", "APP_CRASHED", "UPDATES", "UNREACHABLE"];
/// Minutes between background checks.
pub const INTERVALS: [u32; 4] = [15, 30, 60, 120];
/// Disk-health check intervals in minutes: from 15 minutes to once a day.
pub const DISK_INTERVALS: [u32; 7] = [15, 30, 60, 120, 360, 720, 1440];

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Prefs {
    /// "system", "light", "dark" or "black".
    pub theme: String,
    /// "Colour from wallpaper" (on by default since Ctrl Island): the tones come from the phone's accent
    /// colour instead of TrueCtrl's pink. A new key, so the old switch (off by default before) doesn't
    /// carry over.
    pub wallpaper_colour: bool,
    /// "Reduce transparency": a solid tab bar instead of a see-through one.
    pub reduce_transparency: bool,
    /// Pool usage (percent) from which a pool is flagged in the attention list.
    pub pool_warn_percent: u32,
    /// A replication, cloud sync or rsync task whose last success is older than this is flagged.
    pub backup_max_age_days: u32,
    /// "Hide in screenshots" (Android FLAG_SECURE). Kept for the settings file; Phosh can't hide windows.
    pub hide_screenshots: bool,
    /// "Hide in recent apps". Kept for the settings file; Phosh can't hide windows.
    pub hide_recents: bool,
    /// The server that's open.
    pub active_server: String,
    /// App lock: "IMMEDIATELY", "MINUTE_1", "MINUTES_5", "MINUTES_15", "HOUR_1" or "RESTART".
    pub lock_timeout: String,
    /// Background checks are on.
    pub notify_polling: bool,
    /// "Run in the background": the app keeps running after its window closes and starts at login
    /// while notifications are on. Off: nothing runs while it's closed.
    pub run_in_background: bool,
    /// Minutes between background checks: 15, 30, 60 or 120.
    pub notify_interval: u32,
    /// TrueNAS alerts pushed through ntfy.
    pub notify_push: bool,
    /// NotifyEvent names that are switched off.
    pub notify_disabled: BTreeSet<String>,
    /// The least serious TrueNAS alert level that's notified: INFO, NOTICE, WARNING, ERROR, CRITICAL,
    /// ALERT or EMERGENCY.
    pub notify_min_level: String,
    /// Your ntfy server for push, e.g. https://ntfy.example.com.
    pub push_server: String,
    /// The topic TrueCtrl listens on ("up" + random letters, as ntfy's UnifiedPush topics).
    pub push_topic: String,
    /// The separate disk-health check (pools, disks, SMART, disk alerts). Off until turned on.
    pub disk_health: bool,
    pub disk_health_minutes: u32,
    /// Also post new disk-health warnings to a topic on the user's ntfy server.
    pub ntfy_post: bool,
    pub ntfy_server: String,
    pub ntfy_topic: String,
    /// SHA-256 of the ntfy server's self-signed certificate, once trusted.
    pub ntfy_cert_pin: String,
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            theme: "system".into(),
            wallpaper_colour: true,
            reduce_transparency: false,
            pool_warn_percent: 80,
            backup_max_age_days: 7,
            hide_screenshots: false,
            hide_recents: false,
            active_server: String::new(),
            lock_timeout: "IMMEDIATELY".into(),
            notify_polling: false,
            run_in_background: true,
            notify_interval: 15,
            notify_push: false,
            notify_disabled: BTreeSet::new(),
            notify_min_level: "WARNING".into(),
            push_server: String::new(),
            push_topic: String::new(),
            disk_health: false,
            disk_health_minutes: 60,
            ntfy_post: false,
            ntfy_server: String::new(),
            ntfy_topic: String::new(),
            ntfy_cert_pin: String::new(),
        }
    }
}

impl Prefs {
    /// Seconds away before the app lock asks again; None = only after a restart.
    pub fn lock_timeout_secs(&self) -> Option<i64> {
        match self.lock_timeout.as_str() {
            "MINUTE_1" => Some(60),
            "MINUTES_5" => Some(300),
            "MINUTES_15" => Some(900),
            "HOUR_1" => Some(3600),
            "RESTART" => None,
            _ => Some(0),
        }
    }
    /// The push address TrueNAS posts to: <server>/<topic> (its Slack alert type posts JSON there).
    pub fn push_endpoint(&self) -> Option<String> {
        if self.push_server.is_empty() || self.push_topic.is_empty() {
            return None;
        }
        Some(format!("{}/{}", self.push_server.trim_end_matches('/'), self.push_topic))
    }
    pub fn event_on(&self, e: &str) -> bool {
        !self.notify_disabled.contains(e)
    }
    /// Background work signs in to TrueNAS (also while the app is locked).
    pub fn needs_background_sign_in(&self) -> bool {
        self.notify_polling || self.notify_push || self.disk_health
    }
    /// Notifications of any kind are on (TrueCtrl keeps running in the background).
    pub fn notifications_in_use(&self) -> bool {
        self.needs_background_sign_in()
    }
    fn clamp(mut self) -> Self {
        self.pool_warn_percent = self.pool_warn_percent.clamp(50, 99);
        self.backup_max_age_days = self.backup_max_age_days.clamp(1, 90);
        if !INTERVALS.contains(&self.notify_interval) {
            self.notify_interval = 15;
        }
        if !DISK_INTERVALS.contains(&self.disk_health_minutes) {
            self.disk_health_minutes = 60;
        }
        self
    }
}

pub fn dir() -> PathBuf {
    gtk::glib::user_config_dir().join("truectrl")
}

/// Offline copies and the background checks' notes (Android's noBackupFilesDir).
pub fn data_dir() -> PathBuf {
    gtk::glib::user_data_dir().join("truectrl")
}

fn path() -> PathBuf {
    dir().join("settings.json")
}

thread_local! {
    static CACHE: RefCell<Option<Prefs>> = const { RefCell::new(None) };
    static WATCHERS: RefCell<Vec<(gtk::glib::WeakRef<gtk::Widget>, std::rc::Weak<dyn Fn(&Prefs)>)>> = const { RefCell::new(Vec::new()) };
}

/// The settings (cached per thread; any thread may call it).
pub fn load() -> Prefs {
    if let Some(p) = CACHE.try_with(|c| c.borrow().clone()).ok().flatten() {
        return p;
    }
    let p: Prefs = std::fs::read(path()).ok().and_then(|b| serde_json::from_slice::<Prefs>(&b).ok()).unwrap_or_default().clamp();
    let _ = CACHE.try_with(|c| c.replace(Some(p.clone())));
    p
}

/// Reads the file again (the background process and the window share it).
pub fn reload() -> Prefs {
    let _ = CACHE.try_with(|c| c.replace(None));
    load()
}

/// Reads the file directly, without any cache (Tokio threads).
pub fn read() -> Prefs {
    std::fs::read(path()).ok().and_then(|b| serde_json::from_slice::<Prefs>(&b).ok()).unwrap_or_default().clamp()
}

pub fn save(p: &Prefs) {
    let path = path();
    if let Some(d) = path.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    if let Ok(j) = serde_json::to_vec_pretty(p) {
        let tmp = path.with_extension("json.tmp");
        if std::fs::write(&tmp, j).is_ok() {
            let _ = std::fs::set_permissions(&tmp, <std::fs::Permissions as std::os::unix::fs::PermissionsExt>::from_mode(0o600));
            let _ = std::fs::rename(&tmp, &path);
        }
    }
    let _ = CACHE.try_with(|c| c.replace(Some(p.clone())));
    let list: Vec<_> = WATCHERS
        .try_with(|w| {
            let mut w = w.borrow_mut();
            w.retain(|(r, f)| r.upgrade().is_some() && f.strong_count() > 0);
            w.iter().filter_map(|(_, f)| f.upgrade()).collect()
        })
        .unwrap_or_default();
    for f in list {
        f(p);
    }
}

/// Changes the settings with `f` and saves them.
pub fn update(f: impl FnOnce(&mut Prefs)) -> Prefs {
    let mut p = load();
    f(&mut p);
    save(&p);
    p
}

/// Calls `f` after every change while `owner` is alive.
pub fn watch(owner: &impl gtk::prelude::IsA<gtk::Widget>, f: impl Fn(&Prefs) + 'static) {
    use gtk::prelude::*;
    let weak = owner.upcast_ref::<gtk::Widget>().downgrade();
    WATCHERS.with(|w| w.borrow_mut().push((weak, crate::ui::release::tie(owner, std::rc::Rc::new(f)))));
}
