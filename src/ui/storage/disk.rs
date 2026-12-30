// SPDX-License-Identifier: GPL-3.0-only
//! One disk (DiskScreen.kt): what it is, where it's used, its temperature, temperature and speed
//! graphs, and its SMART health: self-tests and attributes on TrueNAS 25.04, SMART alerts on 25.10
//! and newer (which don't report SMART details through their API).

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use serde_json::json;

use super::common::{self, Page, SEP, box_row, caption, padded};
use super::store;
use crate::api::storage::{self, DiskInfo, Graph, GraphRange, SmartAttribute, SmartInfo, TempStats};
use crate::api::J;
use crate::data::session;
use crate::i18n::{f, t};
use crate::ui::window::Window;
use crate::ui::{parts, widgets};

/// An alert that mentions this disk (25.10 and newer).
#[derive(Clone, PartialEq)]
struct DiskAlert {
    level: String,
    text: String,
}

#[derive(Default)]
struct Extra {
    stats: Option<TempStats>,
    temp_graph: Option<Graph>,
    io_graph: Option<Graph>,
    graphs_loaded: bool,
    attributes: Option<Vec<SmartAttribute>>,
    alerts: Vec<DiskAlert>,
}

struct State {
    win: Window,
    name: String,
    page: Page,
    show_serial: Cell<bool>,
    range: Cell<GraphRange>,
    extra: RefCell<Extra>,
    /// Counts graph loads, so an older answer for another range doesn't replace a newer one.
    graph_gen: Cell<u64>,
    shown: RefCell<Option<(Option<DiskInfo>, Option<f64>, Option<SmartInfo>, bool)>>,
}

pub fn open(win: &Window, name: &str, action: Option<&str>) {
    let page = Page::new(win, name, || store::refresh_storage_soon());
    let me = Rc::new(State {
        win: win.clone(),
        name: name.to_string(),
        page,
        show_serial: Cell::new(false),
        range: Cell::new(GraphRange::Day),
        extra: RefCell::new(Extra::default()),
        graph_gen: Cell::new(0),
        shown: RefCell::new(None),
    });
    {
        let w = Rc::downgrade(&me);
        store::watch_storage(&me.page.page, move || {
            if let Some(me) = w.upgrade() {
                render(&me, false);
            }
        });
    }
    {
        let w = Rc::downgrade(&me);
        session::watch_access(&me.page.page, move || {
            if let Some(me) = w.upgrade() {
                render(&me, true);
            }
        });
    }
    {
        let w = Rc::downgrade(&me);
        session::on_connected(&me.page.page, move || {
            if let Some(me) = w.upgrade() {
                load_extra(&me);
            }
        });
    }
    unsafe { me.page.page.set_data("storage-disk-state", me.clone()) };
    render(&me, true);
    if store::storage().updated_at == 0 {
        store::refresh_storage_soon();
    }
    load_extra(&me);
    win.push(&me.page.page);
    if action == Some("attributes") {
        load_attributes(&me);
    }
}

fn redraw(me: &Rc<State>) {
    render(me, true);
}

/// Week statistics, graphs and (25.10+) the alerts that mention this disk.
fn load_extra(me: &Rc<State>) {
    let (Some(caps), Ok(c)) = (session::caps(), session::require()) else { return };
    let name = me.name.clone();
    {
        let (me, c, caps, name) = (me.clone(), c.clone(), caps.clone(), name.clone());
        crate::rt::spawn_local(async move {
            let stats = crate::rt::run(async move { storage::temp_stats(&c, &caps, &name, 7).await }).await;
            me.extra.borrow_mut().stats = stats;
            redraw(&me);
        });
    }
    if !caps.has_smart_api() && caps.has("alert.list") {
        let (me, c) = (me.clone(), c.clone());
        crate::rt::spawn_local(async move {
            let r = crate::rt::run(async move { c.call("alert.list", json!([])).await }).await;
            if let Ok(list) = r {
                me.extra.borrow_mut().alerts = list
                    .arr()
                    .iter()
                    .filter(|a| !a.g("dismissed").b().unwrap_or(false))
                    .map(|a| DiskAlert { level: a.g("level").st(), text: alert_text(&a.g("formatted").s().or(a.g("text").s()).unwrap_or("").to_string()) })
                    .collect();
                redraw(&me);
            }
        });
    }
    load_graphs(me);
}

fn load_graphs(me: &Rc<State>) {
    let (Some(caps), Ok(c)) = (session::caps(), session::require()) else { return };
    let generation = me.graph_gen.get() + 1;
    me.graph_gen.set(generation);
    {
        let mut e = me.extra.borrow_mut();
        e.graphs_loaded = false;
        e.temp_graph = None;
        e.io_graph = None;
    }
    redraw(me);
    let (name, range, me) = (me.name.clone(), me.range.get(), me.clone());
    crate::rt::spawn_local(async move {
        let (t, io) = crate::rt::run(async move {
            let t = storage::disk_graph(&c, &caps, "disktemp", &name, range).await;
            let io = storage::disk_graph(&c, &caps, "disk", &name, range).await;
            (t, io)
        })
        .await;
        if me.graph_gen.get() != generation {
            return;
        }
        {
            let mut e = me.extra.borrow_mut();
            e.temp_graph = t;
            e.io_graph = io;
            e.graphs_loaded = true;
        }
        redraw(&me);
    });
}

fn load_attributes(me: &Rc<State>) {
    let Ok(c) = session::require() else { return };
    let (name, me) = (me.name.clone(), me.clone());
    crate::rt::spawn_local(async move {
        match crate::rt::run(async move { storage::smart_attributes(&c, &name).await }).await {
            Ok(list) => {
                me.extra.borrow_mut().attributes = Some(list);
                redraw(&me);
            }
            Err(e) => me.win.toast(&crate::ui::util::humanize(&anyhow::Error::new(e))),
        }
    });
}

/// Alert text without its bits of HTML (AlertText.kt).
fn alert_text(raw: &str) -> String {
    if !raw.contains('<') && !raw.contains('&') {
        return raw.trim().to_string();
    }
    let mut out = String::new();
    let mut rest = raw;
    while let Some(i) = rest.find('<') {
        out.push_str(&rest[..i]);
        let Some(j) = rest[i..].find('>') else {
            rest = &rest[i..];
            break;
        };
        let tag = rest[i + 1..i + j].trim().to_lowercase();
        if tag.starts_with("br") || tag == "p" || tag == "/p" {
            out.push('\n');
        }
        rest = &rest[i + j + 1..];
    }
    out.push_str(rest);
    let out = out.replace("&nbsp;", " ").replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&#39;", "'").replace("&amp;", "&").replace('\u{a0}', " ");
    let lines: Vec<&str> = out.lines().map(str::trim).collect();
    let mut joined = lines.join("\n");
    while joined.contains("\n\n\n") {
        joined = joined.replace("\n\n\n", "\n\n");
    }
    joined.trim().to_string()
}

fn render(me: &Rc<State>, force: bool) {
    let st = store::storage();
    let disk = st.data.disks.iter().find(|d| d.name == me.name).cloned();
    let temp = st.data.temps.get(&me.name).copied();
    let smart = st.data.smart.get(&me.name).cloned();
    let key = (disk.clone(), temp, smart.clone(), session::access().connected);
    if !force && me.shown.borrow().as_ref() == Some(&key) {
        return;
    }
    me.shown.replace(Some(key));
    let Some(disk) = disk else {
        me.page.show_empty("drive-harddisk-symbolic", t("Disk not found"), t("It may have been removed. Pull down to refresh the disk list."));
        return;
    };
    let body = me.page.show_body();
    let extra = me.extra.borrow();
    body.append(&facts(me, &disk, temp, extra.stats.as_ref()));
    body.append(&graphs(me, &extra));
    let caps = session::caps();
    if caps.as_ref().is_some_and(|c| c.has_smart_api()) {
        let can_test = caps.as_ref().is_some_and(|c| c.has("smart.test.manual_test")) && session::can_write(&["FULL_ADMIN"]);
        body.append(&smart_section(me, &disk, smart.as_ref(), extra.attributes.as_ref(), can_test));
    } else {
        // TrueNAS 25.10 and newer: SMART only reaches the API as alerts.
        let g = widgets::Group::new(Some(t("S.M.A.R.T."))).with_footer(t(
            "TrueNAS 25.10 and newer don't report S.M.A.R.T. details through their API. TrueNAS still checks the disks itself, and any problem it finds shows up as an alert, listed here.",
        ));
        let related: Vec<&DiskAlert> = extra.alerts.iter().filter(|a| a.text.contains(&me.name) || (!disk.serial.trim().is_empty() && a.text.contains(&disk.serial))).collect();
        if related.is_empty() {
            g.add(&widgets::row(t("No S.M.A.R.T. alerts for this disk"), None, None));
        } else {
            for a in related {
                let r = widgets::row(&a.text, None, None);
                let (icon, class, label) = match a.level.to_uppercase().as_str() {
                    "ERROR" | "CRITICAL" | "ALERT" | "EMERGENCY" => ("dialog-error-symbolic", "error-text", t("Critical")),
                    "WARNING" => ("dialog-warning-symbolic", "warning-text", t("Warning")),
                    _ => ("dialog-information-symbolic", "dim-label", t("Info")),
                };
                let img = gtk::Image::from_icon_name(icon);
                img.add_css_class(class);
                img.set_tooltip_text(Some(label));
                r.add_prefix(&img);
                r.set_title_lines(0);
                g.add(&r);
            }
        }
        body.append(&g.root);
    }
}

fn facts(me: &Rc<State>, d: &DiskInfo, temp: Option<f64>, stats: Option<&TempStats>) -> gtk::Box {
    let g = widgets::Group::new(None);
    g.add(&widgets::row(t("Model"), Some(if d.model.trim().is_empty() { t("—") } else { &d.model }), None));
    if !d.serial.trim().is_empty() {
        let shown = me.show_serial.get();
        let r = widgets::row(t("Serial number"), Some(&if shown { d.serial.clone() } else { common::short_serial(&d.serial) }), None);
        let toggle = {
            let w = Rc::downgrade(me);
            move || {
                if let Some(me) = w.upgrade() {
                    me.show_serial.set(!me.show_serial.get());
                    redraw(&me);
                }
            }
        };
        let toggle = Rc::new(toggle);
        let b = gtk::Button::builder().label(if shown { t("Hide") } else { t("Show") }).css_classes(["flat"]).valign(gtk::Align::Center).build();
        {
            let tg = toggle.clone();
            b.connect_clicked(move |_| tg());
        }
        r.add_suffix(&b);
        r.set_activatable(true);
        r.connect_activated(move |_| toggle());
        g.add(&r);
    }
    let kind = common::disk_kind(d);
    g.add(&widgets::row(t("Type and size"), Some(if kind.trim().is_empty() { t("—") } else { &kind }), None));
    match &d.pool {
        Some(pool) => {
            let (w, pool2) = (me.win.clone(), pool.clone());
            g.add(&widgets::nav_row(t("Pool"), Some(pool), None, move || {
                if let Some(p) = store::storage().data.pools.iter().find(|p| p.info.name == pool2) {
                    super::open_pool(&w, p.info.id);
                }
            }));
        }
        None => g.add(&widgets::row(t("Pool"), Some(t("Not in a pool")), None)),
    }
    let mut lines = vec![temp.map(common::format_temp).unwrap_or_else(|| t("Not reported").to_string())];
    if let Some(s) = stats {
        let fm = |v: Option<f64>| v.map(common::format_temp).unwrap_or_else(|| "—".into());
        lines.push(f("Last 7 days: lowest {a0}, average {a1}, highest {a2}", &[("a0", &fm(s.min)), ("a1", &fm(s.avg)), ("a2", &fm(s.max))]));
    }
    let tr = widgets::row(t("Temperature"), Some(&lines.join("\n")), None);
    common::title_class(&tr, common::temp_class(temp));
    g.add(&tr);
    if !d.devname.trim().is_empty() || !d.bus.trim().is_empty() {
        let dev = [d.devname.as_str(), d.bus.as_str()].iter().filter(|s| !s.trim().is_empty()).cloned().collect::<Vec<_>>().join(SEP);
        g.add(&widgets::row(t("Device"), Some(&dev), None));
    }
    g.root
}

fn graphs(me: &Rc<State>, e: &Extra) -> gtk::Box {
    let g = widgets::Group::new(Some(t("Graphs")));
    let b = padded(12);
    let ranges = GraphRange::ALL
        .iter()
        .map(|r| {
            let label = match r {
                GraphRange::Hour => t("Hour"),
                GraphRange::Day => t("Day"),
                GraphRange::Week => t("Week"),
                GraphRange::Month => t("Month"),
            };
            (*r, label.to_string())
        })
        .collect();
    let w = Rc::downgrade(me);
    let chips = widgets::chips(ranges, Some(me.range.get()), move |r| {
        if let Some(me) = w.upgrade() {
            if me.range.get() != r {
                me.range.set(r);
                load_graphs(&me);
            }
        }
    });
    if let Some(inner) = chips.child().and_then(|c| c.first_child().or(Some(c))) {
        inner.set_margin_start(0);
        inner.set_margin_end(0);
    }
    b.append(&chips);
    if let Some(tg) = &e.temp_graph {
        b.append(&gtk::Label::builder().label(t("Temperature")).xalign(0.0).css_classes(["heading"]).build());
        b.append(&parts::line_chart(tg.times.clone(), vec![parts::Series { label: t("Temperature").into(), values: tg.nth(0) }], common::format_temp, None));
    }
    if let Some(io) = &e.io_graph {
        b.append(&gtk::Label::builder().label(t("Read and write")).xalign(0.0).css_classes(["heading"]).build());
        let reads = io.get("reads").cloned().unwrap_or_else(|| io.nth(0));
        let writes = io.get("writes").cloned().unwrap_or_else(|| io.nth(1));
        b.append(&parts::line_chart(
            io.times.clone(),
            vec![parts::Series { label: t("Read").into(), values: reads }, parts::Series { label: t("Write").into(), values: writes }],
            // TrueNAS reports disk I/O in KiB/s.
            |v| f("{a0}/s", &[("a0", &crate::fmt::bytes((v * 1024.0) as i64))]),
            None,
        ));
    }
    if e.temp_graph.is_none() && e.io_graph.is_none() {
        b.append(&caption(if e.graphs_loaded { t("TrueNAS has no graphs for this disk.") } else { t("Loading…") }));
    }
    g.add(&box_row(&b));
    g.root
}

fn smart_section(me: &Rc<State>, d: &DiskInfo, info: Option<&SmartInfo>, attributes: Option<&Vec<SmartAttribute>>, can_test: bool) -> gtk::Box {
    let g = widgets::Group::new(Some(t("S.M.A.R.T.")));
    let b = padded(8);
    let tests = info.map(|i| i.tests.as_slice()).unwrap_or(&[]);
    if let Some(p) = info.and_then(|i| i.running_progress) {
        b.append(&gtk::Label::builder().label(f("Self-test running ({a0}%)", &[("a0", &p)])).xalign(0.0).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).css_classes(["heading"]).build());
    }
    if let Some(h) = tests.iter().filter_map(|t| t.lifetime).max() {
        b.append(&widgets::text(&f("Powered on for {a0} hours", &[("a0", &h)]), &[]));
    }
    if tests.is_empty() {
        b.append(&caption(t("No self-tests have run on this disk.")));
    } else {
        for test in tests.iter().take(8) {
            let col = gtk::Box::new(gtk::Orientation::Vertical, 0);
            col.append(&widgets::text(&test.description, &[]));
            let mut parts_ = vec![test.status_text.clone()];
            if let Some(h) = test.lifetime {
                parts_.push(f("at {a0} hours", &[("a0", &h)]));
            }
            let critical = !matches!(test.status.as_str(), "SUCCESS" | "RUNNING" | "ABORTED");
            col.append(&widgets::text(&parts_.join(SEP), &["caption", if critical { "error-text" } else { "dim-label" }]));
            b.append(&col);
        }
    }
    if can_test {
        // (On two lines when they don't fit beside each other.)
        let row = adw::WrapBox::builder().child_spacing(8).line_spacing(8).build();
        for (kind, label) in [("SHORT", t("Short test")), ("LONG", t("Long test"))] {
            let (me2, d2) = (me.clone(), d.clone());
            row.append(&common::outlined(label, None, move || ask_test(&me2, &d2, kind)));
        }
        b.append(&row);
    }
    match attributes {
        None => {
            let w = Rc::downgrade(me);
            let btn = gtk::Button::builder().label(t("Show attributes")).css_classes(["flat"]).halign(gtk::Align::Start).build();
            btn.connect_clicked(move |_| {
                if let Some(me) = w.upgrade() {
                    load_attributes(&me);
                }
            });
            b.append(&btn);
        }
        Some(list) if list.is_empty() => b.append(&caption(t("This disk reports no attributes."))),
        Some(list) => {
            for a in list {
                let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
                let name = [a.id.map(|i| i.to_string()), Some(a.name.clone())].into_iter().flatten().collect::<Vec<_>>().join(" ");
                row.append(&gtk::Label::builder().label(&name).xalign(0.0).hexpand(true).wrap(true).css_classes(["caption"]).build());
                row.append(&gtk::Label::builder().label(&a.raw).xalign(1.0).css_classes(["caption", "dim-label", "numeric"]).build());
                b.append(&row);
            }
        }
    }
    g.add(&box_row(&b));
    g.root
}

fn ask_test(me: &Rc<State>, d: &DiskInfo, kind: &'static str) {
    let long = kind == "LONG";
    let title = if long { f("Run a long test on {a0}?", &[("a0", &me.name)]) } else { f("Run a short test on {a0}?", &[("a0", &me.name)]) };
    let body = if long {
        t("The disk reads its whole surface. It keeps working, but the test takes hours and slows the disk down.")
    } else {
        t("The disk checks itself for a couple of minutes while it keeps working normally.")
    };
    let (me2, ident) = (me.clone(), d.identifier.clone());
    widgets::confirm(&me.win, &title, Some(body), t("Run test"), false, move || {
        let Ok(c) = session::require() else { return };
        let (ident, win) = (ident.clone(), me2.win.clone());
        crate::rt::spawn_local(async move {
            match crate::rt::run(async move { storage::run_smart_test(&c, &ident, kind).await }).await {
                Ok(()) => {
                    store::refresh_storage().await;
                    win.toast(t("Test started"));
                }
                Err(e) => win.toast(&crate::ui::util::humanize(&anyhow::Error::new(e))),
            }
        });
    });
}

