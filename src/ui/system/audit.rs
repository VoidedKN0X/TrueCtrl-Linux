// SPDX-License-Identifier: GPL-3.0-only
//! TrueNAS's audit log, newest first: who did what, from where, and whether it worked (AuditScreen.kt).
//! Pick the part of the log (TrueNAS itself, SMB, sudo, system), show only what failed, and load older
//! entries a hundred at a time.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;

use super::load::{Fact, Load, facts_sheet};
use crate::api::admin::{self, AUDIT_PAGE, AUDIT_SERVICES, AuditEntry};
use crate::data::session;
use crate::i18n::t;
use crate::ui::{widgets, window::Window};

const ICON: &str = "x-office-document-symbolic";

/// The audit log's parts in words.
fn service_name(s: &str) -> String {
    match s {
        "MIDDLEWARE" => t("TrueNAS").to_string(),
        "SMB" => "SMB".into(),
        "SUDO" => "sudo".into(),
        "SYSTEM" => t("System").to_string(),
        other => other.to_string(),
    }
}

/// The date with the time to the second ("%x" is the American order in the phone's C library).
fn when(ms: i64) -> String {
    format!("{}, {}", crate::fmt::date(ms / 1000), crate::fmt::clock(ms / 1000))
}

#[derive(Clone)]
struct Filter {
    service: Rc<RefCell<String>>,
    failed_only: Rc<Cell<bool>>,
}

impl Filter {
    fn load(&self) -> impl Fn() -> std::pin::Pin<Box<dyn std::future::Future<Output = anyhow::Result<Vec<AuditEntry>>> + Send>> + 'static {
        let (service, failed) = (self.service.borrow().clone(), self.failed_only.get());
        move || {
            let c = session::require();
            let service = service.clone();
            Box::pin(async move { Ok(admin::audit(&c?, &service, failed, 0).await?) })
        }
    }
}

pub fn open(win: &Window) {
    let filter = Filter { service: Rc::new(RefCell::new("MIDDLEWARE".into())), failed_only: Rc::new(Cell::new(false)) };
    let f2 = filter.clone();
    // Not refreshed on its own: the list would move under your finger. Refresh for the newest.
    let (l, _) = Load::open(win, t("Audit log"), ICON, t("Couldn't load the audit log"), 3600, filter.load(), move |l, body, first| show(l, body, first, &f2));
    let bar = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    bar.add_css_class("filter-chips");
    bar.set_margin_start(14);
    bar.set_margin_end(14);
    bar.set_margin_top(4);
    bar.set_margin_bottom(6);
    let mut first: Option<gtk::ToggleButton> = None;
    for s in AUDIT_SERVICES {
        let b = gtk::ToggleButton::builder().label(service_name(s)).active(s == "MIDDLEWARE").build();
        if let Some(f) = &first {
            b.set_group(Some(f));
        } else {
            first = Some(b.clone());
        }
        let (weak, filter) = (Rc::downgrade(&l), filter.clone());
        b.connect_toggled(move |b| {
            if !b.is_active() {
                return;
            }
            filter.service.replace(s.to_string());
            if let Some(l) = weak.upgrade() {
                l.set_load(filter.load());
            }
        });
        bar.append(&b);
    }
    let failed = gtk::ToggleButton::builder().label(t("Only failed")).build();
    {
        let (weak, filter) = (Rc::downgrade(&l), filter.clone());
        failed.connect_toggled(move |b| {
            filter.failed_only.set(b.is_active());
            if let Some(l) = weak.upgrade() {
                l.set_load(filter.load());
            }
        });
    }
    bar.append(&failed);
    l.top.append(&gtk::ScrolledWindow::builder().vscrollbar_policy(gtk::PolicyType::Never).hscrollbar_policy(gtk::PolicyType::External).child(&bar).build());
}

fn entry_row(win: &Window, e: AuditEntry) -> adw::ActionRow {
    let title = e.summary.clone().unwrap_or_else(|| if e.event.trim().is_empty() { t("—").to_string() } else { e.event.clone() });
    let sep = "  ·  ";
    let mut first: Vec<String> = vec![];
    if !e.success {
        first.push(t("Failed").to_string());
    }
    for s in [&e.username, &e.address] {
        if !s.trim().is_empty() {
            first.push(s.clone());
        }
    }
    let mut second: Vec<String> = vec![];
    if let Some(ms) = e.at_ms {
        second.push(when(ms));
    }
    if e.summary.is_some() && !e.event.trim().is_empty() {
        second.push(e.event.clone());
    }
    let lines: Vec<String> = [first.join(sep), second.join(sep)].into_iter().filter(|s| !s.is_empty()).collect();
    let r = super::tint_row(&title, Some(&lines.join("\n")), None, "", true, None::<fn()>);
    if !e.success {
        r.add_css_class("sys-failed");
    }
    r.set_activatable(true);
    let w = win.clone();
    r.connect_activated(move |_| detail(&w, &e));
    r
}

fn detail(win: &Window, e: &AuditEntry) {
    let dash = |s: &str| if s.trim().is_empty() { t("—").to_string() } else { s.to_string() };
    let event: Vec<String> = [service_name(&e.service), e.event.clone()].into_iter().filter(|s| !s.trim().is_empty()).collect();
    let facts: Vec<Fact> = vec![
        (t("Result").into(), if e.success { t("Worked") } else { t("Failed") }.into()),
        (t("User").into(), dash(&e.username)),
        (t("From").into(), dash(&e.address)),
        (t("Event").into(), event.join("  ·  ")),
    ];
    let extra = (!e.data.is_null()).then(|| {
        let b = gtk::Box::new(gtk::Orientation::Vertical, 4);
        b.append(&widgets::label(t("Details")));
        let text = serde_json::to_string_pretty(&e.data).unwrap_or_else(|_| e.data.to_string());
        let tv = gtk::TextView::builder().editable(false).cursor_visible(false).monospace(true).wrap_mode(gtk::WrapMode::WordChar).css_classes(["sys-json"]).build();
        tv.buffer().set_text(&text);
        b.append(&tv);
        widgets::follows_width(&tv);
        b.upcast::<gtk::Widget>()
    });
    let title = e.summary.clone().unwrap_or_else(|| e.event.clone());
    facts_sheet(win, &title, e.at_ms.map(when).as_deref(), facts, extra);
}

fn show(l: &Rc<Load<Vec<AuditEntry>>>, body: &gtk::Box, first: Vec<AuditEntry>, filter: &Filter) {
    let g = widgets::Group::new(None);
    if first.is_empty() {
        g.add(&widgets::row(t("Nothing in this part of the log"), Some(t("Pick another part, or turn off \"Only failed\".")), None));
    }
    let count = Rc::new(Cell::new(first.len()));
    let more = first.len() >= AUDIT_PAGE;
    for e in first {
        g.add(&entry_row(&l.win, e));
    }
    body.append(&g.root);
    if !more {
        return;
    }
    // Older pages, added below the first one; a fresh first page starts over.
    let foot = gtk::Box::new(gtk::Orientation::Vertical, 4);
    foot.set_halign(gtk::Align::Center);
    foot.set_margin_top(8);
    let error = gtk::Label::builder().wrap(true).justify(gtk::Justification::Center).css_classes(["caption", "error-text"]).visible(false).build();
    let button = gtk::Button::builder().label(t("Load older entries")).css_classes(["flat"]).build();
    foot.append(&error);
    foot.append(&button);
    body.append(&foot);
    let (service, failed) = (filter.service.borrow().clone(), filter.failed_only.get());
    let (list, win) = (g.list.clone(), l.win.clone());
    button.connect_clicked(move |b| {
        b.set_sensitive(false);
        b.set_label(t("Loading…"));
        error.set_visible(false);
        let (b, error, list, win, count, foot) = (b.clone(), error.clone(), list.clone(), win.clone(), count.clone(), foot.clone());
        let c = session::require();
        let (service, offset) = (service.clone(), count.get());
        crate::rt::spawn_local(async move {
            let r = crate::rt::run(async move { Ok::<_, anyhow::Error>(admin::audit(&c?, &service, failed, offset).await?) }).await;
            b.set_sensitive(true);
            b.set_label(t("Load older entries"));
            match r {
                Ok(page) => {
                    let full = page.len() >= AUDIT_PAGE;
                    count.set(count.get() + page.len());
                    for e in page {
                        list.append(&entry_row(&win, e));
                    }
                    foot.set_visible(full);
                }
                Err(e) => {
                    error.set_label(&crate::ui::util::humanize(&e));
                    error.set_visible(true);
                }
            }
        });
    });
}
