// SPDX-License-Identifier: GPL-3.0-only
//! Storage (StorageScreen.kt): pools, datasets and disks on one tab, switched with a segmented
//! control, and the pool, disk and dataset pages behind them.
//!
//! Targets for [open_target] (notifications, `TRUECTRL_PAGE`):
//! - `storage/pools`, `storage/datasets`, `storage/disks`: the tab on that section
//! - `pool/<id>`: a pool; `pool/<id>:scrub`, `pool/<id>:upgrade`, `pool/<id>:disk/<guid>`,
//!   `pool/<id>:replace/<guid>` open its scrub question, upgrade question, a disk's actions or the
//!   pick of a replacement disk
//! - `disk/<name>`: a disk; `disk/<name>:attributes` also loads its SMART attributes (25.04)
//! - `dataset/<pool>/<path…>`: a dataset; with `:edit`, `:create`, `:lock`, `:unlock` or `:delete`
//!   one of its dialogs

mod common;
mod dataset;
mod disk;
mod pool;
mod store;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;

use crate::api::storage::{DiskInfo, PoolDetail};
use crate::data::{prefs, session};
use crate::i18n::{f, p, t};
use crate::ui::window::Window;
use crate::ui::{parts, widgets};
use common::{SEP, caption, card_list, clear, zfs_dot, zfs_kind};

const POLL_S: u32 = 30;
const POLL_MAX_S: u32 = 60;

thread_local! {
    /// Switches the tab's section (Pools, Datasets, Disks) from a target.
    static SECTION: RefCell<Option<Rc<dyn Fn(usize)>>> = const { RefCell::new(None) };
}

/// The Storage tab's content, under its header.
pub fn tab(win: &Window, header: &adw::HeaderBar) -> gtk::Widget {
    let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
    root.append(&widgets::tab_title(t("Storage")));
    let section = Rc::new(Cell::new(0usize));

    // The segmented control: Pools, Datasets, Disks.
    let seg = gtk::Box::builder().css_classes(["linked", "storage-segments"]).homogeneous(true).margin_start(14).margin_end(14).margin_bottom(4).build();
    let buttons: Vec<gtk::ToggleButton> = [t("Pools"), t("Datasets"), t("Disks")].iter().map(|l| gtk::ToggleButton::builder().label(*l).build()).collect();
    for (i, b) in buttons.iter().enumerate() {
        if i > 0 {
            b.set_group(Some(&buttons[0]));
        }
        widgets::wrap_name(b);
        // (A word that alone is wider than its third of the width gets smaller letters: it broke in two.)
        if let Some(l) = b.child().and_downcast::<gtk::Label>() {
            crate::ui::fit::when_sized(&l, |l, width| widgets::word_fits(l, (width - 28) / 3 - 10));
        }
        seg.append(b);
    }
    buttons[0].set_active(true);
    root.append(&seg);

    root.append(&parts::connection_banner(win));
    let stale = gtk::Box::new(gtk::Orientation::Vertical, 0);
    root.append(&stale);

    // Lists scroll; empty states fill the space.
    let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
    body.set_margin_top(4);
    body.set_margin_bottom(widgets::BOTTOM_CLEARANCE + 16);
    let scroller = widgets::scroll(&body);
    let empty_holder = gtk::Box::new(gtk::Orientation::Vertical, 0);
    empty_holder.set_vexpand(true);
    empty_holder.set_margin_bottom(widgets::BOTTOM_CLEARANCE);
    let stack = gtk::Stack::builder().vexpand(true).build();
    stack.add_named(&scroller, Some("list"));
    stack.add_named(&widgets::scroll(&empty_holder), Some("empty"));
    root.append(&stack);

    let render: Rc<dyn Fn()> = {
        let (win, section, body, empty_holder, stack, stale) = (win.clone(), section.clone(), body.clone(), empty_holder.clone(), stack.clone(), stale.clone());
        Rc::new(move || render_tab(&win, section.get(), &body, &empty_holder, &stack, &stale))
    };
    let refresh: Rc<dyn Fn()> = {
        let section = section.clone();
        Rc::new(move || {
            let s = section.get();
            crate::rt::spawn_local(async move {
                if s == 1 {
                    store::refresh_datasets().await;
                } else {
                    store::refresh_storage().await;
                }
            });
        })
    };

    for (i, b) in buttons.iter().enumerate() {
        let (section, render, refresh, scroller) = (section.clone(), render.clone(), refresh.clone(), scroller.clone());
        b.connect_toggled(move |b| {
            if b.is_active() && section.get() != i {
                section.set(i);
                scroller.vadjustment().set_value(0.0);
                render();
                refresh();
            }
        });
    }
    {
        let buttons = buttons.clone();
        let setter: Rc<dyn Fn(usize)> = Rc::new(move |i| {
            if let Some(b) = buttons.get(i) {
                b.set_active(true);
            }
        });
        SECTION.with(|s| s.replace(Some(setter)));
    }

    {
        let refresh = refresh.clone();
        let r = widgets::icon_button("view-refresh-symbolic", t("Refresh"), move |_| {
            if !session::access().connected {
                session::reconnect();
            }
            refresh();
        });
        header.pack_end(&r);
    }

    {
        let r = render.clone();
        store::watch_storage(&root, move || r());
    }
    {
        let r = render.clone();
        store::watch_datasets(&root, move || r());
    }
    {
        let r = render.clone();
        session::watch_access(&root, move || r());
    }
    {
        let (r, refresh) = (render.clone(), refresh.clone());
        session::watch_active(&root, move || {
            r();
            refresh();
        });
    }
    {
        let refresh = refresh.clone();
        session::on_connected(&root, move || refresh());
    }
    {
        let section = section.clone();
        parts::poll(&root, POLL_S, POLL_MAX_S, move || {
            let s = section.get();
            async move { if s == 1 { store::refresh_datasets().await } else { store::refresh_storage().await } }
        });
    }
    store::follow_scans(&root);
    render();
    root.upcast()
}

fn render_tab(win: &Window, section: usize, body: &gtk::Box, empty_holder: &gtk::Box, stack: &gtk::Stack, stale: &gtk::Box) {
    let access = session::access();
    let server_name = session::active().map(|s| s.name).unwrap_or_default();
    let st = store::storage();
    let ds = store::datasets();
    let (err, updated_at) = if section == 1 { (ds.error.clone(), ds.updated_at) } else { (st.error.clone(), st.updated_at) };

    clear(stale);
    // The connection banner already says what's wrong when the server can't be used at all.
    if access.connected || access.error.is_none() {
        if let Some(e) = err.filter(|_| updated_at > 0) {
            let s = section;
            stale.append(&parts::stale_banner(updated_at, &anyhow::Error::new(e), move || {
                crate::rt::spawn_local(async move {
                    if s == 1 {
                        store::refresh_datasets().await;
                    } else {
                        store::refresh_storage().await;
                    }
                });
            }));
        }
    }

    let show_empty = |icon: &str, title: &str, text: &str| {
        clear(empty_holder);
        let e = widgets::empty(icon, title, Some(text));
        e.set_vexpand(true);
        empty_holder.append(&e);
        stack.set_visible_child_name("empty");
    };
    let loading_title = |busy: bool| if access.loading || busy { t("Loading…") } else { t("Not loaded yet") };
    let loading_body = f("The pools and disks of {a0} show up here.", &[("a0", &server_name)]);

    if section == 1 {
        if ds.updated_at == 0 {
            return show_empty("folder-symbolic", loading_title(ds.loading), &loading_body);
        }
        if ds.data.is_empty() {
            return show_empty("folder-symbolic", t("No datasets"), t("Create a pool in the TrueNAS web UI first."));
        }
        clear(body);
        // One card per pool, the datasets in path order.
        let mut pools: Vec<(String, Vec<&crate::api::storage::datasets::DatasetInfo>)> = vec![];
        for d in &ds.data {
            match pools.iter_mut().find(|(p, _)| *p == d.pool) {
                Some((_, list)) => list.push(d),
                None => pools.push((d.pool.clone(), vec![d])),
            }
        }
        for (_, list) in pools {
            let l = card_list();
            for d in list {
                let (w, id) = (win.clone(), d.id.clone());
                l.append(&common::dataset_row(d, d.depth(), move || open_dataset(&w, &id)));
            }
            body.append(&l);
        }
        stack.set_visible_child_name("list");
        return;
    }

    if st.updated_at == 0 {
        return show_empty("drive-multidisk-symbolic", loading_title(st.loading), &loading_body);
    }
    if section == 0 {
        if st.data.pools.is_empty() {
            return show_empty("drive-multidisk-symbolic", t("No pools"), t("This TrueNAS has no pools yet, or your user can't see them."));
        }
        clear(body);
        let warn = prefs::load().pool_warn_percent;
        for pool in &st.data.pools {
            body.append(&pool_card(win, pool, warn));
        }
        stack.set_visible_child_name("list");
        return;
    }
    if st.data.disks.is_empty() {
        return show_empty("drive-harddisk-symbolic", t("No disks"), t("No disks were reported, or your user can't see them."));
    }
    clear(body);
    let l = card_list();
    for d in &st.data.disks {
        l.append(&disk_row(win, d, st.data.temps.get(&d.name).copied()));
    }
    body.append(&l);
    stack.set_visible_child_name("list");
}

/// "2 × MIRROR, RAIDZ1": the data vdevs by type, in the order they come.
fn layout(pool: &PoolDetail) -> String {
    let mut by_type: Vec<(String, usize)> = vec![];
    for v in pool.group("data") {
        match by_type.iter_mut().find(|(k, _)| *k == v.kind) {
            Some((_, n)) => *n += 1,
            None => by_type.push((v.kind.clone(), 1)),
        }
    }
    by_type.into_iter().map(|(k, n)| if n > 1 { format!("{n} × {k}") } else { k }).collect::<Vec<_>>().join(", ")
}

/// The pool's health dot: a pool that's online but not healthy shows as degraded.
pub(crate) fn pool_dot_kind(info: &crate::api::storage::PoolInfo) -> &'static str {
    if info.is_online() && !info.healthy { zfs_kind("DEGRADED") } else { zfs_kind(&info.status) }
}

fn pool_card(win: &Window, pool: &PoolDetail, warn: u32) -> gtk::Button {
    let info = &pool.info;
    let b = gtk::Button::builder().css_classes(["ctrl-card", "card-margin", "storage-pool-card"]).build();
    let col = gtk::Box::new(gtk::Orientation::Vertical, 8);
    let head = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    head.append(&zfs_dot(pool_dot_kind(info), true));
    let name = gtk::Label::builder().label(&info.name).xalign(0.0).hexpand(true).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).lines(3).ellipsize(gtk::pango::EllipsizeMode::End).css_classes(["title-2"]).build();
    head.append(&name);
    let status = if info.is_online() && info.healthy { t("Healthy").to_string() } else { info.status.clone() };
    head.append(&gtk::Label::builder().label(&status).css_classes(["dim-label", "heading"]).build());
    head.append(&gtk::Image::from_icon_name("go-next-symbolic"));
    // (In large text the state beside it leaves a pool's name little room: smaller letters, "backup" broke in two.)
    crate::ui::fit::when_sized(&name, |l, width| {
        let mut beside = 0;
        let mut w = l.parent().and_then(|p| p.first_child());
        while let Some(c) = w {
            if c != *l.upcast_ref::<gtk::Widget>() {
                beside += c.measure(gtk::Orientation::Horizontal, -1).1 + 10;
            }
            w = c.next_sibling();
        }
        widgets::word_fits(l, width - 72 - beside);
    });
    col.append(&head);
    col.append(&parts::usage_bar(info.used_fraction(), warn));
    let mut usage = f(
        "{a0} used of {a1}  ·  {a2} free",
        &[("a0", &crate::fmt::bytes(info.allocated)), ("a1", &crate::fmt::bytes(info.size)), ("a2", &crate::fmt::bytes(info.free))],
    );
    if let Some(fr) = info.used_fraction() {
        usage.push_str(SEP);
        usage.push_str(&f("{a0}%", &[("a0", &crate::fmt::percent(fr))]));
    }
    col.append(&caption(&usage));
    let mut facts: Vec<String> = vec![];
    let l = layout(pool);
    if !l.trim().is_empty() {
        facts.push(l);
    }
    let disks = pool.all_disks().len() as i64;
    if disks > 0 {
        facts.push(p("{n} disk", "{n} disks", disks, &[]));
    }
    if let Some(s) = info.scan.as_ref().filter(|s| s.is_running()) {
        let pct = s.percentage as i64;
        facts.push(if s.is_scrub() { f("Scrub {a0}%", &[("a0", &pct)]) } else { f("Resilver {a0}%", &[("a0", &pct)]) });
    }
    if !facts.is_empty() {
        col.append(&caption(&facts.join(SEP)));
    }
    b.set_child(Some(&col));
    let (w, id) = (win.clone(), info.id);
    b.connect_clicked(move |_| open_pool(&w, id));
    b
}

fn disk_row(win: &Window, d: &DiskInfo, temp: Option<f64>) -> adw::ActionRow {
    let title = [d.name.as_str(), d.model.as_str()].iter().filter(|s| !s.trim().is_empty()).cloned().collect::<Vec<_>>().join(SEP);
    let kind = common::disk_kind(d);
    let place = match &d.pool {
        Some(p) => f("In {a0}", &[("a0", p)]),
        None => t("Not in a pool").to_string(),
    };
    let sub = [kind, place].into_iter().filter(|s| !s.trim().is_empty()).collect::<Vec<_>>().join(SEP);
    let r = adw::ActionRow::builder().title(glib::markup_escape_text(&title)).subtitle(glib::markup_escape_text(&sub)).activatable(true).build();
    r.set_title_lines(3);
    if let Some(c) = temp {
        let l = gtk::Label::builder().label(common::format_temp(c)).css_classes(["heading", "numeric"]).build();
        let class = common::temp_class(Some(c));
        if !class.is_empty() {
            l.add_css_class(class);
        }
        r.add_suffix(&l);
    }
    r.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
    let (w, name) = (win.clone(), d.name.clone());
    r.connect_activated(move |_| open_disk(&w, &name));
    r
}

/// Opens one of this area's screens from a target like "pool/1"; false when it isn't one of them.
/// See the module documentation for the paths.
pub fn open_target(win: &Window, parts: &[&str]) -> bool {
    let joined = parts.join("/");
    let (path, action) = match joined.split_once(':') {
        Some((p, a)) => (p.to_string(), Some(a.to_string())),
        None => (joined, None),
    };
    let segs: Vec<&str> = path.split('/').collect();
    match segs.as_slice() {
        ["storage", section] => {
            let i = match *section {
                "datasets" => 1,
                "disks" => 2,
                _ => 0,
            };
            win.select_tab("storage");
            if let Some(f) = SECTION.with(|s| s.borrow().clone()) {
                f(i);
            }
            true
        }
        ["pool", id] => match id.parse::<i64>() {
            Ok(id) => {
                pool::open(win, id, action.as_deref());
                true
            }
            Err(_) => false,
        },
        ["disk", name] if !name.is_empty() => {
            disk::open(win, name, action.as_deref());
            true
        }
        ["dataset", rest @ ..] if !rest.is_empty() && !rest[0].is_empty() => {
            dataset::open(win, &rest.join("/"), action.as_deref());
            true
        }
        _ => false,
    }
}

/// The pool page (PoolScreen.kt).
pub fn open_pool(win: &Window, id: i64) {
    pool::open(win, id, None);
}

/// The disk page (DiskScreen.kt).
pub fn open_disk(win: &Window, name: &str) {
    disk::open(win, name, None);
}

/// The dataset page (DatasetScreen.kt), by dataset id ("tank/media").
pub fn open_dataset(win: &Window, id: &str) {
    dataset::open(win, id, None);
}
