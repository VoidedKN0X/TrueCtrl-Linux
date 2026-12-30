// SPDX-License-Identifier: GPL-3.0-only
//! TrueCtrl's own building blocks (Confirm.kt, Health.kt, StaleBanner.kt, ConnectionBanner.kt,
//! Polling.kt, LineChart.kt, Sparkline.kt): the typed confirmation for dangerous actions, usage bars,
//! the offline and connection banners, polling while a screen is on screen, and the charts.

use std::cell::Cell;
use std::future::Future;
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;

use crate::api::TnError;
use crate::data::session;
use crate::i18n::{f, t};
use crate::rt;
use crate::ui::window::Window;

// ---------------------------------------------------------------- confirmations

/// Confirmation for the most dangerous actions (ConfirmDialog with typeToConfirm): the button only
/// works once `expected` (a dataset path, pool name or hostname) has been typed exactly. `extra` adds options (check boxes);
/// `on` gets their states.
pub fn typed_confirm(win: &Window, title: &str, body: &str, expected: &str, confirm_label: &str, extra: Vec<(String, bool)>, on: impl Fn(Vec<bool>) + 'static) {
    let d = adw::AlertDialog::new(Some(title), Some(body));
    let b = gtk::Box::new(gtk::Orientation::Vertical, 8);
    let checks: Vec<gtk::CheckButton> = extra.iter().map(|(l, v)| gtk::CheckButton::builder().label(l).active(*v).build()).collect();
    for c in &checks {
        // (child() is empty for a box made with label(): the text is its last part.)
        if let Some(l) = c.last_child().and_downcast::<gtk::Label>() {
            l.set_wrap(true);
            l.set_xalign(0.0);
        }
        b.append(c);
    }
    // (Above the field: its own title ends in "…" with large text, just where what to type stands.)
    let what = f("Type {a0} to confirm:", &[("a0", &expected)]);
    let said = crate::ui::widgets::text(&what, &[]);
    b.append(&said);
    let entry = adw::EntryRow::new();
    crate::ui::widgets::named_by(&entry, &said);
    if expected.chars().all(|c| c.is_ascii_digit()) {
        entry.set_input_purpose(gtk::InputPurpose::Digits);
    }
    let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
    list.append(&entry);
    b.append(&list);
    d.set_extra_child(Some(&b));
    d.add_responses(&[("cancel", t("Cancel")), ("ok", confirm_label)]);
    d.set_response_appearance("ok", adw::ResponseAppearance::Destructive);
    d.set_response_enabled("ok", false);
    d.set_default_response(Some("cancel"));
    d.set_close_response("cancel");
    let (d2, exp) = (d.clone(), expected.to_string());
    entry.connect_changed(move |e| {
        let typed = e.text().trim().to_string();
        d2.set_response_enabled("ok", typed == exp);
        if !typed.is_empty() && typed != exp { e.add_css_class("error") } else { e.remove_css_class("error") }
    });
    d.connect_response(None, move |_, r| {
        if r == "ok" {
            on(checks.iter().map(|c| c.is_active()).collect());
        }
    });
    d.connect_map(|d| crate::ui::widgets::whole_buttons(d.upcast_ref()));
    d.present(Some(win.widget()));
    entry.grab_focus();
}

// ---------------------------------------------------------------- health

/// CSS class for a usage level: normal below `warn_at`, warning from there, critical from 95 % (or
/// 10 points above `warn_at` when that's lower).
pub fn usage_class(fraction: Option<f64>, warn_at: u32) -> &'static str {
    let Some(fr) = fraction else { return "" };
    let pct = fr * 100.0;
    let critical = (warn_at + 10).min(95) as f64;
    if pct >= critical {
        "error"
    } else if pct >= warn_at as f64 {
        "warning"
    } else {
        ""
    }
}

/// A Signal usage bar (6px, round ends). None draws an empty track (unknown).
pub fn usage_bar(fraction: Option<f64>, warn_at: u32) -> gtk::ProgressBar {
    let p = gtk::ProgressBar::builder().fraction(fraction.unwrap_or(0.0).clamp(0.0, 1.0)).css_classes(["ctrl-progress"]).valign(gtk::Align::Center).hexpand(true).build();
    let c = usage_class(fraction, warn_at);
    if !c.is_empty() {
        p.add_css_class(c);
    }
    p
}


// ---------------------------------------------------------------- banners

/// The "stale" marker (StaleBanner): the last refresh failed, so what's on screen is the last known
/// state from `updated_at` (Unix seconds). Says why and offers a retry.
pub fn stale_banner(updated_at: i64, error: &anyhow::Error, retry: impl Fn() + 'static) -> gtk::Box {
    let reason = crate::ui::util::humanize(error);
    let b = gtk::Box::new(gtk::Orientation::Vertical, 4);
    b.add_css_class("banner");
    b.add_css_class("stale");
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    let icon = gtk::Image::from_icon_name("document-open-recent-symbolic");
    icon.set_valign(gtk::Align::Start);
    row.append(&icon);
    let label = gtk::Label::builder().wrap(true).xalign(0.0).hexpand(true).build();
    row.append(&label);
    b.append(&row);
    let btn = gtk::Button::builder().label(t("Retry")).css_classes(["flat"]).halign(gtk::Align::End).build();
    btn.connect_clicked(move |_| retry());
    b.append(&btn);
    // While the connection banner says what's wrong (with its own Retry), this only says how old the
    // view is: the same error is never shown twice.
    let show = move |b: &gtk::Box, label: &gtk::Label, btn: &gtk::Button| {
        let banner = session::access().error.is_some();
        let why = if banner { String::new() } else { reason.clone() };
        let text = if updated_at > 0 { f("Showing what TrueCtrl last saw {a0}. {a1}", &[("a0", &crate::fmt::relative(updated_at)), ("a1", &why)]).trim_end().to_string() } else { why };
        label.set_label(&text);
        btn.set_visible(!banner);
        b.set_visible(!text.is_empty());
    };
    show(&b, &label, &btn);
    let (wb, wl, wbtn) = (b.downgrade(), label.downgrade(), btn.downgrade());
    session::watch_access(&b, move || {
        if let (Some(b), Some(l), Some(btn)) = (wb.upgrade(), wl.upgrade(), wbtn.upgrade()) {
            show(&b, &l, &btn);
        }
    });
    b
}

/// Shown on the tabs when the active server can't be used right now (ConnectionBanner): unreachable, a
/// changed certificate, or a session that needs signing in again. Offers the one action that fixes it.
pub fn connection_banner(win: &Window) -> gtk::Box {
    let holder = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let fill = {
        let (holder, win) = (holder.clone(), win.clone());
        move || {
            while let Some(c) = holder.first_child() {
                holder.remove(&c);
                crate::ui::release::removed(&c);
            }
            let (Some(server), Some(error)) = (session::active(), session::access().error) else { return };
            if matches!(error, TnError::Locked) || session::access().connected {
                return;
            }
            // With the keyboard open on its side there is room for the field you type in, and no more.
            let room = room_for(&win);
            if room == Room::Field {
                return;
            }
            let b = gtk::Box::new(gtk::Orientation::Vertical, 4);
            b.add_css_class("banner");
            b.add_css_class("error");
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
            let icon = gtk::Image::from_icon_name("network-offline-symbolic");
            icon.set_valign(gtk::Align::Start);
            row.append(&icon);
            let texts = gtk::Box::new(gtk::Orientation::Vertical, 2);
            // On its side a phone has no room for more than one line: the page below it would be gone in large text.
            let low = room == Room::Line;
            let why = crate::ui::util::error_message(&error, &server.host());
            texts.append(&gtk::Label::builder().label(t("Connection problem")).xalign(0.0).wrap(true).css_classes(["heading"]).build());
            texts.append(&gtk::Label::builder().label(&why).wrap(true).xalign(0.0).visible(!low).build());
            texts.set_hexpand(true);
            row.append(&texts);
            b.append(&row);
            let cert = matches!(error, TnError::PinMismatch | TnError::UntrustedCertificate);
            let needs_setup = cert
                || matches!(
                    error,
                    TnError::NeedsSignIn | TnError::SignInDamaged | TnError::BadApiKey | TnError::KeyExpired | TnError::BadPassword | TnError::Denied(_) | TnError::InsecureAddress | TnError::ApiKeyOverHttp | TnError::RedirectsToHttps
                );
            let label = if needs_setup { if cert { t("Check again") } else { t("Sign in again") } } else { t("Retry") };
            let btn = gtk::Button::builder().label(label).css_classes(["flat"]).halign(gtk::Align::End).build();
            let (w, id) = (win.clone(), server.id.clone());
            btn.connect_clicked(move |_| {
                if needs_setup {
                    crate::ui::setup::open_edit(&w, &id);
                } else {
                    // (Perhaps only the keyring is silent: it may show its password question again.)
                    crate::data::guard::ask_again();
                    session::reconnect();
                }
            });
            if low {
                b.set_tooltip_text(Some(&why));
                // (There is no tooltip on a phone: a tap on the words says why.)
                let (tap, w) = (gtk::GestureClick::new(), win.clone());
                tap.connect_released(move |_, _, _, _| w.toast(&why));
                texts.add_controller(tap);
                btn.set_valign(gtk::Align::Center);
                icon.set_valign(gtk::Align::Center);
                texts.set_valign(gtk::Align::Center);
                // (The button goes below the words where both don't fit, also in the moment of turning back.)
                row.remove(&texts);
                let line = adw::WrapBox::builder().child_spacing(12).justify(adw::JustifyMode::Spread).justify_last_line(true).hexpand(true).build();
                line.append(&texts);
                line.append(&btn);
                row.append(&line);
            } else {
                b.append(&btn);
            }
            holder.append(&b);
        }
    };
    fill();
    let f2 = fill.clone();
    session::watch_access(&holder, move || f2());
    follow_room(win, &holder, fill);
    holder
}

/// What the window's height leaves for a notice above the page.
#[derive(Clone, Copy, PartialEq)]
enum Room {
    /// Upright: all of it.
    All,
    /// On its side: one line.
    Line,
    /// On its side with the keyboard open: nothing.
    Field,
}

fn room_for(win: &Window) -> Room {
    match win.widget().surface().map_or(0, |s| s.height()) {
        1..260 => Room::Field,
        260..480 => Room::Line,
        _ => Room::All,
    }
}

/// Calls `f` when there is more or less room again, for as long as `owner` is there.
fn follow_room(win: &Window, owner: &gtk::Box, f: impl Fn() + 'static) {
    // (Kept by the owner: `f` holds the owner, and would keep it alive here.)
    let f = crate::ui::release::tie(owner, Rc::new(f));
    let (w, there) = (win.clone(), owner.downgrade());
    let start = move |win: &adw::ApplicationWindow| {
        let Some(surface) = win.surface() else { return };
        let id: Rc<Cell<Option<glib::SignalHandlerId>>> = Rc::default();
        let (w, there, f, own, before) = (w.clone(), there.clone(), f.clone(), id.clone(), Cell::new(room_for(&w)));
        let handler = surface.connect_layout(move |s, _, _| {
            if there.upgrade().is_none() {
                if let Some(id) = own.take() {
                    s.disconnect(id);
                }
                return;
            }
            let room = room_for(&w);
            if before.replace(room) != room {
                let f = f.clone();
                // (Not while the window is being laid out.)
                glib::idle_add_local_once(move || {
                    if let Some(f) = f.upgrade() {
                        f();
                    }
                });
            }
        });
        id.set(Some(handler));
    };
    if win.widget().surface().is_some() {
        start(win.widget());
    } else {
        win.widget().connect_realize(start);
    }
}

// ---------------------------------------------------------------- polling

/// Runs `refresh` right away and then every `interval_s` while `owner` is on screen and the window is
/// active (PollWhileVisible). After a failed refresh (`refresh` resolves to false) the interval doubles
/// up to `max_s`, so an unreachable server isn't hammered. Stops for good when `owner` is gone.
pub fn poll<F, Fut>(owner: &impl IsA<gtk::Widget>, interval_s: u32, max_s: u32, refresh: F)
where
    F: Fn() -> Fut + 'static,
    Fut: Future<Output = bool> + 'static,
{
    let weak = owner.upcast_ref::<gtk::Widget>().downgrade();
    // The owner keeps `refresh` (it usually holds the owner's screen); the loop only weakly, so a
    // closed screen goes and its loop ends (release.rs).
    let refresh = crate::ui::release::tie(owner, Rc::new(refresh));
    // Off screen it waits for the owner to show or the window to become active: no timer meanwhile.
    let (tx, rx) = async_channel::bounded::<()>(1);
    {
        let tx = tx.clone();
        owner.connect_map(move |_| {
            let _ = tx.try_send(());
        });
    }
    rt::spawn_local(async move {
        let mut wait = interval_s;
        let mut first = true;
        loop {
            let Some(w) = weak.upgrade() else { return };
            let win = w.root().and_downcast::<gtk::Window>();
            let visible = w.is_mapped() && win.as_ref().is_some_and(|win| win.is_active() || first);
            drop(w);
            if visible {
                first = false;
                let Some(f) = refresh.upgrade() else { return };
                let ok = f().await;
                drop(f);
                wait = if ok { interval_s } else { (wait * 2).min(max_s) };
                glib::timeout_future_seconds(wait).await;
            } else {
                if let Some(win) = win {
                    wake_when_active(&win, tx.clone());
                }
                if rx.recv().await.is_err() {
                    return;
                }
            }
        }
    });
}

thread_local! {
    static WAITERS: std::cell::RefCell<Vec<async_channel::Sender<()>>> = const { std::cell::RefCell::new(Vec::new()) };
    static HOOKED: Cell<bool> = const { Cell::new(false) };
}

/// Sends on `tx` once the window is active again.
fn wake_when_active(win: &gtk::Window, tx: async_channel::Sender<()>) {
    WAITERS.with(|w| w.borrow_mut().push(tx));
    if !HOOKED.with(|h| h.replace(true)) {
        win.connect_is_active_notify(|w| {
            if w.is_active() {
                for t in WAITERS.with(|w| std::mem::take(&mut *w.borrow_mut())) {
                    let _ = t.try_send(());
                }
            }
        });
    }
}

// ---------------------------------------------------------------- charts

#[derive(Clone, Debug)]
pub struct Series {
    pub label: String,
    pub values: Vec<Option<f64>>,
}

fn series_color(i: usize) -> gtk::gdk::RGBA {
    if i == 0 { crate::theme::accent_text() } else { crate::theme::text() }
}

fn set(cr: &gtk::cairo::Context, c: &gtk::gdk::RGBA, alpha: f64) {
    cr.set_source_rgba(c.red() as f64, c.green() as f64, c.blue() as f64, c.alpha() as f64 * alpha);
}

fn key_swatch(i: usize) -> gtk::DrawingArea {
    let d = gtk::DrawingArea::builder().content_width(12).content_height(3).valign(gtk::Align::Center).build();
    d.set_draw_func(move |_, cr, w, h| {
        set(cr, &series_color(i), 1.0);
        cr.rectangle(0.0, 0.0, w as f64, h as f64);
        let _ = cr.fill();
    });
    d
}

/// A line chart for RRD data (LineChart): thin lines, a recessive grid, a legend with each series'
/// latest value, and a crosshair with the values at that time while you touch or drag across it.
/// Gaps (None) break the line. `y_max` fixes the top (100 % or total memory); otherwise the highest value.
pub fn line_chart(times: Vec<i64>, series: Vec<Series>, format: impl Fn(f64) -> String + 'static, y_max: Option<f64>) -> gtk::Box {
    let root = gtk::Box::new(gtk::Orientation::Vertical, 6);
    let top = y_max.unwrap_or_else(|| series.iter().flat_map(|s| s.values.iter().flatten()).cloned().fold(0.0, f64::max));
    let top = if top <= 0.0 { 1.0 } else { top };
    let n = times.len();
    let touch: Rc<Cell<Option<usize>>> = Rc::new(Cell::new(None));
    let format = Rc::new(format);
    let legend = gtk::FlowBox::builder().selection_mode(gtk::SelectionMode::None).column_spacing(16).row_spacing(4).max_children_per_line(4).build();
    let values: Vec<gtk::Label> = series
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let b = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            if series.len() > 1 {
                b.append(&key_swatch(i));
            }
            b.append(&gtk::Label::builder().label(&s.label).css_classes(["caption", "muted"]).build());
            let v = gtk::Label::builder().css_classes(["caption-heading", "numeric"]).build();
            b.append(&v);
            legend.append(&b);
            v
        })
        .collect();
    root.append(&legend);
    let area = gtk::DrawingArea::builder().content_height(140).hexpand(true).build();
    root.append(&area);
    let axis = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    let left = gtk::Label::builder().xalign(0.0).hexpand(true).css_classes(["caption", "muted"]).build();
    let right = gtk::Label::builder().xalign(1.0).css_classes(["caption", "muted"]).build();
    axis.append(&left);
    axis.append(&right);
    root.append(&axis);
    let span = if n >= 2 { times[n - 1] - times[0] } else { 0 };
    let label = move |t: i64| if span > 86_400 { crate::fmt::short_time(t) } else { crate::fmt::clock(t)[..5.min(crate::fmt::clock(t).len())].to_string() };
    let series = Rc::new(series);
    let update = {
        let (series, touch, format, times) = (series.clone(), touch.clone(), format.clone(), times.clone());
        move || {
            let idx = touch.get();
            for (i, s) in series.iter().enumerate() {
                let v = match idx {
                    Some(k) => s.values.get(k).cloned().flatten(),
                    None => s.values.iter().rev().flatten().next().cloned(),
                };
                values[i].set_label(&v.map(|v| format(v)).unwrap_or_else(|| "—".into()));
            }
            match idx {
                Some(k) => {
                    left.set_label(&times.get(k).map(|t| label(*t)).unwrap_or_default());
                    right.set_label(&format(top));
                }
                None => {
                    left.set_label(&times.first().map(|t| label(*t)).unwrap_or_default());
                    right.set_label(&times.last().map(|t| label(*t)).unwrap_or_default());
                }
            }
        }
    };
    update();
    {
        let (series, touch) = (series.clone(), touch.clone());
        area.set_draw_func(move |_, cr, w, h| {
            let (w, h) = (w as f64, h as f64);
            // Grid lines in outlineVariant (the raised tone), as on Android.
            let grid = crate::theme::grid();
            cr.set_line_width(1.0);
            for (i, fr) in [0.0, 0.5, 1.0].iter().enumerate() {
                let y = (h - fr * h).clamp(0.5, h - 0.5);
                set(cr, &grid, 1.0);
                if i == 0 {
                    cr.set_dash(&[], 0.0);
                } else {
                    cr.set_dash(&[6.0, 6.0], 0.0);
                }
                cr.move_to(0.0, y);
                cr.line_to(w, y);
                let _ = cr.stroke();
            }
            cr.set_dash(&[], 0.0);
            if n < 2 {
                return;
            }
            let x_of = |i: usize| w * i as f64 / (n - 1) as f64;
            let y_of = |v: f64| h - (v / top).clamp(0.0, 1.0) * (h - 2.0) - 1.0;
            for (si, s) in series.iter().enumerate() {
                let c = series_color(si);
                if series.len() == 1 {
                    // A soft area under a single series.
                    let mut started = false;
                    let mut first_x = 0.0;
                    let mut last_x = 0.0;
                    for (i, v) in s.values.iter().enumerate() {
                        if let Some(v) = v {
                            if !started {
                                cr.move_to(x_of(i), h);
                                first_x = x_of(i);
                                started = true;
                            }
                            cr.line_to(x_of(i), y_of(*v));
                            last_x = x_of(i);
                        }
                    }
                    if started {
                        cr.line_to(last_x, h);
                        cr.line_to(first_x, h);
                        cr.close_path();
                        set(cr, &c, 0.14);
                        let _ = cr.fill();
                    }
                }
                set(cr, &c, 1.0);
                cr.set_line_width(2.0);
                cr.set_line_cap(gtk::cairo::LineCap::Round);
                cr.set_line_join(gtk::cairo::LineJoin::Round);
                let mut drawing = false;
                for (i, v) in s.values.iter().enumerate() {
                    match v {
                        None => drawing = false,
                        Some(v) if !drawing => {
                            cr.move_to(x_of(i), y_of(*v));
                            drawing = true;
                        }
                        Some(v) => cr.line_to(x_of(i), y_of(*v)),
                    }
                }
                let _ = cr.stroke();
            }
            if let Some(i) = touch.get() {
                let x = x_of(i);
                set(cr, &crate::theme::muted(), 1.0);
                cr.set_line_width(1.0);
                cr.move_to(x, 0.0);
                cr.line_to(x, h);
                let _ = cr.stroke();
                for (si, s) in series.iter().enumerate() {
                    if let Some(Some(v)) = s.values.get(i) {
                        set(cr, &series_color(si), 1.0);
                        cr.arc(x, y_of(*v), 4.0, 0.0, std::f64::consts::TAU);
                        let _ = cr.fill();
                    }
                }
            }
        });
    }
    let update = Rc::new(update);
    let at = {
        let (area, touch, update) = (area.clone(), touch.clone(), update.clone());
        move |x: f64| {
            if n < 2 {
                return;
            }
            let w = area.width().max(1) as f64;
            touch.set(Some(((x / w) * (n - 1) as f64).round().clamp(0.0, (n - 1) as f64) as usize));
            area.queue_draw();
            update();
        }
    };
    let release = {
        let (area, touch, update) = (area.clone(), touch.clone(), update.clone());
        move || {
            touch.set(None);
            area.queue_draw();
            update();
        }
    };
    let drag = gtk::GestureDrag::new();
    let start_x = Rc::new(Cell::new(0.0));
    {
        let (at, sx) = (at.clone(), start_x.clone());
        drag.connect_drag_begin(move |_, x, _| {
            sx.set(x);
            at(x);
        });
    }
    {
        let (at, sx) = (at.clone(), start_x.clone());
        drag.connect_drag_update(move |g, dx, dy| {
            // By finger the page's "back" takes a drag to the right otherwise, and the page closes.
            crate::ui::aside::right(g, dx, dy);
            at(sx.get() + dx)
        });
    }
    {
        let r = release.clone();
        drag.connect_drag_end(move |_, _, _| r());
    }
    area.add_controller(drag);
    // Repaint with the new colours when the theme changes.
    crate::theme::redraw_on_change(&area);
    root
}

/// A small trend line without axes (Sparkline): a title with the latest value(s), the line below.
/// `top` fixes the scale (1.0 for fractions).
pub fn sparkline(title: &str, series: Vec<Series>, format: impl Fn(f64) -> String, top: Option<f64>) -> gtk::Box {
    let root = gtk::Box::new(gtk::Orientation::Vertical, 4);
    let head = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    let name = gtk::Label::builder().label(title.to_uppercase()).xalign(0.0).hexpand(true).ellipsize(gtk::pango::EllipsizeMode::End).css_classes(["ctrl-label"]).build();
    // More than one line: their names and values go under the title, each as its own piece, so they
    // take a second line instead of making the page wider than the screen (large text).
    let keys = adw::WrapBox::builder().child_spacing(12).line_spacing(2).build();
    if series.len() > 1 {
        root.append(&name);
        root.append(&keys);
    } else {
        head.append(&name);
    }
    for (i, s) in series.iter().enumerate() {
        let head = if series.len() > 1 { gtk::Box::new(gtk::Orientation::Horizontal, 4) } else { head.clone() };
        if series.len() > 1 {
            head.append(&key_swatch(i));
            head.append(&gtk::Label::builder().label(&s.label).css_classes(["caption", "muted"]).margin_end(4).build());
        }
        let v = s.values.iter().rev().flatten().next().map(|v| format(*v)).unwrap_or_else(|| "—".into());
        head.append(&gtk::Label::builder().label(&v).css_classes(["mono", "numeric"]).build());
        if series.len() > 1 {
            keys.append(&head);
        }
    }
    if series.len() == 1 {
        root.append(&head);
    }
    let max = top.unwrap_or_else(|| series.iter().flat_map(|s| s.values.iter().flatten()).cloned().fold(0.0, f64::max));
    let max = if max <= 0.0 { 1.0 } else { max };
    let area = gtk::DrawingArea::builder().content_height(36).hexpand(true).build();
    area.set_draw_func(move |_, cr, w, h| {
        let (w, h) = (w as f64, h as f64);
        set(cr, &crate::theme::grid(), 1.0);
        cr.set_line_width(1.0);
        cr.move_to(0.0, h - 0.5);
        cr.line_to(w, h - 0.5);
        let _ = cr.stroke();
        for (si, s) in series.iter().enumerate() {
            let n = s.values.len();
            if n < 2 {
                continue;
            }
            set(cr, &series_color(si), 1.0);
            cr.set_line_width(1.5);
            let mut drawing = false;
            for (i, v) in s.values.iter().enumerate() {
                let x = w * i as f64 / (n - 1) as f64;
                match v {
                    None => drawing = false,
                    Some(v) => {
                        let y = h - (v / max).clamp(0.0, 1.0) * (h - 2.0) - 1.0;
                        if drawing {
                            cr.line_to(x, y);
                        } else {
                            cr.move_to(x, y);
                            drawing = true;
                        }
                    }
                }
            }
            let _ = cr.stroke();
        }
    });
    crate::theme::redraw_on_change(&area);
    root.append(&area);
    root
}

/// A titled card with a column inside (CtrlCard).
pub fn card() -> gtk::Box {
    let b = gtk::Box::new(gtk::Orientation::Vertical, 8);
    b.add_css_class("ctrl-card");
    b.add_css_class("card-margin");
    b
}

