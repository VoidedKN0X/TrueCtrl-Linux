// SPDX-License-Identifier: GPL-3.0-only
//! The System tab (SystemScreen.kt): the server at a glance, and the way in to apps, alerts, jobs,
//! updates, network, the shell, the administration screens and power. Also the pieces its screens share
//! (LoadScreen.kt: a pushed screen that loads one thing, polls it and runs changes; bottom sheets with
//! actions or facts; rows with a coloured icon).
//!
//! Targets for [open_target] (notifications, `TRUECTRL_PAGE`): `jobs`, `updates`, `network`, `shell`,
//! `guests`, `accounts`, `ups`, `iscsi`, `audit`, `boot-envs`, `cron`, `config-backup`,
//! `power/reboot`, `power/shutdown`, `proxmox-vm`.

mod account_edit;
mod accounts;
mod audit;
mod boot_envs;
mod config_backup;
mod cron;
mod guests;
mod iscsi;
mod jobs;
mod load;
mod network;
mod shell;
mod ups;
mod updates;

use std::cell::RefCell;

use adw::prelude::*;
use gtk::glib;

use crate::api::system::{self, Snapshot, SystemInfo, UpdateInfo};
use crate::api::{UpdateApi, caps::FULL_ADMIN};
use crate::data::{servers, session};
use crate::i18n::{f, p, t};
use crate::rt;
use crate::ui::{parts, widgets, window::Window};

pub use load::tint_row;

/// How often the tab reads the server again while it's on screen.
const POLL_S: u32 = 30;

thread_local! {
    /// The last snapshot per server (server id, snapshot), shared with the Updates and UPS screens.
    static SNAP: RefCell<Option<(String, Snapshot)>> = const { RefCell::new(None) };
    /// When 25.04's update check (which asks the update server) last ran: server id, connection
    /// generation, Unix seconds. It runs once per connection and then every 6 hours.
    static LEGACY_CHECK: RefCell<(String, u64, i64)> = const { RefCell::new((String::new(), 0, 0)) };
}

/// The active server's last snapshot, if any.
pub(crate) fn snapshot() -> Option<Snapshot> {
    let id = session::active()?.id;
    SNAP.with(|s| s.borrow().as_ref().filter(|(sid, _)| *sid == id).map(|(_, s)| s.clone()))
}

/// The server's basics: from the last snapshot, or the connection's own system.info.
pub(crate) fn system_info() -> Option<SystemInfo> {
    snapshot().and_then(|s| s.info).or_else(|| session::access().info.as_ref().and_then(|i| SystemInfo::from(i, crate::fmt::now_ms())))
}

/// The hostname to type to confirm, falling back to the address.
pub(crate) fn hostname() -> String {
    system_info().map(|i| i.hostname).filter(|h| !h.trim().is_empty()).or_else(|| session::active().map(|s| s.host())).unwrap_or_default()
}

/// Reads the snapshot again; false when that failed (or there's no connection).
pub(crate) async fn refresh() -> bool {
    let Some(server) = session::active() else { return false };
    let access = session::access();
    let (Some(caps), true) = (access.caps.clone(), access.connected) else { return false };
    let Ok(c) = session::require() else { return false };
    let now = crate::fmt::now();
    let check_legacy = LEGACY_CHECK.with(|l| {
        let l = l.borrow();
        l.0 != server.id || l.1 != access.generation || now - l.2 >= 6 * 3600
    });
    let previous: Option<UpdateInfo> = snapshot().and_then(|s| s.update);
    let now_ms = crate::fmt::now_ms();
    match rt::run(async move { system::snapshot(&c, &caps, check_legacy, previous, now_ms).await }).await {
        Ok(s) => {
            if check_legacy {
                LEGACY_CHECK.with(|l| l.replace((server.id.clone(), access.generation, now)));
            }
            SNAP.with(|x| x.replace(Some((server.id, s))));
            true
        }
        Err(_) => false,
    }
}

/// The System tab's content, under its header.
pub fn tab(win: &Window, header: &adw::HeaderBar) -> gtk::Widget {
    let outer = gtk::Box::new(gtk::Orientation::Vertical, 0);
    outer.append(&widgets::tab_title(t("System")));
    outer.append(&parts::connection_banner(win));
    let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
    body.set_margin_bottom(widgets::BOTTOM_CLEARANCE + 16);
    outer.append(&widgets::scroll(&body));

    let fill = {
        let (win, body) = (win.clone(), body.clone());
        move || {
            let v = scroll_value(&body);
            while let Some(c) = body.first_child() {
                body.remove(&c);
                crate::ui::release::removed(&c);
            }
            build(&win, &body);
            restore(&body, v);
        }
    };
    fill();
    let fill = std::rc::Rc::new(fill);
    {
        let f = fill.clone();
        session::watch_access(&body, move || f());
    }
    {
        let f = fill.clone();
        session::watch_active(&body, move || f());
    }
    {
        let f = fill.clone();
        servers::watch(&body, move || f());
    }
    {
        let f = fill.clone();
        session::on_connected(&body, move || {
            let f = f.clone();
            rt::spawn_local(async move {
                if refresh().await {
                    f();
                }
            });
        });
    }
    {
        let f = fill.clone();
        parts::poll(&body, POLL_S, 300, move || {
            let f = f.clone();
            async move {
                let ok = refresh().await;
                if ok {
                    f();
                }
                ok
            }
        });
    }
    // Pull to refresh: connect again when needed, and read the server again.
    let f = fill.clone();
    header.pack_end(&widgets::icon_button("view-refresh-symbolic", t("Refresh"), move |b| {
        if !session::access().connected {
            session::reconnect();
        }
        let (f, b) = (f.clone(), b.clone());
        b.set_sensitive(false);
        rt::spawn_local(async move {
            if refresh().await {
                f();
            }
            b.set_sensitive(true);
        });
    }));
    outer.upcast()
}

/// Where the scrolled window around `w` is scrolled to.
pub(crate) fn scroll_value(w: &impl IsA<gtk::Widget>) -> Option<f64> {
    w.ancestor(gtk::ScrolledWindow::static_type()).and_downcast::<gtk::ScrolledWindow>().map(|s| s.vadjustment().value())
}

/// Puts the scroll position back after the content was rebuilt.
pub(crate) fn restore(w: &impl IsA<gtk::Widget>, value: Option<f64>) {
    let Some(v) = value.filter(|v| *v > 0.0) else { return };
    let Some(sc) = w.ancestor(gtk::ScrolledWindow::static_type()).and_downcast::<gtk::ScrolledWindow>() else { return };
    glib::idle_add_local_once(move || sc.vadjustment().set_value(v));
}

/// Whether ProxCtrl (or anything else that opens proxctrl:// links) is installed.
fn proxctrl_installed() -> bool {
    gtk::gio::AppInfo::default_for_uri_scheme("proxctrl").is_some()
}

fn build(win: &Window, body: &gtk::Box) {
    let server = session::active();
    let access = session::access();
    let caps = access.caps.clone();
    let has = |m: &str| caps.as_ref().is_some_and(|c| c.has(m));
    let snap = snapshot().unwrap_or_default();
    let info = system_info();
    let host = server.as_ref().map(|s| s.host()).unwrap_or_default();
    let hostname = hostname();
    let read_only = server.as_ref().is_some_and(|s| s.read_only);
    let is_admin = caps.as_ref().is_some_and(|c| c.is_full_admin());
    let vm_id = server.as_ref().and_then(|s| s.proxmox_vm_id);
    let sep = "  ·  ";

    // This server.
    let g = widgets::Group::new(Some(t("This server")));
    let mut line: Vec<String> = vec![];
    if let Some(v) = info.as_ref().map(|i| i.version.clone()).filter(|v| !v.trim().is_empty()) {
        line.push(v);
    }
    if !host.is_empty() && !line.contains(&host) {
        line.push(host.clone());
    }
    g.add(&tint_row(&hostname, Some(&line.join(sep)), Some("network-server-symbolic"), "accent", false, None::<fn()>));
    if let Some(i) = &info {
        let uptime = i.uptime_seconds + if i.read_at_ms > 0 { (crate::fmt::now_ms() - i.read_at_ms) / 1000 } else { 0 };
        let mut sub: Vec<String> = vec![];
        if !i.model.trim().is_empty() {
            sub.push(i.model.clone());
        }
        if i.cores > 0 {
            sub.push(p("{n} core", "{n} cores", i.cores, &[]));
        }
        if i.physmem > 0 {
            sub.push(f("{a0} memory", &[("a0", &crate::fmt::bytes(i.physmem))]));
        }
        g.add(&tint_row(&f("Up {a0}", &[("a0", &crate::fmt::uptime(uptime))]), Some(&sub.join(sep)), None, "", false, None::<fn()>));
    }
    body.append(&g.root);

    // The way in.
    let g = widgets::Group::new(None);
    if has("app.query") {
        let running = snap.apps.iter().filter(|a| a.state == "RUNNING").count() as i64;
        let upgrades = snap.apps.iter().filter(|a| a.upgrade_available).count() as i64;
        let crashed = snap.apps.iter().filter(|a| a.state == "CRASHED").count() as i64;
        let mut sub = vec![f("{a0} of {a1} running", &[("a0", &running), ("a1", &snap.apps.len())])];
        if crashed > 0 {
            sub.push(p("{n} crashed", "{n} crashed", crashed, &[]));
        }
        if upgrades > 0 {
            sub.push(p("{n} upgrade", "{n} upgrades", upgrades, &[]));
        }
        let w = win.clone();
        g.add(&tint_row(t("Apps"), Some(&sub.join(sep)), Some("view-app-grid-symbolic"), if crashed > 0 { "error" } else { "accent" }, true, Some(move || crate::ui::apps::open_apps(&w))));
    }
    if has("app.available") {
        let w = win.clone();
        g.add(&tint_row(t("App catalog"), Some(t("Browse and install TrueNAS apps")), Some("system-software-install-symbolic"), "accent", true, Some(move || crate::ui::apps::open_catalog(&w))));
    }
    if has("vm.query") || has("virt.instance.query") {
        let w = win.clone();
        g.add(&tint_row(t("Virtual machines and containers"), Some(t("Start, shut down and restart them")), Some("computer-symbolic"), "accent", true, Some(move || guests::open(&w))));
    }
    let active_alerts = snap.alerts.iter().filter(|a| !a.dismissed).count() as i64;
    let alerts_sub = if active_alerts == 0 { t("No alerts").to_string() } else { p("{n} active alert", "{n} active alerts", active_alerts, &[]) };
    {
        let w = win.clone();
        g.add(&tint_row(t("Alerts"), Some(&alerts_sub), Some("preferences-system-notifications-symbolic"), "accent", true, Some(move || crate::ui::overview::open_alerts(&w))));
    }
    {
        let w = win.clone();
        g.add(&tint_row(t("Jobs"), Some(t("What TrueNAS is doing, with progress")), Some("view-list-bullet-symbolic"), "accent", true, Some(move || jobs::open(&w))));
    }
    if caps.as_ref().is_some_and(|c| c.update_api() != UpdateApi::None) {
        let u = snap.update.clone();
        let sub = if u.as_ref().is_some_and(|u| u.applied) || !snap.reboot_reasons.is_empty() {
            t("Reboot pending").to_string()
        } else if u.as_ref().is_some_and(|u| u.available) {
            match u.as_ref().and_then(|u| u.version.clone()) {
                Some(v) => f("TrueNAS {a0} is available", &[("a0", &v)]),
                None => t("TrueNAS update available").to_string(),
            }
        } else {
            t("Up to date").to_string()
        };
        let tint = if u.as_ref().is_some_and(|u| u.available) { "warning" } else { "accent" };
        let w = win.clone();
        g.add(&tint_row(t("Updates"), Some(&sub), Some("software-update-available-symbolic"), tint, true, Some(move || updates::open(&w))));
    }
    if has("interface.query") {
        let w = win.clone();
        g.add(&tint_row(t("Network"), Some(t("Interfaces, addresses and live traffic")), Some("network-wired-symbolic"), "accent", true, Some(move || network::open(&w))));
    }
    if caps.as_ref().is_some_and(|c| c.web_shell) && server.as_ref().is_some_and(|s| !s.read_only) {
        let w = win.clone();
        g.add(&tint_row(t("Shell"), Some(t("The TrueNAS command line")), Some("utilities-terminal-symbolic"), "accent", true, Some(move || shell::open(&w))));
    }
    body.append(&g.root);

    // Administration.
    let can_backup = has("config.save") && session::can_write(&[FULL_ADMIN]);
    type Open = fn(&Window);
    let rows: [(bool, &str, &str, &str, Open); 7] = [
        (has("user.query") || has("group.query"), t("Users and groups"), t("Who exists and what they may do"), "system-users-symbolic", accounts::open),
        (has("cronjob.query"), t("Cron jobs"), t("Commands TrueNAS runs on a schedule"), "alarm-symbolic", cron::open),
        (has("boot.environment.query"), t("Boot environments"), t("Installed TrueNAS versions to start from"), "drive-multidisk-symbolic", boot_envs::open),
        (has("audit.query"), t("Audit log"), t("Who did what on this server"), "x-office-document-symbolic", audit::open),
        (has("ups.config"), t("UPS"), t("Battery, load and the UPS service"), "battery-full-charging-symbolic", ups::open),
        (has("iscsi.target.query"), t("iSCSI"), t("Targets, extents and who is connected"), "network-transmit-receive-symbolic", iscsi::open),
        (can_backup, t("Configuration backup"), t("Save TrueNAS's settings to a file"), "document-save-symbolic", config_backup::open),
    ];
    if rows.iter().any(|r| r.0) {
        let g = widgets::Group::new(Some(t("Administration")));
        for (show, title, sub, icon, open) in rows {
            if show {
                let w = win.clone();
                g.add(&tint_row(title, Some(sub), Some(icon), "accent", true, Some(move || open(&w))));
            }
        }
        body.append(&g.root);
    }

    // Power.
    let g = widgets::Group::new(Some(t("Power")));
    g.set_footer(if read_only {
        Some(t("Read-only mode is on for this server, so changes are hidden. Turn it off in Servers to make changes."))
    } else if !is_admin {
        Some(t("Rebooting and shutting down need a Full Admin user."))
    } else {
        None
    });
    if has("system.reboot") && session::can_write(&[FULL_ADMIN]) {
        let w = win.clone();
        g.add(&tint_row(t("Reboot"), Some(t("Restart TrueNAS")), Some("system-reboot-symbolic"), "accent", false, Some(move || confirm_power(&w, false))));
    }
    if has("system.shutdown") && session::can_write(&[FULL_ADMIN]) {
        let w = win.clone();
        g.add(&tint_row(t("Shut down"), Some(t("Turn TrueNAS off")), Some("system-shutdown-symbolic"), "error", false, Some(move || confirm_power(&w, true))));
    }
    let vm_sub = match vm_id {
        Some(id) => f("VM {a0}", &[("a0", &id)]),
        None => t("Not set. Set it if this TrueNAS runs as a Proxmox VM").to_string(),
    };
    if server.is_some() {
        let w = win.clone();
        g.add(&tint_row(t("Proxmox VM"), Some(&vm_sub), Some("emblem-system-symbolic"), "accent", false, Some(move || edit_vm(&w))));
    }
    if let Some(id) = vm_id.filter(|_| proxctrl_installed()) {
        let w = win.clone();
        g.add(&tint_row(t("Open in ProxCtrl"), Some(&f("VM {a0}", &[("a0", &id)])), Some("send-to-symbolic"), "accent", false, Some(move || open_proxctrl(&w, id))));
    }
    body.append(&g.root);
}

/// Opens a Proxmox guest in ProxCtrl, the Ctrl series' Proxmox app (proxctrl://guest/<vmid>).
fn open_proxctrl(win: &Window, vm_id: i64) {
    crate::ui::lock::expect_return();
    let launcher = gtk::UriLauncher::new(&format!("proxctrl://guest/{vm_id}"));
    launcher.launch(Some(win.widget()), gtk::gio::Cancellable::NONE, |_| {});
}

/// Reboot or shut down, after typing the hostname.
fn confirm_power(win: &Window, shutdown: bool) {
    let hostname = hostname();
    let vm_id = session::active().and_then(|s| s.proxmox_vm_id);
    let mut body = if shutdown {
        f("{a0} turns off now. Shares, apps and VMs stay unavailable until it's started again.", &[("a0", &hostname)])
    } else {
        f("{a0} restarts now. Shares, apps and VMs are unavailable until it's back, usually a few minutes.", &[("a0", &hostname)])
    };
    if shutdown {
        body.push_str("\n\n");
        body.push_str(&match vm_id {
            Some(id) => f("It runs as Proxmox VM {a0}: start it again from ProxCtrl or the Proxmox web UI. TrueCtrl can't start it.", &[("a0", &id)]),
            None => t("TrueCtrl can't start it again: you'll need to press the power button, use IPMI, or start its VM if it runs in one.").to_string(),
        });
    }
    let title = if shutdown { f("Shut down {a0}?", &[("a0", &hostname)]) } else { f("Reboot {a0}?", &[("a0", &hostname)]) };
    let w = win.clone();
    parts::typed_confirm(win, &title, &body, &hostname, if shutdown { t("Shut down") } else { t("Reboot") }, vec![], move |_| {
        let w2 = w.clone();
        let c = session::require();
        widgets::spawn(
            &w,
            async move {
                system::power(&c?, shutdown).await?;
                Ok(())
            },
            move |_| w2.toast(if shutdown { t("Shutting down") } else { t("Rebooting. TrueCtrl reconnects when it's back.") }),
        );
    });
}

/// The VM ID of this TrueNAS in Proxmox, for "Open in ProxCtrl" (100 to 999999999, or empty).
fn edit_vm(win: &Window) {
    let Some(server) = session::active() else { return };
    let d = adw::AlertDialog::new(
        Some(t("Proxmox VM")),
        Some(t("If this TrueNAS runs as a Proxmox VM, enter its VM ID. TrueCtrl then offers to open it in ProxCtrl, for example to start it again after a shutdown. Leave it empty if it doesn't.")),
    );
    let entry = adw::EntryRow::builder().title(t("VM ID")).text(server.proxmox_vm_id.map(|i| i.to_string()).unwrap_or_default()).input_purpose(gtk::InputPurpose::Digits).activates_default(true).build();
    crate::ui::hint::fits(&entry);
    let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
    list.append(&entry);
    d.set_extra_child(Some(&list));
    d.add_responses(&[("cancel", t("Cancel")), ("ok", t("Save"))]);
    d.set_response_appearance("ok", adw::ResponseAppearance::Suggested);
    d.set_default_response(Some("ok"));
    d.set_close_response("cancel");
    fn parse(text: &str) -> Option<Option<i64>> {
        let text = text.trim();
        if text.is_empty() {
            return Some(None);
        }
        text.parse::<i64>().ok().filter(|n| (100..=999_999_999).contains(n)).map(Some)
    }
    let d2 = d.clone();
    entry.connect_changed(move |e| {
        // Digits only, at most nine.
        let text = e.text().to_string();
        let digits: String = text.chars().filter(char::is_ascii_digit).take(9).collect();
        if digits != text {
            e.set_text(&digits);
            return;
        }
        let ok = parse(&digits).is_some();
        d2.set_response_enabled("ok", ok);
        if ok { e.remove_css_class("error") } else { e.add_css_class("error") }
    });
    let w = win.clone();
    d.connect_response(None, move |_, r| {
        if r != "ok" {
            return;
        }
        if let Some(v) = parse(&entry.text()) {
            if let Err(e) = servers::update(&server.id, |s| s.proxmox_vm_id = v) {
                w.toast(&crate::ui::util::humanize(&e));
            }
        }
    });
    d.connect_map(|d| crate::ui::widgets::whole_buttons(d.upcast_ref()));
    d.present(Some(win.widget()));
}

/// Opens one of this area's screens from a target like "jobs"; false when it isn't one of them.
pub fn open_target(win: &Window, parts: &[&str]) -> bool {
    match parts {
        ["jobs"] => jobs::open(win),
        ["updates"] => updates::open(win),
        ["network"] => network::open(win),
        ["shell"] => shell::open(win),
        ["guests"] => guests::open(win),
        ["accounts"] => accounts::open(win),
        ["ups"] => ups::open(win),
        ["iscsi"] => iscsi::open(win),
        ["audit"] => audit::open(win),
        ["boot-envs"] => boot_envs::open(win),
        ["cron"] => cron::open(win),
        ["config-backup"] => {
            win.select_tab("system");
            config_backup::open(win)
        }
        ["power", which] if *which == "reboot" || *which == "shutdown" => {
            win.select_tab("system");
            confirm_power(win, *which == "shutdown")
        }
        ["proxmox-vm"] => {
            win.select_tab("system");
            edit_vm(win)
        }
        _ => return false,
    }
    true
}
