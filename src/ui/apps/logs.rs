// SPDX-License-Identifier: GPL-3.0-only
//! Live logs of one app container (AppLogsScreen in AppsScreen.kt), following new lines as they
//! arrive (TrueNAS's app.container_log_follow event, starting with the last 500 lines). At most
//! 5000 lines are kept: the oldest go first. Search shows only the lines that contain the text,
//! highlighted; Copy copies what's shown.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;

use crate::api::apps::{self as api, LogBuffer};
use crate::data::session;
use crate::i18n::{f, p, t};
use crate::rt;
use crate::ui::{parts, widgets};
use crate::ui::window::Window;

struct View {
    buffer: RefCell<LogBuffer>,
    text: gtk::TextBuffer,
    view: gtk::TextView,
    end_mark: gtk::TextMark,
    /// The absolute line numbers (see [LogBuffer::abs]) shown in the text, in order.
    shown: RefCell<VecDeque<u64>>,
    /// Lines up to here have been looked at for showing.
    seen: Cell<u64>,
    query: RefCell<String>,
    follow: Cell<bool>,
    dropped: gtk::Label,
    status: gtk::Label,
    matches: gtk::Label,
    scheduled: Cell<bool>,
    highlight: gtk::TextTag,
}

pub fn open(win: &Window, app: &str, container: &str, service: &str) {
    let short: String = container.chars().take(12).collect();
    let title = format!("{app} · {}", if service.trim().is_empty() { short.as_str() } else { service });
    let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
    content.append(&parts::connection_banner(win));

    let search = gtk::SearchEntry::builder().placeholder_text(t("Show lines containing…")).build();
    crate::ui::hint::fits(&search);
    search.update_property(&[gtk::accessible::Property::Label(t("Show lines containing…"))]);
    search.set_input_hints(gtk::InputHints::NO_SPELLCHECK);
    search.set_margin_start(12);
    search.set_margin_end(12);
    search.set_margin_top(4);
    let matches = gtk::Label::builder().xalign(0.0).css_classes(["caption", "dim-label"]).visible(false).build();
    matches.set_margin_start(24);
    matches.set_margin_bottom(4);
    let search_box = gtk::Box::new(gtk::Orientation::Vertical, 2);
    search_box.append(&search);
    search_box.append(&matches);
    let revealer = gtk::Revealer::builder().child(&search_box).reveal_child(false).build();
    content.append(&revealer);

    let text = gtk::TextBuffer::new(None);
    let highlight = gtk::TextTag::builder().name("hl").background_rgba(&gtk::gdk::RGBA::new(244.0 / 255.0, 114.0 / 255.0, 182.0 / 255.0, 0.35)).build();
    text.tag_table().add(&highlight);
    let view = gtk::TextView::builder()
        .buffer(&text)
        .editable(false)
        .cursor_visible(false)
        .monospace(true)
        .wrap_mode(gtk::WrapMode::WordChar)
        .left_margin(8)
        .right_margin(8)
        .top_margin(4)
        .bottom_margin(8)
        .css_classes(["app-log"])
        .build();
    let dropped = gtk::Label::builder().xalign(0.0).wrap(true).css_classes(["app-log-note"]).visible(false).build();
    dropped.set_margin_start(8);
    dropped.set_margin_end(8);
    dropped.set_margin_top(6);
    let status = gtk::Label::builder().xalign(0.0).wrap(true).css_classes(["dim-label"]).label(t("Waiting for log lines…")).build();
    status.set_margin_start(16);
    status.set_margin_top(16);
    status.set_margin_end(16);
    // The text view scrolls itself, so only the lines on screen are laid out.
    let scroll = gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).vexpand(true).child(&view).build();
    let area = gtk::Box::new(gtk::Orientation::Vertical, 0);
    area.add_css_class("app-log-bg");
    area.set_vexpand(true);
    area.append(&dropped);
    area.append(&status);
    area.append(&scroll);
    content.append(&area);

    let (page, header) = widgets::page(&title, &content);
    let v = Rc::new(View {
        buffer: RefCell::new(LogBuffer::default()),
        end_mark: text.create_mark(Some("end"), &text.end_iter(), false),
        text,
        view: view.clone(),
        shown: RefCell::new(VecDeque::new()),
        seen: Cell::new(0),
        query: RefCell::new(String::new()),
        follow: Cell::new(true),
        dropped,
        status,
        matches,
        scheduled: Cell::new(false),
        highlight,
    });

    // Header: follow / pause, copy, search (packed from the end).
    let follow_btn = widgets::icon_button("media-playback-stop-symbolic", t("Stop following"), |_| {});
    let v2 = v.clone();
    follow_btn.connect_clicked(move |b| {
        let on = !v2.follow.get();
        v2.follow.set(on);
        b.set_icon_name(if on { "media-playback-stop-symbolic" } else { "media-playback-start-symbolic" });
        b.set_tooltip_text(Some(if on { t("Stop following") } else { t("Follow new lines") }));
        if on {
            v2.scroll_end();
        }
    });
    let copy_btn = widgets::icon_button("edit-copy-symbolic", t("Copy the log"), |_| {});
    let (v2, w2) = (v.clone(), win.clone());
    copy_btn.connect_clicked(move |_| {
        let b = v2.buffer.borrow();
        let shown = b.matching(&v2.query.borrow());
        if shown.is_empty() {
            return;
        }
        w2.widget().clipboard().set_text(&b.text(&shown));
        let n = shown.len() as i64;
        w2.toast(&p("Copied {n} line", "Copied {n} lines", n, &[]));
    });
    let search_btn = widgets::icon_button("system-search-symbolic", t("Search the log"), |_| {});
    let (rv, se, v2, cb) = (revealer.clone(), search.clone(), v.clone(), copy_btn.clone());
    search_btn.connect_clicked(move |b| {
        let open = !rv.reveals_child();
        rv.set_reveal_child(open);
        b.set_icon_name(if open { "window-close-symbolic" } else { "system-search-symbolic" });
        b.set_tooltip_text(Some(if open { t("Close search") } else { t("Search the log") }));
        if open {
            se.grab_focus();
        } else {
            se.set_text("");
            v2.set_query("");
            cb.set_tooltip_text(Some(t("Copy the log")));
        }
    });
    header.pack_end(&follow_btn);
    header.pack_end(&copy_btn);
    header.pack_end(&search_btn);

    let (v2, cb) = (v.clone(), copy_btn.clone());
    search.connect_search_changed(move |e| {
        let q: String = e.text().chars().take(200).collect();
        cb.set_tooltip_text(Some(if q.trim().is_empty() { t("Copy the log") } else { t("Copy the matching lines") }));
        v2.set_query(&q);
    });

    // The live log: a new subscription on every new connection (TrueNAS sends the tail again).
    let sub: Rc<RefCell<Option<rt::TaskGuard>>> = Rc::new(RefCell::new(None));
    let start = {
        let (v, sub, app, container) = (v.clone(), sub.clone(), app.to_string(), container.to_string());
        move || {
            sub.replace(None);
            v.buffer.borrow_mut().clear();
            v.rerender();
            let Some(c) = session::conn() else { return };
            let (app, container) = (app.clone(), container.clone());
            let v2 = v.clone();
            let guard = rt::forward(move || api::container_logs(&c, &app, &container, 500), move |data: String| {
                v2.buffer.borrow_mut().add(&data);
                v2.schedule();
            });
            sub.replace(Some(guard));
        }
    };
    let start = Rc::new(start);
    start();
    let s2 = start.clone();
    session::on_connected(&scroll, move || s2());
    let s2 = start.clone();
    session::watch_active(&scroll, move || s2());
    // The subscription ends with the page.
    page.connect_destroy(move |_| {
        sub.replace(None);
    });
    win.push(&page);
}

impl View {
    /// Updates the text soon, once for a burst of lines.
    fn schedule(self: &Rc<Self>) {
        if self.scheduled.replace(true) {
            return;
        }
        let me = self.clone();
        glib::timeout_add_local_once(std::time::Duration::from_millis(120), move || {
            me.scheduled.set(false);
            me.update();
        });
    }

    fn set_query(self: &Rc<Self>, q: &str) {
        self.query.replace(q.to_string());
        self.rerender();
    }

    fn rerender(self: &Rc<Self>) {
        self.text.set_text("");
        self.shown.borrow_mut().clear();
        self.seen.set(self.buffer.borrow().dropped);
        self.update();
    }

    fn append_line(&self, line: &str, q: &str) {
        let mut end = self.text.end_iter();
        let first = self.shown.borrow().is_empty();
        if !first {
            self.text.insert(&mut end, "\n");
        }
        let start_off = end.offset();
        self.text.insert(&mut end, line);
        for r in api::ranges(line, q) {
            let a = start_off + line[..r.start].chars().count() as i32;
            let b = start_off + line[..r.end].chars().count() as i32;
            self.text.apply_tag(&self.highlight, &self.text.iter_at_offset(a), &self.text.iter_at_offset(b));
        }
    }

    /// Drops lines that left the buffer from the top and adds new matching ones at the bottom.
    fn update(self: &Rc<Self>) {
        let b = self.buffer.borrow();
        let q = self.query.borrow().trim().to_lowercase();
        // Lines that were dropped from the buffer leave the view.
        let mut removed = 0;
        while self.shown.borrow().front().is_some_and(|&a| a < b.dropped) {
            self.shown.borrow_mut().pop_front();
            removed += 1;
        }
        if removed > 0 {
            let mut start = self.text.start_iter();
            let mut end = self.text.start_iter();
            if self.shown.borrow().is_empty() {
                end = self.text.end_iter();
            } else {
                end.forward_lines(removed);
            }
            self.text.delete(&mut start, &mut end);
        }
        let from = self.seen.get().max(b.dropped);
        for abs in from..b.total() {
            let Some(line) = b.abs(abs) else { continue };
            if q.is_empty() || line.to_lowercase().contains(&q) {
                self.append_line(line, &q);
                self.shown.borrow_mut().push_back(abs);
            }
        }
        self.seen.set(b.total());
        let shown = self.shown.borrow().len();
        // Notes and states.
        self.dropped.set_visible(b.dropped > 0 && q.is_empty());
        if b.dropped > 0 {
            let n = b.dropped as i64;
            self.dropped.set_label(&p(
                "{n} older line was dropped: TrueCtrl keeps the last {a1}.",
                "{n} older lines were dropped: TrueCtrl keeps the last {a1}.",
                n,
                &[("a1", &b.capacity)],
            ));
        }
        if b.is_empty() {
            self.status.set_label(t("Waiting for log lines…"));
            self.status.set_visible(true);
        } else if shown == 0 {
            self.status.set_label(&f("No line contains \"{a0}\"", &[("a0", &self.query.borrow().trim())]));
            self.status.set_visible(true);
        } else {
            self.status.set_visible(false);
        }
        self.matches.set_visible(!q.is_empty());
        if !q.is_empty() {
            self.matches.set_label(&p("{n} of {a1} lines", "{n} of {a1} lines", shown as i64, &[("a1", &b.len())]));
        }
        drop(b);
        if self.follow.get() && shown > 0 {
            self.scroll_end();
        }
    }

    fn scroll_end(self: &Rc<Self>) {
        let me = self.clone();
        glib::idle_add_local_once(move || {
            me.text.move_mark(&me.end_mark, &me.text.end_iter());
            me.view.scroll_to_mark(&me.end_mark, 0.0, false, 0.0, 1.0);
        });
    }
}
