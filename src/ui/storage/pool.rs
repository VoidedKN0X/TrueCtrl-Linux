// SPDX-License-Identifier: GPL-3.0-only
//! One pool (PoolScreen.kt): health, space, scrubs (start, pause, resume and stop, with live
//! progress), upgrading it, and its layout down to each disk, with taking a disk offline, bringing
//! it online and replacing it.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;

use super::common::{self, Page, SEP, Sheet, Which, box_row, caption, padded, zfs_dot, zfs_kind};
use super::store;
use crate::api::storage::{self, GROUPS, PoolDetail, ScanInfo, ScrubSchedule, UnusedDisk, Vdev};
use crate::data::{prefs, session};
use crate::i18n::{f, t};
use crate::ui::window::Window;
use crate::ui::{parts, widgets};

const DAY_MS: i64 = 24 * 60 * 60 * 1000;

/// What this user may do on this pool (the Android screen's can… flags).
#[derive(Clone, Copy, PartialEq, Default)]
struct Can {
    scrub: bool,
    upgrade: bool,
    offline: bool,
    online: bool,
    replace: bool,
    read_only: bool,
}

impl Can {
    fn now() -> Can {
        let w = session::can_write(&["POOL_WRITE"]);
        Can {
            scrub: session::has("pool.scrub") && w,
            upgrade: session::has("pool.upgrade") && w,
            offline: session::has("pool.offline") && w,
            online: session::has("pool.online") && w,
            replace: session::has("pool.replace") && session::has("disk.details") && w,
            read_only: session::active().is_some_and(|s| s.read_only),
        }
    }
}

struct State {
    win: Window,
    id: i64,
    page: Page,
    busy: Rc<Cell<bool>>,
    /// What was drawn last, so live scan events that change nothing don't rebuild the page.
    shown: RefCell<Option<(Option<PoolDetail>, Option<ScrubSchedule>, bool, bool)>>,
}

pub fn open(win: &Window, id: i64, action: Option<&str>) {
    let st = store::storage();
    let title = st.data.pools.iter().find(|p| p.info.id == id).map(|p| p.info.name.clone()).unwrap_or_else(|| t("Pool").to_string());
    let page = Page::new(win, &title, || store::refresh_storage_soon());
    let me = Rc::new(State { win: win.clone(), id, page, busy: Rc::new(Cell::new(false)), shown: RefCell::new(None) });
    {
        let w = Rc::downgrade(&me);
        store::watch_storage(&me.page.page, move || {
            if let Some(me) = w.upgrade() {
                render(&me, false);
            }
        });
    }
    {
        let me2 = Rc::downgrade(&me);
        session::watch_access(&me.page.page, move || {
            if let Some(me) = me2.upgrade() {
                render(&me, true);
            }
        });
    }
    store::follow_scans(&me.page.page);
    // Kept alive by the page.
    unsafe { me.page.page.set_data("storage-pool-state", me.clone()) };
    render(&me, true);
    if st.updated_at == 0 || st.server_id != session::active().map(|s| s.id).unwrap_or_default() {
        store::refresh_storage_soon();
    }
    win.push(&me.page.page);

    if let Some(a) = action {
        let me = me.clone();
        let a = a.to_string();
        glib::timeout_add_local_once(std::time::Duration::from_millis(600), move || {
            let Some(pool) = store::storage().data.pools.into_iter().find(|p| p.info.id == me.id) else { return };
            match a.as_str() {
                "scrub" => ask_scrub(&me, &pool, scrub_choice(pool.info.scan.as_ref())),
                "upgrade" => ask_upgrade(&me, &pool),
                other => {
                    if let Some(guid) = other.strip_prefix("replace/") {
                        if let Some(d) = pool.all_disks().into_iter().find(|d| d.guid.as_deref() == Some(guid) || d.disk.as_deref() == Some(guid)) {
                            replace_sheet(&me, &pool, &d.clone());
                        }
                    }
                    if let Some(guid) = other.strip_prefix("disk/") {
                        if let Some(d) = pool.all_disks().into_iter().find(|d| d.guid.as_deref() == Some(guid) || d.disk.as_deref() == Some(guid)) {
                            disk_menu(&me, &pool, d.clone());
                        }
                    }
                }
            }
        });
    }
}

/// The action a scrub question from a target asks about: resume or stop a paused or running scrub, else start.
fn scrub_choice(scan: Option<&ScanInfo>) -> &'static str {
    match scan {
        Some(s) if s.state == "SCANNING" && s.paused => "START",
        Some(s) if s.state == "SCANNING" && s.is_scrub() => "PAUSE",
        _ => "START",
    }
}

fn rerender(me: &Rc<State>) -> Rc<dyn Fn()> {
    let w = Rc::downgrade(me);
    Rc::new(move || {
        if let Some(me) = w.upgrade() {
            render(&me, true);
        }
    })
}

fn render(me: &Rc<State>, force: bool) {
    let st = store::storage();
    let pool = st.data.pools.iter().find(|p| p.info.id == me.id).cloned();
    let schedule = pool.as_ref().and_then(|p| st.data.scrubs.iter().find(|s| s.pool_id == me.id || s.pool_name == p.info.name).cloned());
    let key = (pool.clone(), schedule.clone(), me.busy.get(), session::access().connected);
    if !force && me.shown.borrow().as_ref() == Some(&key) {
        return;
    }
    me.shown.replace(Some(key));
    let Some(pool) = pool else {
        me.page.show_empty("drive-multidisk-symbolic", t("Pool not found"), t("It may have been exported or renamed. Pull down to refresh."));
        return;
    };
    me.page.page.set_title(&pool.info.name);
    let can = Can::now();
    let busy = me.busy.get();
    let body = me.page.show_body();

    body.append(&status_card(&pool, prefs::load().pool_warn_percent));

    if pool.is_upgraded == Some(false) {
        let g = widgets::Group::new(Some(t("ZFS features")));
        let footer = if can.read_only {
            Some(t("Read-only mode is on for this server, so changes are hidden. Turn it off in Servers to make changes."))
        } else if !can.upgrade {
            Some(t("Your TrueNAS user can't upgrade pools."))
        } else {
            None
        };
        g.set_footer(footer);
        g.add(&widgets::row(
            t("This pool can be upgraded"),
            Some(t("It doesn't use every ZFS feature of this TrueNAS version yet. Upgrading is optional, and can't be undone: older TrueNAS versions can no longer open the pool afterwards.")),
            Some("software-update-available-symbolic"),
        ));
        if can.upgrade && !busy {
            let (me2, p2) = (me.clone(), pool.clone());
            g.add(&widgets::nav_row(t("Upgrade pool"), None, None, move || ask_upgrade(&me2, &p2)));
        }
        body.append(&g.root);
    }

    body.append(&scrub_card(me, &pool, schedule_of(&st.data.scrubs, &pool).as_ref(), can.scrub && !busy, can.read_only));

    let menu = (can.offline || can.online || can.replace) && !busy;
    for group in GROUPS {
        let vdevs = pool.group(group);
        if vdevs.is_empty() {
            continue;
        }
        let g = widgets::Group::new(Some(common::group_label(group)));
        for v in vdevs {
            vdev_block(me, &g, &pool, v, menu);
        }
        body.append(&g.root);
    }
}

fn schedule_of(list: &[ScrubSchedule], pool: &PoolDetail) -> Option<ScrubSchedule> {
    list.iter().find(|s| s.pool_id == pool.info.id || s.pool_name == pool.info.name).cloned()
}

fn status_card(pool: &PoolDetail, warn: u32) -> gtk::Box {
    let info = &pool.info;
    let card = parts::card();
    let head = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    head.append(&zfs_dot(super::pool_dot_kind(info), true));
    let status = if info.is_online() && info.healthy { t("Online and healthy").to_string() } else { info.status.clone() };
    head.append(&gtk::Label::builder().label(&status).xalign(0.0).hexpand(true).wrap(true).css_classes(["title-4"]).build());
    if let Some(fr) = info.used_fraction() {
        head.append(&gtk::Label::builder().label(f("{a0}%", &[("a0", &crate::fmt::percent(fr))])).css_classes(["heading", "numeric"]).build());
    }
    card.append(&head);
    if let Some(d) = &info.status_detail {
        card.append(&caption(d));
    }
    card.append(&parts::usage_bar(info.used_fraction(), warn));
    card.append(&caption(&f(
        "{a0} used of {a1}  ·  {a2} free",
        &[("a0", &crate::fmt::bytes(info.allocated)), ("a1", &crate::fmt::bytes(info.size)), ("a2", &crate::fmt::bytes(info.free))],
    )));
    let mut facts = vec![];
    if let Some(fr) = info.fragmentation.as_ref().filter(|s| !s.trim().is_empty()) {
        facts.push(f("Fragmentation {a0}%", &[("a0", &fr.trim_end_matches('%'))]));
    }
    if let Some(r) = &pool.compress_ratio {
        facts.push(f("Compression {a0}", &[("a0", &crate::fmt::decimal(r))]));
    }
    if !facts.is_empty() {
        card.append(&caption(&facts.join(SEP)));
    }
    card
}

fn scrub_card(me: &Rc<State>, pool: &PoolDetail, schedule: Option<&ScrubSchedule>, can_scrub: bool, read_only: bool) -> gtk::Box {
    let scan = pool.info.scan.as_ref();
    let g = widgets::Group::new(Some(t("Scrub")));
    let b = padded(8);
    let running = scan.is_some_and(|s| s.state == "SCANNING");
    if let (true, Some(s)) = (running, scan) {
        let pct = s.percentage as i64;
        let title = if s.paused {
            f("Scrub paused at {a0}%", &[("a0", &pct)])
        } else if s.is_scrub() {
            f("Scrubbing, {a0}%", &[("a0", &pct)])
        } else {
            f("Resilvering, {a0}%", &[("a0", &pct)])
        };
        b.append(&gtk::Label::builder().label(&title).xalign(0.0).css_classes(["heading"]).build());
        b.append(&widgets::progress(s.percentage / 100.0, ""));
        let mut facts = vec![];
        if let Some(start) = s.start_ms {
            facts.push(f("Started {a0}", &[("a0", &crate::fmt::relative_ms(start))]));
        }
        if let Some(left) = s.seconds_left.filter(|l| *l > 0 && !s.paused) {
            facts.push(f("About {a0} left", &[("a0", &crate::fmt::uptime(left))]));
        }
        if s.errors > 0 {
            facts.push(f("{a0} errors", &[("a0", &s.errors)]));
        }
        if !facts.is_empty() {
            b.append(&caption(&facts.join(SEP)));
        }
    } else {
        match scan.filter(|s| s.is_scrub()).and_then(|s| s.end_ms.map(|e| (s, e))) {
            Some((last, end)) => {
                let when = crate::fmt::date_time(end / 1000);
                let line = if last.state == "CANCELED" { f("Last scrub was stopped {a0}", &[("a0", &when)]) } else { f("Last scrub finished {a0}", &[("a0", &when)]) };
                b.append(&widgets::text(&line, &[]));
                let mut facts = vec![];
                if let Some(d) = last.start_ms.map(|s| (end - s) / 1000).filter(|d| *d > 0) {
                    facts.push(f("Took {a0}", &[("a0", &crate::fmt::uptime(d))]));
                }
                facts.push(if last.errors > 0 { f("{a0} errors", &[("a0", &last.errors)]) } else { t("No errors").to_string() });
                let l = caption(&facts.join(SEP));
                if last.errors > 0 {
                    l.remove_css_class("dim-label");
                    l.add_css_class("error-text");
                }
                b.append(&l);
            }
            None => b.append(&widgets::text(t("This pool hasn't been scrubbed yet."), &[])),
        }
    }
    b.append(&caption(&next_scrub_text(schedule, scan)));

    if can_scrub {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let paused = scan.is_some_and(|s| s.paused);
        let is_scrub = scan.is_some_and(|s| s.is_scrub());
        if !running || paused {
            let (me2, p2) = (me.clone(), pool.clone());
            row.append(&common::outlined(if paused { t("Resume") } else { t("Start scrub") }, Some("media-playback-start-symbolic"), move || ask_scrub(&me2, &p2, "START")));
        }
        if running && is_scrub && !paused {
            let (me2, p2) = (me.clone(), pool.clone());
            row.append(&common::outlined(t("Pause"), Some("media-playback-pause-symbolic"), move || ask_scrub(&me2, &p2, "PAUSE")));
        }
        if running && is_scrub {
            let (me2, p2) = (me.clone(), pool.clone());
            row.append(&common::outlined(t("Stop"), Some("media-playback-stop-symbolic"), move || ask_scrub(&me2, &p2, "STOP")));
        }
        b.append(&row);
    } else {
        b.append(&caption(if read_only { t("Read-only mode is on") } else { t("Your user can't start or stop scrubs (needs the Pool Write role).") }));
    }
    g.add(&box_row(&b));
    g.root
}

/// When the next scheduled scrub runs: the first time the schedule fires after the threshold has
/// passed since the last scrub (TrueNAS skips scheduled runs until then).
fn next_scrub_text(schedule: Option<&ScrubSchedule>, scan: Option<&ScanInfo>) -> String {
    let Some(s) = schedule else { return t("No scrub schedule for this pool.").into() };
    if !s.enabled {
        return t("The scrub schedule for this pool is turned off.").into();
    }
    let last_end = scan.filter(|x| x.is_scrub()).and_then(|x| x.end_ms).unwrap_or(0);
    let earliest = crate::fmt::now_ms().max(last_end + s.threshold_days * DAY_MS);
    match crate::cron::Cron::new(&s.minute, &s.hour, &s.dom, &s.month, &s.dow).next_after(earliest) {
        Some(next) => f(
            "Next scheduled scrub: {a0} (runs when the last one is at least {a1} days old)",
            &[("a0", &crate::fmt::date_time(next / 1000)), ("a1", &s.threshold_days)],
        ),
        None => t("The scrub schedule couldn't be read.").into(),
    }
}

fn ask_scrub(me: &Rc<State>, pool: &PoolDetail, action: &'static str) {
    let name = pool.info.name.clone();
    let (title, body, label, done) = match action {
        "PAUSE" => (
            f("Pause the scrub of {a0}?", &[("a0", &name)]),
            t("The scrub stops where it is and can be resumed later from the same point."),
            t("Pause"),
            t("Scrub paused"),
        ),
        "STOP" => (f("Stop the scrub of {a0}?", &[("a0", &name)]), t("The scrub is cancelled. Starting it again later begins from the start."), t("Stop"), t("Scrub stopped")),
        _ => (
            f("Scrub {a0}?", &[("a0", &name)]),
            t("A scrub reads every block in the pool to check it. It runs in the background and slows the pool down while it runs, which can take hours on large pools."),
            t("Start scrub"),
            t("Scrub started"),
        ),
    };
    let me2 = me.clone();
    widgets::confirm(&me.win, &title, Some(body), label, action == "STOP", move || {
        let Ok(c) = session::require() else { return };
        let id = me2.id;
        common::change(&me2.win, &me2.busy, rerender(&me2), Which::Storage, done.to_string(), async move { storage::scrub(&c, id, action).await }, || {});
    });
}

fn ask_upgrade(me: &Rc<State>, pool: &PoolDetail) {
    let me2 = me.clone();
    parts::typed_confirm(
        &me.win,
        &f("Upgrade {a0}?", &[("a0", &pool.info.name)]),
        t("This turns on every ZFS feature this TrueNAS version supports. It can't be undone. A TrueNAS version older than the one running now can't open the pool any more, so only do this once you're sure you won't go back to the previous version. Your data isn't touched."),
        &pool.info.name,
        t("Upgrade pool"),
        vec![],
        move |_| {
            let Ok(c) = session::require() else { return };
            let id = me2.id;
            common::change(&me2.win, &me2.busy, rerender(&me2), Which::Storage, t("Pool upgraded").into(), async move { storage::upgrade_pool(&c, id).await }, || {});
        },
    );
}

/// A vdev with its state and errors, and the disks inside it.
fn vdev_block(me: &Rc<State>, g: &widgets::Group, pool: &PoolDetail, v: &Vdev, menu: bool) {
    if v.children.is_empty() {
        g.add(&disk_line(me, pool, v, false, menu));
        return;
    }
    let head = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    head.set_margin_start(16);
    head.set_margin_end(16);
    head.set_margin_top(12);
    head.set_margin_bottom(4);
    head.append(&zfs_dot(zfs_kind(&v.status), false));
    head.append(&gtk::Label::builder().label(&v.kind).xalign(0.0).hexpand(true).css_classes(["heading"]).build());
    head.append(&gtk::Label::builder().label(&v.status).css_classes(["caption", "dim-label"]).build());
    g.add(&box_row(&head));
    for child in &v.children {
        // A spare or replacement in progress inside a vdev: show its disks too.
        for d in child.disks() {
            g.add(&disk_line(me, pool, d, true, menu));
        }
    }
}

fn disk_line(me: &Rc<State>, pool: &PoolDetail, d: &Vdev, indent: bool, menu: bool) -> adw::ActionRow {
    let errors = if d.errors() > 0 {
        f("Errors: {a0} read, {a1} write, {a2} checksum", &[("a0", &d.read_errors), ("a1", &d.write_errors), ("a2", &d.checksum_errors)])
    } else {
        t("No errors").to_string()
    };
    let r = adw::ActionRow::builder().title(glib::markup_escape_text(d.label())).subtitle(glib::markup_escape_text(&[d.status.clone(), errors].join(SEP))).build();
    r.set_title_lines(1);
    if d.errors() > 0 {
        r.add_css_class("failed-row");
    }
    let dot = zfs_dot(zfs_kind(&d.status), false);
    if indent {
        dot.set_margin_start(22);
    }
    r.add_prefix(&dot);
    if menu && d.guid.is_some() {
        let (me2, p2, d2) = (me.clone(), pool.clone(), d.clone());
        let b = widgets::icon_button("view-more-symbolic", &f("Actions for {a0}", &[("a0", &d.label())]), move |_| disk_menu(&me2, &p2, d2.clone()));
        b.set_valign(gtk::Align::Center);
        r.add_suffix(&b);
    } else if d.disk.is_some() {
        r.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
    }
    if let Some(disk) = d.disk.clone() {
        r.set_activatable(true);
        let w = me.win.clone();
        r.connect_activated(move |_| super::open_disk(&w, &disk));
    }
    r
}

/// The actions for one disk of the pool, in a sheet.
fn disk_menu(me: &Rc<State>, pool: &PoolDetail, d: Vdev) {
    let can = Can::now();
    let label = d.label().to_string();
    let sheet = Sheet::new(&label, Some(&f("State: {a0}", &[("a0", &d.status)])));
    let offline = can.offline && d.status == "ONLINE";
    let online = can.online && d.status == "OFFLINE";
    if !can.replace && !offline && !online {
        sheet.note(t("Nothing can be done with this disk in its current state."));
    }
    if offline {
        let (me2, p2, d2) = (me.clone(), pool.clone(), d.clone());
        sheet.action(t("Take offline"), t("The pool stops using this disk until it's brought online again"), move || ask_online(&me2, &p2, &d2, false));
    }
    if online {
        let (me2, p2, d2) = (me.clone(), pool.clone(), d.clone());
        sheet.action(t("Bring online"), t("The pool uses this disk again and catches it up"), move || ask_online(&me2, &p2, &d2, true));
    }
    if can.replace {
        let (me2, p2, d2) = (me.clone(), pool.clone(), d.clone());
        sheet.action(t("Replace"), t("Swap it for a disk no pool uses; the pool then resilvers"), move || replace_sheet(&me2, &p2, &d2));
    }
    sheet.present(&me.win);
}

fn ask_online(me: &Rc<State>, pool: &PoolDetail, d: &Vdev, online: bool) {
    let label = d.label().to_string();
    let name = pool.info.name.clone();
    let (title, body, action) = if online {
        (f("Bring {a0} online?", &[("a0", &label)]), f("Pool {a0} uses this disk again and copies over what it missed (a resilver).", &[("a0", &name)]), t("Bring online"))
    } else {
        (
            f("Take {a0} offline?", &[("a0", &label)]),
            f("Pool {a0} stops using this disk and runs with less redundancy until it's brought online again or replaced. TrueNAS refuses when the pool can't do without it.", &[("a0", &name)]),
            t("Take offline"),
        )
    };
    let (me2, guid) = (me.clone(), d.guid.clone());
    widgets::confirm(&me.win, &title, Some(&body), action, !online, move || {
        let Some(guid) = guid.clone() else { return };
        let Ok(c) = session::require() else { return };
        let id = me2.id;
        let done = if online { t("Disk brought online") } else { t("Disk taken offline") };
        common::change(&me2.win, &me2.busy, rerender(&me2), Which::Storage, done.into(), async move { storage::set_disk_online(&c, id, &guid, online).await }, || {});
    });
}

/// Picks the disk that takes `d`'s place, from the disks no pool uses. Nothing changes until the next question is answered.
fn replace_sheet(me: &Rc<State>, pool: &PoolDetail, d: &Vdev) {
    let old = d.label().to_string();
    let sheet = Rc::new(Sheet::new(&f("Replace {a0} with", &[("a0", &old)]), None));
    sheet.min_height(320);
    let note = sheet.note(t("Loading…"));
    sheet.present(&me.win);
    let Ok(c) = session::require() else { return };
    let (me2, pool, d, sheet2) = (me.clone(), pool.clone(), d.clone(), sheet.clone());
    crate::rt::spawn_local(async move {
        let r = crate::rt::run(async move { storage::unused_disks(&c).await }).await;
        match r {
            Err(e) => note.set_label(&crate::ui::util::humanize(&anyhow::Error::new(e))),
            Ok(list) if list.is_empty() => note.set_label(t("TrueNAS sees no disk that isn't in use. Put the new disk in first, then try again.")),
            Ok(list) => {
                note.set_visible(false);
                for u in list {
                    let mut title = vec![u.name.clone()];
                    if u.size > 0 {
                        title.push(crate::fmt::bytes(u.size));
                    }
                    let mut sub = vec![];
                    if !u.model.trim().is_empty() {
                        sub.push(u.model.clone());
                    }
                    if !u.serial.trim().is_empty() {
                        sub.push(f("Serial {a0}", &[("a0", &u.serial)]));
                    }
                    if let Some(p) = &u.exported_pool {
                        sub.push(f("Still part of exported pool {a0}", &[("a0", p)]));
                    }
                    if !u.duplicate_serial.is_empty() {
                        sub.push(f("Same serial as {a0}", &[("a0", &u.duplicate_serial.join(", "))]));
                    }
                    let sub = if sub.is_empty() { t("—").to_string() } else { sub.join(SEP) };
                    let (me3, p3, d3) = (me2.clone(), pool.clone(), d.clone());
                    sheet2.action(&title.join(SEP), &sub, move || ask_replace(&me3, &p3, &d3, &u));
                }
            }
        }
    });
}

fn ask_replace(me: &Rc<State>, pool: &PoolDetail, d: &Vdev, new: &UnusedDisk) {
    let old = d.label().to_string();
    let mut body = f(
        "{a0} in pool {a2} is replaced by {a1}. Everything on {a1} is erased, and the pool resilvers onto it, which can take hours.",
        &[("a0", &old), ("a1", &new.name), ("a2", &pool.info.name)],
    );
    if let Some(p) = &new.exported_pool {
        body.push_str("\n\n");
        body.push_str(&f("{a0} still belongs to the exported pool {a1}. That pool loses this disk.", &[("a0", &new.name), ("a1", p)]));
    }
    let (me2, guid, new_name, force) = (me.clone(), d.guid.clone(), new.name.clone(), new.exported_pool.is_some());
    parts::typed_confirm(&me.win, &f("Replace {a0}?", &[("a0", &old)]), &body, &new.name, t("Replace"), vec![], move |_| {
        let Some(guid) = guid.clone() else { return };
        let Ok(c) = session::require() else { return };
        let (id, new_name) = (me2.id, new_name.clone());
        // "force" only for a disk that still carries an exported pool: TrueNAS refuses it otherwise.
        common::change(
            &me2.win,
            &me2.busy,
            rerender(&me2),
            Which::Storage,
            t("Replacement started. The resilver shows on this pool.").into(),
            async move { storage::replace_disk(&c, id, &guid, &new_name, force).await },
            || {},
        );
    });
}
