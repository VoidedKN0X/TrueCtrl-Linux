// SPDX-License-Identifier: GPL-3.0-only
//! "Settings file" (SettingsBackup.kt, SettingsFile.kt): save TrueCtrl's settings to a file, and read
//! them back from one. An import first shows exactly what it would change and only then, after a
//! confirmation, changes it.
//!
//! In the file: the warning limits, the two "hide" switches, the notification choices and, per
//! server, its name, read-only mode and Proxmox VM number. Never: API keys, passwords, the ntfy topic
//! and access token, the app PIN, trusted certificates and whether plain HTTP was accepted. Also left
//! out on purpose: the app lock and its timeout, and the switches that turn background checks, push and
//! disk health on or off.

use adw::prelude::*;
use serde::{Deserialize, Serialize};

use crate::api::overview::Severity;
use crate::data::servers::{self, Server};
use crate::data::prefs::{self, Prefs};
use crate::i18n::{f, t};
use crate::rt;
use crate::ui::widgets::{self, Group};
use crate::ui::window::Window;

const FORMAT: &str = "truectrl-settings";
const VERSION: i64 = 1;
/// Settings files are tiny; anything bigger isn't one.
const MAX_BYTES: usize = 256 * 1024;
const MAX_NAME: usize = 80;

#[derive(Serialize, Deserialize, Default, Debug, Clone)]
#[serde(default, rename_all = "camelCase")]
struct Backup {
    format: String,
    version: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    app_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    created_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pool_warn_percent: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    backup_max_age_days: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    hide_screenshots: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    hide_recents: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    notify_interval_minutes: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    notify_disabled: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    notify_min_alert_level: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    disk_health_minutes: Option<i64>,
    servers: Vec<BackupServer>,
}

/// A server without anything that lets the app sign in or trust it.
#[derive(Serialize, Deserialize, Default, Debug, Clone)]
#[serde(default, rename_all = "camelCase")]
struct BackupServer {
    name: String,
    url: String,
    username: String,
    read_only: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    proxmox_vm_id: Option<i64>,
}

/// What an import would change for one server that's already on this phone.
#[derive(Debug, Clone, PartialEq)]
struct ServerRestore {
    id: String,
    current_name: String,
    name: Option<String>,
    /// Read-only mode gets turned on. An import never turns it off.
    read_only_on: bool,
    proxmox_vm_id: Option<i64>,
}

/// Everything an import would change, worked out before anything is touched.
#[derive(Debug, Default, Clone, PartialEq)]
struct Plan {
    pool_warn: Option<(u32, u32)>,
    backup_age: Option<(u32, u32)>,
    hide_screenshots_on: bool,
    hide_recents_on: bool,
    interval: Option<(u32, u32)>,
    disabled: Option<std::collections::BTreeSet<String>>,
    min_level: Option<(String, String)>,
    disk_interval: Option<(u32, u32)>,
    servers: Vec<ServerRestore>,
    unknown: Vec<String>,
}

impl Plan {
    fn changes_nothing(&self) -> bool {
        self.pool_warn.is_none() && self.backup_age.is_none() && !self.hide_screenshots_on && !self.hide_recents_on && self.interval.is_none() && self.disabled.is_none() && self.min_level.is_none() && self.disk_interval.is_none() && self.servers.is_empty()
    }
}

#[derive(Debug, PartialEq)]
enum FormatError {
    NotOne,
    Newer,
}

fn export(p: &Prefs, list: &[Server]) -> String {
    let b = Backup {
        format: FORMAT.into(),
        version: VERSION,
        app_version: Some(env!("CARGO_PKG_VERSION").into()),
        created_at: gtk::glib::DateTime::now_utc().ok().and_then(|d| d.format_iso8601().ok()).map(|s| s.to_string()),
        pool_warn_percent: Some(p.pool_warn_percent as i64),
        backup_max_age_days: Some(p.backup_max_age_days as i64),
        hide_screenshots: Some(p.hide_screenshots),
        hide_recents: Some(p.hide_recents),
        notify_interval_minutes: Some(p.notify_interval as i64),
        notify_disabled: Some(p.notify_disabled.iter().cloned().collect()),
        notify_min_alert_level: Some(p.notify_min_level.clone()),
        disk_health_minutes: Some(p.disk_health_minutes as i64),
        servers: list.iter().map(|s| BackupServer { name: s.name.clone(), url: s.url.clone(), username: s.username.clone(), read_only: s.read_only, proxmox_vm_id: s.proxmox_vm_id }).collect(),
    };
    serde_json::to_string_pretty(&b).unwrap_or_default()
}

fn parse(text: &str) -> Result<Backup, FormatError> {
    let b: Backup = serde_json::from_str(text).map_err(|_| FormatError::NotOne)?;
    if b.format != FORMAT {
        return Err(FormatError::NotOne);
    }
    if b.version > VERSION {
        return Err(FormatError::Newer);
    }
    Ok(b)
}

fn same_address(a: &str, b: &str) -> bool {
    a.trim().trim_end_matches('/').eq_ignore_ascii_case(b.trim().trim_end_matches('/'))
}

/// Compares the file with what's set now. Values the app wouldn't accept from its own screens are ignored.
fn plan(b: &Backup, p: &Prefs, list: &[Server]) -> Plan {
    fn changed(new: Option<u32>, old: u32) -> Option<(u32, u32)> {
        new.filter(|n| *n != old).map(|n| (old, n))
    }
    let disabled = b.notify_disabled.as_ref().map(|l| l.iter().filter(|e| prefs::EVENTS.contains(&e.as_str())).cloned().collect::<std::collections::BTreeSet<_>>());
    let level = b.notify_min_alert_level.clone().filter(|l| Severity::parse(l).is_some());
    let mut servers_plan = vec![];
    let mut unknown = vec![];
    for s in &b.servers {
        let Some(m) = list.iter().find(|x| same_address(&x.url, &s.url) && x.username == s.username) else {
            unknown.push(if s.name.trim().is_empty() { s.url.clone() } else { s.name.clone() });
            continue;
        };
        let name: String = s.name.trim().chars().take(MAX_NAME).collect();
        let r = ServerRestore {
            id: m.id.clone(),
            current_name: m.name.clone(),
            name: Some(name).filter(|n| !n.is_empty() && *n != m.name),
            read_only_on: s.read_only && !m.read_only,
            proxmox_vm_id: s.proxmox_vm_id.filter(|v| (100..=999_999_999).contains(v) && Some(*v) != m.proxmox_vm_id),
        };
        if r.name.is_some() || r.read_only_on || r.proxmox_vm_id.is_some() {
            servers_plan.push(r);
        }
    }
    let as_u32 = |v: Option<i64>| v.and_then(|x| u32::try_from(x).ok());
    Plan {
        pool_warn: changed(as_u32(b.pool_warn_percent).filter(|v| (50..=99).contains(v)), p.pool_warn_percent),
        backup_age: changed(as_u32(b.backup_max_age_days).filter(|v| (1..=90).contains(v)), p.backup_max_age_days),
        hide_screenshots_on: b.hide_screenshots == Some(true) && !p.hide_screenshots,
        hide_recents_on: b.hide_recents == Some(true) && !p.hide_recents,
        interval: changed(as_u32(b.notify_interval_minutes).filter(|v| prefs::INTERVALS.contains(v)), p.notify_interval),
        disabled: disabled.filter(|d| *d != p.notify_disabled),
        min_level: level.filter(|l| *l != p.notify_min_level).map(|l| (p.notify_min_level.clone(), l)),
        disk_interval: changed(as_u32(b.disk_health_minutes).filter(|v| prefs::DISK_INTERVALS.contains(v)), p.disk_health_minutes),
        servers: servers_plan,
        unknown,
    }
}

fn level_name(l: &str) -> &'static str {
    match l {
        "CRITICAL" => t("Critical"),
        "INFO" => t("Info"),
        _ => t("Warning"),
    }
}

/// Every change as a line: what it is, the value now and the value after.
fn lines(p: &Plan) -> Vec<String> {
    let mut out = vec![];
    if let Some((a, b)) = p.pool_warn {
        out.push(f("Pool usage warning: {a0}% becomes {a1}%", &[("a0", &a), ("a1", &b)]));
    }
    if let Some((a, b)) = p.backup_age {
        out.push(f("Backup age warning: {a0} becomes {a1}", &[("a0", &a), ("a1", &super::backup_age(b))]));
    }
    if p.hide_screenshots_on {
        out.push(f("{a0}: turned on", &[("a0", &t("Hide in screenshots"))]));
    }
    if p.hide_recents_on {
        out.push(f("{a0}: turned on", &[("a0", &t("Hide in recent apps"))]));
    }
    if let Some((a, b)) = p.interval {
        out.push(f("Background check: every {a0} minutes becomes every {a1} minutes", &[("a0", &a), ("a1", &b)]));
    }
    if let Some((a, b)) = p.disk_interval {
        out.push(f("Disk health check: every {a0} minutes becomes every {a1} minutes", &[("a0", &a), ("a1", &b)]));
    }
    if let Some((a, b)) = &p.min_level {
        out.push(f("Least serious alert that notifies: {a0} becomes {a1}", &[("a0", &level_name(a)), ("a1", &level_name(b))]));
    }
    if let Some(off) = &p.disabled {
        out.push(if off.is_empty() {
            t("Every kind of notification is switched on").to_string()
        } else {
            let names: Vec<&str> = off.iter().map(|e| crate::notify::event_label(e).0).collect();
            f("Notifications switched off: {a0} (all others on)", &[("a0", &names.join(", "))])
        });
    }
    for s in &p.servers {
        if let Some(n) = &s.name {
            out.push(f("Server {a0} is renamed to {a1}", &[("a0", &s.current_name), ("a1", n)]));
        }
        if s.read_only_on {
            out.push(f("Server {a0}: read-only mode is turned on", &[("a0", &s.current_name)]));
        }
        if let Some(v) = s.proxmox_vm_id {
            out.push(f("Server {a0}: Proxmox VM number becomes {a1}", &[("a0", &s.current_name), ("a1", &v)]));
        }
    }
    out
}

/// Applies the plan: only what the file may change, never the address, sign-in, certificate or HTTP choice.
fn apply(p: &Plan) -> anyhow::Result<()> {
    prefs::update(|x| {
        if let Some((_, v)) = p.pool_warn {
            x.pool_warn_percent = v;
        }
        if let Some((_, v)) = p.backup_age {
            x.backup_max_age_days = v;
        }
        x.hide_screenshots |= p.hide_screenshots_on;
        x.hide_recents |= p.hide_recents_on;
        if let Some((_, v)) = p.interval {
            x.notify_interval = v;
        }
        if let Some((_, v)) = p.disk_interval {
            x.disk_health_minutes = v;
        }
        if let Some((_, v)) = &p.min_level {
            x.notify_min_level = v.clone();
        }
        if let Some(d) = &p.disabled {
            x.notify_disabled = d.clone();
        }
    });
    for r in &p.servers {
        servers::update(&r.id, |s| {
            if let Some(n) = &r.name {
                s.name = n.clone();
            }
            s.read_only |= r.read_only_on;
            if r.proxmox_vm_id.is_some() {
                s.proxmox_vm_id = r.proxmox_vm_id;
            }
        })?;
    }
    crate::notify::apply();
    Ok(())
}

/// The "Settings file" group on the Settings screen.
pub fn group(win: &Window) -> gtk::Box {
    let g = Group::new(Some(t("Settings file"))).with_footer(t(
        "The file holds your warning limits, the two \"hide\" switches, your notification choices and, per server, its name, read-only mode and Proxmox VM number. It never holds API keys, passwords, the ntfy topic or token, the app PIN or trusted certificates.",
    ));
    let w = win.clone();
    g.add(&widgets::nav_row(t("Export settings"), Some(t("Save them to a file you pick")), Some("document-save-symbolic"), move || {
        let date = gtk::glib::DateTime::now_local().ok().and_then(|d| d.format("%Y-%m-%d").ok()).map(|s| s.to_string()).unwrap_or_default();
        let d = gtk::FileDialog::builder().title(t("Export settings")).initial_name(format!("truectrl-settings-{date}.json")).build();
        let w2 = w.clone();
        crate::ui::lock::expect_return();
        d.save(Some(w.widget()), gtk::gio::Cancellable::NONE, move |r| {
            let Ok(file) = r else { return };
            let text = export(&prefs::load(), &servers::all());
            let ok = file.path().is_some_and(|p| crate::data::save_as::write(&p, text.as_bytes()).is_ok());
            w2.toast(if ok { t("Settings exported") } else { t("The settings file couldn't be saved") });
        });
    }));
    let w = win.clone();
    g.add(&widgets::nav_row(t("Import settings"), Some(t("Read them from a file; you see what changes first")), Some("document-open-symbolic"), move || {
        let d = gtk::FileDialog::builder().title(t("Import settings")).build();
        let w2 = w.clone();
        crate::ui::lock::expect_return();
        d.open(Some(w.widget()), gtk::gio::Cancellable::NONE, move |r| {
            let Ok(file) = r else { return };
            let Some(path) = file.path() else { return };
            let w3 = w2.clone();
            rt::spawn_local(async move {
                // One byte more than allowed, so a file that's too big is noticed without reading it all.
                let read = rt::run(async move {
                    use std::io::Read;
                    let f = std::fs::File::open(path).ok()?;
                    let mut buf = Vec::new();
                    f.take(MAX_BYTES as u64 + 1).read_to_end(&mut buf).ok()?;
                    Some(buf)
                })
                .await;
                let Some(bytes) = read else {
                    w3.toast(t("The file couldn't be read"));
                    return;
                };
                if bytes.len() > MAX_BYTES {
                    w3.toast(t("That isn't a TrueCtrl settings file"));
                    return;
                }
                match parse(&String::from_utf8_lossy(&bytes)) {
                    Ok(b) => confirm(&w3, plan(&b, &prefs::load(), &servers::all())),
                    Err(FormatError::Newer) => w3.toast(t("That file was made by a newer TrueCtrl. Update the app first.")),
                    Err(FormatError::NotOne) => w3.toast(t("That isn't a TrueCtrl settings file")),
                }
            });
        });
    }));
    g.root
}

fn confirm(win: &Window, p: Plan) {
    let nothing = p.changes_nothing();
    let d = adw::AlertDialog::new(
        Some(if nothing { t("Nothing to change") } else { t("Replace these settings?") }),
        Some(if nothing { t("Everything this file can set is already set that way.") } else { t("Importing this file changes the following. Everything else stays as it is.") }),
    );
    let b = gtk::Box::new(gtk::Orientation::Vertical, 8);
    for l in lines(&p) {
        b.append(&widgets::text(&format!("•  {l}"), &[]));
    }
    if !p.unknown.is_empty() {
        b.append(&widgets::text(&f("Not on this phone, so skipped: {a0}. Add a server yourself and sign in.", &[("a0", &p.unknown.join(", "))]), &["caption", "dim-label"]));
    }
    b.append(&widgets::text(t("An import never adds a server, never trusts a certificate, never allows an unencrypted connection, and never turns off the app lock, read-only mode or a \"hide\" switch."), &["caption", "dim-label"]));
    d.set_extra_child(Some(&gtk::ScrolledWindow::builder().child(&b).propagate_natural_height(true).max_content_height(420).hscrollbar_policy(gtk::PolicyType::Never).build()));
    if nothing {
        d.add_response("close", t("Close"));
    } else {
        d.add_responses(&[("cancel", t("Cancel")), ("ok", t("Replace"))]);
        d.set_response_appearance("ok", adw::ResponseAppearance::Suggested);
        d.set_close_response("cancel");
        let w = win.clone();
        d.connect_response(None, move |_, r| {
            if r == "ok" {
                match apply(&p) {
                    Ok(()) => w.toast(t("Settings imported")),
                    Err(_) => w.toast(t("The settings couldn't be imported")),
                }
                // The page behind still shows the choices from before.
                w.nav().visible_page().map(|p| p.emit_by_name::<()>("showing", &[]));
            }
        });
    }
    d.connect_map(|d| crate::ui::widgets::whole_buttons(d.upcast_ref()));
    d.present(Some(win.widget()));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_plan() {
        let mut p = Prefs::default();
        let s = Server { id: "a".into(), name: "nas".into(), url: "https://nas.lan".into(), username: "truectrl".into(), ..Default::default() };
        let text = export(&p, &[s.clone()]);
        assert!(!text.contains("certPin") && !text.contains("httpAccepted") && !text.contains("pushTopic"));
        let b = parse(&text).unwrap();
        assert!(plan(&b, &p, &[s.clone()]).changes_nothing());
        p.pool_warn_percent = 90;
        let mut other = s.clone();
        other.name = "old".into();
        let pl = plan(&b, &p, &[other]);
        assert_eq!(pl.pool_warn, Some((90, 80)));
        assert_eq!(pl.servers[0].name.as_deref(), Some("nas"));
        assert!(matches!(parse("{\"format\":\"truectrl-settings\",\"version\":9}"), Err(FormatError::Newer)));
        assert!(matches!(parse("{\"format\":\"other\"}"), Err(FormatError::NotOne)));
        // Unknown servers are skipped, and values outside the app's own choices are ignored.
        let b2 = parse("{\"format\":\"truectrl-settings\",\"version\":1,\"poolWarnPercent\":3,\"notifyIntervalMinutes\":7,\"servers\":[{\"name\":\"x\",\"url\":\"https://other\"}]}").unwrap();
        let pl2 = plan(&b2, &Prefs::default(), &[s]);
        assert!(pl2.pool_warn.is_none() && pl2.interval.is_none());
        assert_eq!(pl2.unknown, vec!["x".to_string()]);
    }
}
