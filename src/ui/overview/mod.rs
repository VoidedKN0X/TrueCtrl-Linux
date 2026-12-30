// SPDX-License-Identifier: GPL-3.0-only
//! The Overview tab (OverviewScreen.kt, AttentionList.kt, AlertsScreen.kt): the system as the headline
//! (online or offline, version and uptime), the CPU load as the hero card with its live history,
//! memory and storage, live graphs and ARC, then what needs attention, the pools and the alerts line.
//! Read every 30 seconds while on screen; the last state stays on screen, marked as out of date, when
//! TrueNAS can't be reached.

pub mod store;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;

use crate::api::overview::{AlertInfo, AttentionItem, PoolInfo, Severity, SystemInfo, TaskKind};
use crate::data::{prefs, session};
use crate::fmt;
use crate::i18n::{f, p, t};
use crate::ui::parts::{self, Series};
use crate::ui::widgets::{self, BOTTOM_CLEARANCE};
use crate::ui::window::Window;

const POLL_S: u32 = 30;
const COLLAPSED_COUNT: usize = 5;

/// Targets: "alerts" (the alerts screen).
pub fn open_target(win: &Window, parts: &[&str]) -> bool {
    if parts[0] == "alerts" {
        open_alerts(win);
        return true;
    }
    false
}

pub fn tab(win: &Window, header: &adw::HeaderBar) -> gtk::Widget {
    let outer = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let banner = gtk::Box::new(gtk::Orientation::Vertical, 0);
    outer.append(&banner);
    let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
    body.set_margin_bottom(BOTTOM_CLEARANCE);
    outer.append(&widgets::scroll(&body));
    let expanded = Rc::new(Cell::new(false));
    let render: Rc<dyn Fn()> = {
        let (win, banner, body, expanded) = (win.clone(), banner.clone(), body.clone(), expanded.clone());
        Rc::new(move || render(&win, &banner, &body, &expanded))
    };
    {
        let r = render.clone();
        store::watch(&body, move || r());
    }
    {
        let r = render.clone();
        session::watch_access(&body, move || r());
    }
    {
        let r = render.clone();
        prefs::watch(&body, move |_| r());
    }
    {
        let r = render.clone();
        session::watch_active(&body, move || {
            r();
            refresh_now(true);
        });
    }
    session::on_connected(&body, || refresh_now(false));
    let refresh = widgets::icon_button("view-refresh-symbolic", t("Retry"), |_| {
        if !session::access().connected {
            session::reconnect();
        }
        refresh_now(true);
    });
    header.pack_end(&refresh);
    render();
    parts::poll(&body, POLL_S, 60, || store::refresh(false));
    // Live CPU, memory, ARC and network while the Overview is on screen.
    let live: Rc<RefCell<Option<crate::rt::TaskGuard>>> = Rc::new(RefCell::new(None));
    {
        let live = live.clone();
        body.connect_map(move |_| {
            live.replace(store::follow_realtime());
        });
    }
    {
        let live2 = live.clone();
        body.connect_unmap(move |_| {
            live2.replace(None);
        });
    }
    {
        // A new connection (or server): follow its live numbers instead.
        let (live, b) = (live.clone(), body.clone());
        session::on_connected(&body, move || {
            if b.is_mapped() {
                live.replace(store::follow_realtime());
            }
        });
    }
    outer.upcast()
}

fn refresh_now(force: bool) {
    crate::rt::spawn_local(async move {
        store::refresh(force).await;
    });
}

fn clear(b: &gtk::Box) {
    while let Some(c) = b.first_child() {
        b.remove(&c);
        crate::ui::release::removed(&c);
    }
}

fn render(win: &Window, banner: &gtk::Box, body: &gtk::Box, expanded: &Rc<Cell<bool>>) {
    let st = store::state();
    let access = session::access();
    let pr = prefs::load();
    let server = session::active();
    clear(banner);
    clear(body);
    if !access.connected && access.error.is_some() {
        banner.append(&parts::connection_banner(win));
    } else if let (Some(e), true) = (st.error.clone(), st.updated_at > 0) {
        banner.append(&parts::stale_banner(st.updated_at / 1000, &anyhow::Error::new(e), || refresh_now(true)));
    }
    let server_name = server.as_ref().map(|s| s.display_name()).unwrap_or_default();
    if st.updated_at == 0 {
        let title = if access.loading || st.loading { t("Loading…") } else { t("Not loaded yet") };
        body.append(&widgets::empty("preferences-system-notifications-symbolic", title, Some(&f("Your pools, alerts and system health on {a0} show up here.", &[("a0", &server_name)]))));
        return;
    }
    let snap = &st.snapshot;
    let info: Option<SystemInfo> = snap.info.clone().or_else(|| access.info.as_ref().and_then(SystemInfo::from));
    body.append(&headline(info.as_ref(), &server_name, access.connected));
    body.append(&system_card(win, info.as_ref(), &snap.pools, access.connected, pr.pool_warn_percent));
    let items = crate::api::overview::attention(snap, pr.pool_warn_percent, fmt::now_ms(), pr.backup_max_age_days);
    body.append(&attention_card(win, &items, &server_name, snap.incomplete, expanded, banner, body));
    if !snap.pools.is_empty() {
        body.append(&pools_card(win, &snap.pools, pr.pool_warn_percent));
    }
    let active = snap.alerts.iter().filter(|a| !a.dismissed).count();
    body.append(&alerts_line(win, active, snap.alerts.len() - active));
}

/// The system name as the big headline, with its state above and version and uptime below.
fn headline(info: Option<&SystemInfo>, server_name: &str, live: bool) -> gtk::Box {
    let b = gtk::Box::new(gtk::Orientation::Vertical, 6);
    b.add_css_class("ov-head");
    b.append(&widgets::label(if live { t("System · online") } else { t("System · offline") }));
    let name = info.map(|i| i.hostname.clone()).filter(|h| !h.is_empty()).unwrap_or_else(|| if server_name.is_empty() { t("System").to_string() } else { server_name.to_string() });
    let title = gtk::Label::builder().label(&name).xalign(0.0).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).lines(3).ellipsize(gtk::pango::EllipsizeMode::End).css_classes(["ov-display"]).build();
    // (A name that alone is wider than the page gets smaller letters in large text: "truenas" broke in two.)
    crate::ui::fit::when_sized(&title, |l, width| crate::ui::widgets::word_fits(l, width - 40));
    b.append(&title);
    if let Some(i) = info {
        // Keeps counting from when it was read, so a cached value still makes sense.
        let up = i.uptime_seconds + if live { ((fmt::now_ms() - i.read_at_ms).max(0)) / 1000 } else { 0 };
        let mut meta = vec![];
        if !i.version.is_empty() {
            meta.push(i.version.trim_start_matches("TrueNAS-").to_string());
        }
        if i.uptime_seconds > 0 {
            meta.push(f("up {a0}", &[("a0", &fmt::uptime(up))]));
        }
        if !meta.is_empty() {
            b.append(&gtk::Label::builder().label(meta.join(" · ")).xalign(0.0).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).lines(3).ellipsize(gtk::pango::EllipsizeMode::End).css_classes(["mono", "muted"]).build());
        }
    }
    b
}

thread_local! {
    /// The ring's fill on screen, so a rebuilt ring moves on from it instead of starting from empty.
    static RING_SHOWN: Cell<f64> = const { Cell::new(0.0) };
}

/// The CPU load as one glowing ring (CtrlHeroRing), the number inside: 236 by 236 with an 18 wide
/// stroke, a sweep from the accent to a lighter tint and back over a soft glow, filling up over
/// 0.9 s and then moving to each new value in a few steps.
fn cpu_ring(value: Option<f64>) -> gtk::Overlay {
    const SIZE: i32 = 236;
    const STROKE: f64 = 18.0;
    let target = (value.unwrap_or(0.0) / 100.0).clamp(0.0, 1.0);
    let area = gtk::DrawingArea::builder().content_width(SIZE).content_height(SIZE).halign(gtk::Align::Center).build();
    let from = RING_SHOWN.with(|r| r.get());
    let shown = Rc::new(Cell::new(from));
    let sh = shown.clone();
    let sg = shown.clone();
    area.set_draw_func(move |_, cr, w, h| {
        let pal = crate::theme::palette();
        let size = w.min(h) as f64;
        let (cx, cy) = (w as f64 / 2.0, h as f64 / 2.0);
        let r = size / 2.0 - (STROKE / 2.0 + 8.0);
        let set = |c: crate::theme::Rgb, a: f64| cr.set_source_rgba(c.0 as f64, c.1 as f64, c.2 as f64, a);
        set(pal.ring_track, 1.0);
        cr.set_line_width(STROKE);
        cr.arc(cx, cy, r, 0.0, std::f64::consts::TAU);
        let _ = cr.stroke();
        let sweep = sh.get() * std::f64::consts::TAU;
        if sweep <= 0.0 {
            return;
        }
        let start = -std::f64::consts::FRAC_PI_2;
        let light = pal.glow.lerp(crate::theme::Rgb(1.0, 1.0, 1.0), 0.45);
        // Drawn in short pieces so the colour runs along the ring: accent, lighter halfway round, accent.
        cr.set_line_width(STROKE);
        let n = ((sweep / std::f64::consts::TAU) * 120.0).ceil().max(1.0) as usize;
        for i in 0..n {
            let a0 = start + sweep * i as f64 / n as f64;
            let a1 = start + sweep * (i + 1) as f64 / n as f64;
            let pos = ((a0 + a1) / 2.0 - start) / std::f64::consts::TAU;
            let f = 1.0 - (pos * 2.0 - 1.0).abs();
            set(pal.glow.lerp(light, f as f32), 1.0);
            cr.set_line_cap(if i > 0 && i + 1 < n { gtk::cairo::LineCap::Butt } else { gtk::cairo::LineCap::Round });
            cr.arc(cx, cy, r, a0, a1 + 0.002);
            let _ = cr.stroke();
        }
    });
    crate::theme::redraw_on_change(&area);
    // Fills up over 900 ms the first time, like the Android ring. After that a new load comes in every 2 s:
    // moving there at every frame kept the screen drawing almost half the time (a third of a core), so
    // a small move is drawn at once and a bigger one takes six steps.
    if (target - from).abs() > 0.0005 {
        let a2 = area.downgrade();
        let go = move |p: f64| {
            let v = from + (target - from) * (1.0 - (1.0 - p).powi(3));
            shown.set(v);
            RING_SHOWN.with(|r| r.set(v));
            if let Some(a) = a2.upgrade() {
                a.queue_draw();
            }
        };
        if from <= 0.0 {
            let begin = std::time::Instant::now();
            area.add_tick_callback(move |_, _| {
                let p = (begin.elapsed().as_secs_f64() / 0.9).min(1.0);
                go(p);
                if p >= 1.0 { glib::ControlFlow::Break } else { glib::ControlFlow::Continue }
            });
        } else if (target - from).abs() < 0.08 {
            go(1.0);
        } else {
            let (step, alive) = (Cell::new(0u32), area.downgrade());
            glib::timeout_add_local(std::time::Duration::from_millis(70), move || {
                // Built again meanwhile (a newer load came in): that ring goes on from here.
                if alive.upgrade().is_none_or(|a| a.root().is_none()) {
                    return glib::ControlFlow::Break;
                }
                step.set(step.get() + 1);
                go(step.get() as f64 / 6.0);
                if step.get() >= 6 { glib::ControlFlow::Break } else { glib::ControlFlow::Continue }
            });
        }
    }
    let o = gtk::Overlay::new();
    // The glow (CtrlHeroRing): the lit arc at 55% (35% in light mode) under the ring, blurred 14 like
    // Compose's blur(14.dp) (glow.rs).
    let glow = crate::ui::glow::Glow::new(&crate::ui::flat::Flat::new(&area), 14.0, move |cr, w, h| {
        let sweep = sg.get() * std::f64::consts::TAU;
        if sweep <= 0.0 {
            return;
        }
        let pal = crate::theme::palette();
        let c = pal.glow;
        let stroke = STROKE as f64;
        let r = w.min(h) as f64 / 2.0 - (stroke / 2.0 + 8.0);
        let start = -std::f64::consts::FRAC_PI_2;
        cr.set_source_rgba(c.0 as f64, c.1 as f64, c.2 as f64, if pal.dark { 0.55 } else { 0.35 });
        cr.set_line_width(stroke);
        cr.set_line_cap(gtk::cairo::LineCap::Round);
        cr.arc(w as f64 / 2.0, h as f64 / 2.0, r, start, start + sweep);
        let _ = cr.stroke();
    });
    o.set_child(Some(&glow));
    let inner = gtk::Box::new(gtk::Orientation::Vertical, 0);
    inner.set_valign(gtk::Align::Center);
    inner.set_halign(gtk::Align::Center);
    let num = gtk::Label::new(None);
    let shown_text = value.map(|v| (v.clamp(0.0, 100.0).round() as i64).to_string()).unwrap_or_else(|| "—".into());
    num.set_markup(&format!("{shown_text}<span size=\"21pt\" letter_spacing=\"0\">%</span>"));
    num.add_css_class("big-number");
    inner.append(&num);
    inner.append(&gtk::Label::builder().label(t("CPU load")).css_classes(["ctrl-label", "hero-label"]).build());
    o.add_overlay(&inner);
    o.set_halign(gtk::Align::Center);
    o
}

/// The CPU history as thin bars on the hero card; the newest few are solid.
fn cpu_bars(values: Vec<Option<f64>>) -> gtk::DrawingArea {
    let shown: Vec<Option<f64>> = values.iter().rev().take(24).rev().cloned().collect();
    let a = gtk::DrawingArea::builder().content_height(34).hexpand(true).build();
    a.set_draw_func(move |a, cr, w, h| {
        let c = a.color();
        let n = shown.len();
        if n == 0 {
            return;
        }
        let gap = 4.0;
        let bw = ((w as f64 - gap * (n as f64 - 1.0)) / n as f64).max(1.0);
        for (i, v) in shown.iter().enumerate() {
            let fr = (v.unwrap_or(0.0) / 100.0).clamp(0.0, 1.0);
            let bh = (h as f64 * fr).max(2.0);
            let alpha = if i + 4 >= n { 1.0 } else { 0.55 };
            cr.set_source_rgba(c.red() as f64, c.green() as f64, c.blue() as f64, alpha);
            let x = i as f64 * (bw + gap);
            let y = h as f64 - bh;
            let r = 2.0f64.min(bw / 2.0).min(bh / 2.0);
            cr.new_sub_path();
            cr.arc(x + bw - r, y + r, r, -std::f64::consts::FRAC_PI_2, 0.0);
            cr.line_to(x + bw, y + bh);
            cr.line_to(x, y + bh);
            cr.arc(x + r, y + r, r, std::f64::consts::PI, 1.5 * std::f64::consts::PI);
            cr.close_path();
            let _ = cr.fill();
        }
    });
    a
}

/// A metric card: label, the value with "/ total", and a usage bar (CtrlMetricCard).
fn metric_card(label: &str, value: &str, unit: Option<String>, fraction: Option<f64>, warn: u32) -> gtk::Box {
    let c = gtk::Box::new(gtk::Orientation::Vertical, 10);
    c.add_css_class("ctrl-card");
    c.set_hexpand(true);
    c.set_homogeneous(false);
    c.append(&widgets::label(label));
    let v = gtk::Label::builder().xalign(0.0).wrap(true).css_classes(["ov-readout"]).build();
    match unit {
        // Both amounts kept whole; the one place to wrap is before the slash (never "43.0 GiB /" alone).
        Some(u) => {
            let nb = |s: &str| s.replace(' ', "\u{a0}");
            // Large text: a little smaller, so two cards side by side never ask for more than the screen has.
            let size = if gtk::Settings::default().map_or(98304, |s| s.gtk_xft_dpi()) > 118000 { "85%" } else { "100%" };
            v.set_markup(&format!("<span size=\"{size}\">{}</span><span size=\"60%\" alpha=\"60%\"> \u{200b}{}</span>", glib::markup_escape_text(&nb(value)), glib::markup_escape_text(&nb(&u))));
        }
        None => v.set_label(value),
    }
    c.append(&v);
    let bar = parts::usage_bar(fraction, warn);
    bar.add_css_class("plain");
    c.append(&bar);
    c
}

/// The live system block: the CPU hero card with its recent load as bars, memory and storage metric
/// cards, then the trend lines (CPU, memory, network) and ARC / temperature facts. Updated live.
fn system_card(win: &Window, info: Option<&SystemInfo>, pools: &[PoolInfo], live: bool, pool_warn: u32) -> gtk::Box {
    let holder = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let fill = {
        let (holder, win, info, pools) = (holder.clone(), win.clone(), info.cloned(), pools.to_vec());
        move || {
            clear(&holder);
            holder.append(&system_inner(&win, info.as_ref(), &pools, live, pool_warn));
        }
    };
    fill();
    store::watch_live(&holder, fill);
    holder
}

fn system_inner(win: &Window, info: Option<&SystemInfo>, pools: &[PoolInfo], live: bool, pool_warn: u32) -> gtk::Box {
    let rt = store::realtime();
    let b = gtk::Box::new(gtk::Orientation::Vertical, 10);
    b.add_css_class("ov-system");
    // CtrlHeroCard: no box; the ring, the thread count, the load bars and the CPU model, 14 apart.
    let hero = gtk::Box::new(gtk::Orientation::Vertical, 14);
    hero.add_css_class("ov-hero");
    let cpu_now = rt.cpu.iter().rev().flatten().next().copied();
    hero.append(&cpu_ring(cpu_now));
    if let Some(i) = info.filter(|i| i.cores > 0) {
        hero.append(&gtk::Label::builder().label(p("{n} thread", "{n} threads", i.cores, &[])).css_classes(["ctrl-label", "hero-label"]).build());
    }
    if rt.cpu.len() >= 2 {
        hero.append(&cpu_bars(rt.cpu.clone()));
    } else if live {
        hero.append(&gtk::Label::builder().label(t("Waiting for live graphs…")).xalign(0.0).wrap(true).css_classes(["mono"]).build());
    }
    if let Some(i) = info.filter(|i| !i.model.is_empty()) {
        hero.append(&gtk::Label::builder().label(&i.model).xalign(0.0).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).lines(3).ellipsize(gtk::pango::EllipsizeMode::End).css_classes(["mono", "hero-model"]).build());
    }
    b.append(&hero);
    let mem_total = if rt.mem_total > 0 { rt.mem_total } else { info.map(|i| i.physmem).unwrap_or(0) };
    let mem_used = rt.mem_used.iter().rev().flatten().next().copied();
    let mem_fraction = if mem_total > 0 { mem_used.map(|u| u / mem_total as f64) } else { None };
    let pool_size: i64 = pools.iter().map(|p| p.size).sum();
    let pool_used: i64 = pools.iter().map(|p| p.allocated).sum();
    let pool_fraction = if pool_size > 0 { Some(pool_used as f64 / pool_size as f64) } else { None };
    if mem_total > 0 || pool_size > 0 {
        // Large text: under each other; side by side they made every tab wider than the screen.
        let large = gtk::Settings::default().map_or(98304, |s| s.gtk_xft_dpi()) > 98304 * 27 / 20;
        let row = gtk::Box::new(if large { gtk::Orientation::Vertical } else { gtk::Orientation::Horizontal }, 10);
        row.set_homogeneous(true);
        let mem = metric_card(
            t("Memory"),
            &mem_used.map(|u| fmt::bytes(u as i64)).unwrap_or_else(|| fmt::bytes(mem_total)),
            if mem_used.is_some() && mem_total > 0 { Some(f("/ {a0}", &[("a0", &fmt::bytes(mem_total))])) } else { None },
            mem_fraction.or(if mem_total > 0 { Some(0.0) } else { None }),
            pool_warn.max(90),
        );
        row.append(&mem);
        let storage = metric_card(
            t("Storage"),
            &if pool_size > 0 { fmt::bytes(pool_used) } else { "—".into() },
            if pool_size > 0 { Some(f("/ {a0}", &[("a0", &fmt::bytes(pool_size))])) } else { None },
            pool_fraction,
            pool_warn,
        );
        let click = gtk::GestureClick::new();
        let w = win.clone();
        click.connect_released(move |_, _, _, _| w.select_tab("storage"));
        storage.add_controller(click);
        storage.set_cursor_from_name(Some("pointer"));
        row.append(&storage);
        b.append(&row);
    }
    let mut facts = vec![];
    if let Some(arc) = rt.arc_size {
        facts.push(match rt.arc_hit {
            Some(h) => f("ARC {a0}, {a1}% hits", &[("a0", &fmt::bytes(arc)), ("a1", &(h as i64))]),
            None => f("ARC {a0}", &[("a0", &fmt::bytes(arc))]),
        });
    }
    if let Some(tc) = rt.cpu_temp {
        facts.push(f("CPU {a0} °C", &[("a0", &format!("{tc:.0}"))]));
    }
    if rt.cpu.len() >= 2 || !facts.is_empty() {
        let c = gtk::Box::new(gtk::Orientation::Vertical, 12);
        c.add_css_class("ctrl-card");
        if rt.cpu.len() >= 2 {
            c.append(&parts::sparkline(t("CPU, last 2 minutes"), vec![Series { label: t("Usage").into(), values: rt.cpu.clone() }], |v| format!("{}%", v as i64), Some(100.0)));
            if mem_total > 0 {
                c.append(&parts::sparkline(t("Memory, last 2 minutes"), vec![Series { label: t("Used").into(), values: rt.mem_used.clone() }], |v| fmt::bytes(v as i64), Some(mem_total as f64)));
            }
            c.append(&parts::sparkline(
                t("Network, last 2 minutes"),
                vec![Series { label: t("In").into(), values: rt.net_in.clone() }, Series { label: t("Out").into(), values: rt.net_out.clone() }],
                |v| f("{a0}/s", &[("a0", &fmt::bytes(v as i64))]),
                None,
            ));
        }
        if !facts.is_empty() {
            c.append(&gtk::Label::builder().label(facts.join("  ·  ")).xalign(0.0).wrap(true).css_classes(["mono", "muted"]).build());
        }
        b.append(&c);
    }
    b
}

/// TrueNAS service names as people know them.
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

fn task_kind(k: TaskKind) -> &'static str {
    match k {
        TaskKind::Replication => t("Replication"),
        TaskKind::Snapshot => t("Snapshot task"),
        TaskKind::CloudSync => t("Cloud sync"),
        TaskKind::Rsync => t("Rsync"),
    }
}

fn first_line(text: &str) -> String {
    text.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim().to_string()
}

fn title(item: &AttentionItem) -> String {
    match item {
        AttentionItem::Alert(a) => first_line(&crate::api::overview::alert_text(&a.text)),
        AttentionItem::MoreAlerts(n) => p("{n} more info alert", "{n} more info alerts", *n as i64, &[]),
        AttentionItem::PoolUnhealthy(pl) => f("Pool {a0} is {a1}", &[("a0", &pl.name), ("a1", &pl.status)]),
        AttentionItem::PoolFull(pl, fr, _) => f("Pool {a0} is {a1}% full", &[("a0", &pl.name), ("a1", &fmt::percent(*fr))]),
        AttentionItem::ScrubErrors(pl, n) => p("The last scrub of {a0} found {n} error", "The last scrub of {a0} found {n} errors", *n, &[("a0", &pl.name)]),
        AttentionItem::ScrubOverdue(pl, _) => f("Scrub of {a0} is overdue", &[("a0", &pl.name)]),
        AttentionItem::TaskFailed(tk) => f("{a0} failed: {a1}", &[("a0", &task_kind(tk.kind)), ("a1", &tk.name)]),
        AttentionItem::BackupStale(tk, _) => f("{a0} {a1} hasn't succeeded in a while", &[("a0", &task_kind(tk.kind)), ("a1", &tk.name)]),
        AttentionItem::ServiceStopped(s) => f("{a0} is stopped", &[("a0", &service_label(&s.service))]),
        AttentionItem::AppCrashed(a) => f("App {a0} crashed", &[("a0", &a.name)]),
        AttentionItem::UpdateAvailable(v) => match v {
            Some(v) => f("TrueNAS {a0} is available", &[("a0", v)]),
            None => t("TrueNAS update available").into(),
        },
        AttentionItem::RebootPending(_) => t("Reboot pending").into(),
        AttentionItem::CertificateEnds(c, d) if *d < 0 => f("Certificate {a0} has expired", &[("a0", &c.name)]),
        AttentionItem::CertificateEnds(c, 0) => f("Certificate {a0} expires within a day", &[("a0", &c.name)]),
        AttentionItem::CertificateEnds(c, d) => p("Certificate {a0} expires in {n} day", "Certificate {a0} expires in {n} days", *d, &[("a0", &c.name)]),
        AttentionItem::PoolUpgradable(pl) => f("Pool {a0} can be upgraded", &[("a0", &pl.name)]),
    }
}

fn detail(item: &AttentionItem) -> Option<String> {
    let s = match item {
        AttentionItem::Alert(a) => {
            let text = crate::api::overview::alert_text(&a.text);
            let rest = text.lines().skip(1).collect::<Vec<_>>().join(" ").trim().to_string();
            let mut parts = vec![];
            if !rest.is_empty() {
                parts.push(rest);
            }
            if let Some(at) = a.at_ms {
                parts.push(fmt::relative_ms(at));
            }
            parts.join("  ·  ")
        }
        AttentionItem::MoreAlerts(_) => return None,
        AttentionItem::PoolUnhealthy(pl) => pl.status_detail.clone().unwrap_or_else(|| t("Check the pool's disks under Storage.").into()),
        AttentionItem::PoolFull(pl, _, _) => f("{a0} used of {a1}", &[("a0", &fmt::bytes(pl.allocated)), ("a1", &fmt::bytes(pl.size))]),
        AttentionItem::ScrubErrors(..) => t("ZFS found damaged data. Check the pool and its disks.").into(),
        AttentionItem::ScrubOverdue(_, last) => match last {
            Some(l) => f("Last scrub finished {a0}", &[("a0", &fmt::relative_ms(*l))]),
            None => t("No finished scrub found").into(),
        },
        AttentionItem::TaskFailed(tk) => {
            let mut parts = vec![];
            if let Some(e) = &tk.error {
                parts.push(e.clone());
            }
            if let Some(at) = tk.at_ms {
                parts.push(fmt::relative_ms(at));
            }
            parts.join("  ·  ")
        }
        AttentionItem::BackupStale(tk, days) => return tk.at_ms.map(|at| f("Last success {a0}, older than your {a1}-day limit", &[("a0", &fmt::relative_ms(at)), ("a1", days)])),
        AttentionItem::ServiceStopped(_) => t("It's set to start on boot, but isn't running.").into(),
        AttentionItem::AppCrashed(_) => t("Check the app's logs under System.").into(),
        AttentionItem::UpdateAvailable(_) => t("Updating restarts TrueNAS.").into(),
        AttentionItem::RebootPending(reasons) => {
            if reasons.is_empty() {
                t("TrueNAS needs a restart to finish applying changes.").into()
            } else {
                reasons.join("\n")
            }
        }
        AttentionItem::CertificateEnds(c, _) if c.renew_days.is_some() => t("TrueNAS should have renewed it by now. Check its settings in the web interface.").into(),
        AttentionItem::CertificateEnds(..) => t("Replace it in the web interface, under Credentials › Certificates.").into(),
        AttentionItem::PoolUpgradable(_) => t("Newer ZFS features are available. Upgrading is optional and can't be undone.").into(),
    };
    Some(s).filter(|s| !s.is_empty())
}

/// Where tapping an attention item goes.
fn open_item(win: &Window, item: &AttentionItem) {
    match item {
        AttentionItem::Alert(_) | AttentionItem::MoreAlerts(_) => open_alerts(win),
        AttentionItem::PoolUnhealthy(_) | AttentionItem::PoolFull(..) | AttentionItem::ScrubErrors(..) | AttentionItem::PoolUpgradable(_) => win.select_tab("storage"),
        AttentionItem::ScrubOverdue(..) | AttentionItem::TaskFailed(_) | AttentionItem::BackupStale(..) => win.select_tab("protection"),
        AttentionItem::ServiceStopped(_) => win.select_tab("sharing"),
        AttentionItem::AppCrashed(_) | AttentionItem::UpdateAvailable(_) | AttentionItem::RebootPending(_) | AttentionItem::CertificateEnds(..) => win.select_tab("system"),
    }
}

/// Severity icons differ in shape as well as colour, and carry a label.
pub fn severity_icon(s: Severity) -> gtk::Image {
    let (icon, css, label) = match s {
        Severity::Critical => ("dialog-error-symbolic", "error-text", t("Critical")),
        Severity::Warning => ("dialog-warning-symbolic", "warning-text", t("Warning")),
        Severity::Info => ("dialog-information-symbolic", "muted", t("Info")),
    };
    let i = gtk::Image::from_icon_name(icon);
    i.add_css_class(css);
    i.set_tooltip_text(Some(label));
    i.set_valign(gtk::Align::Start);
    i.set_margin_top(9);
    i
}

/// The attention list. Critical first; collapsed to five with "Show all".
fn attention_card(win: &Window, items: &[AttentionItem], server: &str, incomplete: bool, expanded: &Rc<Cell<bool>>, banner: &gtk::Box, body: &gtk::Box) -> gtk::Box {
    let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
    // No box since Pulse: the label, then the rows straight on the background.
    let title_l = widgets::label(t("Needs attention"));
    title_l.add_css_class("flat-title");
    root.append(&title_l);
    let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["flat-list"]).build();
    root.append(&list);
    if items.is_empty() && incomplete {
        // TrueNAS refused the alerts or pools: nothing to say "all good" about.
        let r = adw::ActionRow::builder().title(t("Alerts not available")).subtitle(glib::markup_escape_text(&f("{a0} didn't send its alerts or pools this time. Tap refresh to try again.", &[("a0", &server)]))).build();
        let i = gtk::Image::from_icon_name("dialog-warning-symbolic");
        r.add_prefix(&i);
        list.append(&r);
        return root;
    }
    if items.is_empty() {
        let r = adw::ActionRow::builder().title(t("All good")).subtitle(glib::markup_escape_text(&f("Nothing needs your attention on {a0} right now.", &[("a0", &server)]))).build();
        let i = gtk::Image::from_icon_name("object-select-symbolic");
        i.add_css_class("accent-text");
        r.add_prefix(&i);
        list.append(&r);
        return root;
    }
    let shown = if expanded.get() { items.len() } else { items.len().min(COLLAPSED_COUNT) };
    for item in &items[..shown] {
        let r = adw::ActionRow::builder().title(glib::markup_escape_text(&title(item))).title_lines(2).activatable(true).build();
        if let Some(d) = detail(item) {
            r.set_subtitle(&glib::markup_escape_text(&d));
            r.set_subtitle_lines(3);
        }
        r.add_prefix(&severity_icon(item.severity()));
        r.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
        let (w, it) = (win.clone(), item.clone());
        r.connect_activated(move |_| open_item(&w, &it));
        list.append(&r);
    }
    if items.len() > COLLAPSED_COUNT {
        let label = if expanded.get() { t("Show less").to_string() } else { f("Show all {a0}", &[("a0", &items.len())]) };
        let b = gtk::Button::builder().label(label).css_classes(["flat", "accent-text"]).halign(gtk::Align::Start).margin_start(40).build();
        let (e, w, ban, bod) = (expanded.clone(), win.clone(), banner.clone(), body.clone());
        b.connect_clicked(move |_| {
            e.set(!e.get());
            render(&w, &ban, &bod, &e);
        });
        list.append(&gtk::ListBoxRow::builder().child(&b).activatable(false).build());
    }
    root
}

fn pools_card(win: &Window, pools: &[PoolInfo], warn: u32) -> gtk::Box {
    let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
    // CtrlSectionHeader: the title on the left, the healthy count on the right in capitals.
    let head = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    head.add_css_class("section-header");
    let healthy = pools.iter().filter(|p| p.is_online() && p.healthy).count();
    head.append(&gtk::Label::builder().label(t("Pools")).xalign(0.0).hexpand(true).css_classes(["section-title"]).build());
    head.append(&gtk::Label::builder().label(f("{a0} / {a1} healthy", &[("a0", &healthy), ("a1", &pools.len())]).to_uppercase()).wrap(true).justify(gtk::Justification::Right).xalign(1.0).css_classes(["section-trailing"]).build());
    root.append(&head);
    let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["flat-list", "ov-pools"]).build();
    for pool in pools {
        list.append(&pool_row(pool, warn));
    }
    let w = win.clone();
    list.connect_row_activated(move |_, _| w.select_tab("storage"));
    root.append(&list);
    root
}

/// The status at the end of a list row (CtrlListRow): the word in capitals and a round dot, in `css`.
fn row_status(text: &str, css: &str) -> gtk::Box {
    let b = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    b.set_valign(gtk::Align::Center);
    b.append(&gtk::Label::builder().label(text.to_uppercase()).css_classes(["status-text", css]).build());
    b.append(&widgets::dot(match css {
        "error-text" => "error",
        "warning-text" => "warning",
        "accent-text" => "on",
        _ => "",
    }));
    b
}

fn pool_row(pool: &PoolInfo, warn: u32) -> gtk::ListBoxRow {
    let b = gtk::Box::new(gtk::Orientation::Vertical, 8);
    b.add_css_class("ov-pool");
    let top = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    let pct = pool.used_fraction().map(|fr| f("{a0}%", &[("a0", &fmt::percent(fr))])).unwrap_or_else(|| "—".into());
    top.append(&gtk::Label::builder().label(&pct).css_classes(["ov-leading", "numeric"]).xalign(0.0).valign(gtk::Align::Start).margin_end(8).build());
    let texts = gtk::Box::new(gtk::Orientation::Vertical, 2);
    texts.set_hexpand(true);
    texts.append(&gtk::Label::builder().label(&pool.name).xalign(0.0).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).lines(3).ellipsize(gtk::pango::EllipsizeMode::End).css_classes(["ov-row-title"]).build());
    texts.append(&gtk::Label::builder().label(f("{a0} used of {a1}  ·  {a2} free", &[("a0", &fmt::bytes(pool.allocated)), ("a1", &fmt::bytes(pool.size)), ("a2", &fmt::bytes(pool.free))])).xalign(0.0).wrap(true).css_classes(["mono", "muted"]).build());
    // Easter egg: a pool at exactly 42 % knows the answer.
    if pool.used_fraction().map(fmt::percent) == Some(42) {
        texts.append(&gtk::Label::builder().label(t("42 %. Don't panic. 🌌")).xalign(0.0).wrap(true).css_classes(["mono", "muted", "ov-egg"]).build());
    }
    top.append(&texts);
    let status = match &pool.scan {
        Some(s) if s.is_running() => {
            if s.is_scrub() {
                f("Scrub {a0}%", &[("a0", &(s.percentage as i64))])
            } else {
                f("Resilver {a0}%", &[("a0", &(s.percentage as i64))])
            }
        }
        _ => pool.status.clone(),
    };
    let css = if !pool.is_online() {
        "error-text"
    } else if !pool.healthy {
        "warning-text"
    } else {
        "accent-text"
    };
    let st = row_status(&status, css);
    st.set_margin_start(12);
    top.append(&st);
    b.append(&top);
    let bar = parts::usage_bar(pool.used_fraction(), warn);
    bar.add_css_class("plain");
    b.append(&bar);
    gtk::ListBoxRow::builder().child(&b).activatable(true).build()
}

/// The alerts line at the end (CtrlListRow): the counts, and the number of active ones as its status.
fn alerts_line(win: &Window, active: usize, dismissed: usize) -> gtk::Box {
    let mut title = p("{n} active alert", "{n} active alerts", active as i64, &[]);
    if dismissed > 0 {
        title.push_str("  ·  ");
        title.push_str(&p("{n} dismissed", "{n} dismissed", dismissed as i64, &[]));
    }
    let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["flat-list", "ov-pools"]).build();
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    row.add_css_class("ov-pool");
    row.append(&gtk::Label::builder().label(&title).xalign(0.0).hexpand(true).wrap(true).css_classes(["ov-row-title"]).build());
    if active > 0 {
        row.append(&row_status(&active.to_string(), "warning-text"));
    }
    list.append(&gtk::ListBoxRow::builder().child(&row).activatable(true).build());
    let w = win.clone();
    list.connect_row_activated(move |_, _| open_alerts(&w));
    root.append(&list);
    root
}

// ---------------------------------------------------------------- alerts

/// Every TrueNAS alert: active ones first (most serious, then newest), then dismissed ones. Tap one for
/// the full text, and to dismiss or restore it when this user may.
pub fn open_alerts(win: &Window) {
    let outer = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let banner = gtk::Box::new(gtk::Orientation::Vertical, 0);
    outer.append(&banner);
    let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
    outer.append(&widgets::scroll(&body));
    let fill: Rc<dyn Fn()> = {
        let (win, banner, body) = (win.clone(), banner.clone(), body.clone());
        Rc::new(move || {
            clear(&banner);
            clear(&body);
            let access = session::access();
            if !access.connected && access.error.is_some() {
                banner.append(&parts::connection_banner(&win));
            }
            let list = store::sorted_alerts();
            if list.is_empty() {
                let server = session::active().map(|s| s.display_name()).unwrap_or_default();
                body.append(&widgets::empty("preferences-system-notifications-symbolic", t("No alerts"), Some(&f("{a0} has no alerts right now.", &[("a0", &server)]))));
                return;
            }
            let g = widgets::Group::new(None);
            for a in list {
                g.add(&alert_row(&win, &a));
            }
            body.append(&g.root);
        })
    };
    fill();
    {
        let f2 = fill.clone();
        store::watch(&body, move || f2());
    }
    {
        let f2 = fill.clone();
        session::watch_access(&body, move || f2());
    }
    let (page, header) = widgets::page(t("Alerts"), &outer);
    header.pack_end(&widgets::icon_button("view-refresh-symbolic", t("Retry"), |_| refresh_now(true)));
    win.push(&page);
    refresh_now(false);
}

fn alert_row(win: &Window, a: &AlertInfo) -> adw::ActionRow {
    let text = crate::api::overview::alert_text(&a.text);
    let r = adw::ActionRow::builder().title(glib::markup_escape_text(&text)).title_lines(3).activatable(true).build();
    let mut sub = vec![];
    if let Some(at) = a.at_ms {
        sub.push(fmt::relative_ms(at));
    }
    if a.dismissed {
        sub.push(t("Dismissed").to_string());
        r.add_css_class("dim-label");
    }
    if !sub.is_empty() {
        r.set_subtitle(&glib::markup_escape_text(&sub.join("  ·  ")));
    }
    r.add_prefix(&severity_icon(a.severity()));
    let (w, a) = (win.clone(), a.clone());
    r.connect_activated(move |_| alert_dialog(&w, &a));
    r
}

fn alert_dialog(win: &Window, a: &AlertInfo) {
    let label = match a.severity() {
        Severity::Critical => t("Critical"),
        Severity::Warning => t("Warning"),
        Severity::Info => t("Info"),
    };
    let d = adw::AlertDialog::new(Some(label), None);
    let b = gtk::Box::new(gtk::Orientation::Vertical, 12);
    b.append(&gtk::Label::builder().label(crate::api::overview::alert_text(&a.text)).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).xalign(0.0).selectable(true).build());
    let mut meta = vec![];
    if let Some(at) = a.at_ms {
        meta.push(fmt::date_time(at / 1000));
    }
    if !a.klass.is_empty() {
        meta.push(a.klass.clone());
    }
    if a.dismissed {
        meta.push(t("Dismissed").to_string());
    }
    b.append(&widgets::text(&meta.join("  ·  "), &["caption", "dim-label"]));
    d.set_extra_child(Some(&gtk::ScrolledWindow::builder().child(&b).propagate_natural_height(true).max_content_height(420).hscrollbar_policy(gtk::PolicyType::Never).build()));
    let can_change = session::can_write(&["ALERT_LIST_WRITE"]);
    if can_change {
        // Dismissing can always be undone with Restore, so it needs no confirmation.
        d.add_responses(&[("close", t("Close")), ("toggle", if a.dismissed { t("Restore") } else { t("Dismiss") })]);
        d.set_close_response("close");
        let (w, uuid, dismiss) = (win.clone(), a.uuid.clone(), !a.dismissed);
        d.connect_response(None, move |_, r| {
            if r == "toggle" {
                let (w, uuid) = (w.clone(), uuid.clone());
                crate::rt::spawn_local(async move {
                    if let Err(e) = store::set_dismissed(uuid, dismiss).await {
                        w.toast(&crate::ui::util::humanize(&e));
                    }
                });
            }
        });
    } else {
        d.add_response("close", t("Close"));
    }
    d.connect_map(|d| crate::ui::widgets::whole_buttons(d.upcast_ref()));
    d.present(Some(win.widget()));
}
