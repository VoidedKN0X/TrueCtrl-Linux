// SPDX-License-Identifier: GPL-3.0-only
//! Recent TrueNAS jobs with live progress; running ones that allow it can be stopped (JobsScreen.kt).

use std::cell::Cell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;

use super::load::Load;
use crate::api::jobs::JobInfo;
use crate::api::system;
use crate::data::session;
use crate::i18n::{f, t};
use crate::ui::{widgets, window::Window};

const ICON: &str = "view-list-bullet-symbolic";

fn job_name(j: &JobInfo) -> String {
    j.description.clone().unwrap_or_else(|| j.method.clone())
}

fn state_text(j: &JobInfo) -> String {
    match j.state.as_str() {
        "SUCCESS" => t("Succeeded").to_string(),
        "FAILED" => match &j.error {
            Some(e) => format!("{}: {e}", t("Failed")),
            None => t("Failed").to_string(),
        },
        "ABORTED" => t("Stopped").to_string(),
        "WAITING" => t("Waiting").to_string(),
        "RUNNING" => {
            let head = match j.percent {
                Some(p) => f("Running, {a0}%", &[("a0", &(p as i64))]),
                None => t("Running").to_string(),
            };
            match &j.progress_text {
                Some(d) => format!("{head}: {d}"),
                None => head,
            }
        }
        other => other.to_string(),
    }
}

pub fn open(win: &Window) {
    let any_active = Rc::new(Cell::new(false));
    let active2 = any_active.clone();
    let (l, _) = Load::open(
        win,
        t("Jobs"),
        ICON,
        t("Couldn't load jobs"),
        10,
        || {
            let c = session::require();
            async move { Ok(system::jobs(&c?).await?) }
        },
        move |l, body, list: Vec<JobInfo>| {
            active2.set(list.iter().any(JobInfo::active));
            show(l, body, list);
        },
    );
    // Faster while something runs, so progress moves.
    let weak = Rc::downgrade(&l);
    glib::timeout_add_seconds_local(2, move || {
        let Some(l) = weak.upgrade() else { return glib::ControlFlow::Break };
        if any_active.get() && l.top.is_mapped() && session::access().connected {
            l.refresh();
        }
        glib::ControlFlow::Continue
    });
}

fn show(l: &Rc<Load<Vec<JobInfo>>>, body: &gtk::Box, list: Vec<JobInfo>) {
    if list.is_empty() {
        body.append(&widgets::empty(ICON, t("No jobs"), Some(t("TrueNAS hasn't run any jobs since it started."))));
        return;
    }
    // Stopping a job is a change: not in read-only mode.
    let can_abort = !session::read_only();
    let (running, done): (Vec<JobInfo>, Vec<JobInfo>) = list.into_iter().partition(JobInfo::active);
    for (title, jobs, abortable) in [(t("Running"), running, can_abort), (t("Recent"), done, false)] {
        if jobs.is_empty() {
            continue;
        }
        let g = widgets::Group::new(Some(title));
        for j in jobs {
            g.add(&job_row(l, j, abortable));
        }
        body.append(&g.root);
    }
}

fn job_row(l: &Rc<Load<Vec<JobInfo>>>, j: JobInfo, can_abort: bool) -> gtk::ListBoxRow {
    let row = gtk::ListBoxRow::builder().activatable(false).build();
    let col = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    line.set_margin_start(12);
    line.set_margin_end(12);
    line.set_margin_top(10);
    line.set_margin_bottom(10);
    let texts = gtk::Box::new(gtk::Orientation::Vertical, 2);
    texts.set_hexpand(true);
    texts.set_valign(gtk::Align::Center);
    let title = gtk::Label::builder().label(job_name(&j)).xalign(0.0).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).build();
    if j.state == "FAILED" {
        title.add_css_class("error-text");
    }
    texts.append(&title);
    let mut sub: Vec<String> = vec![];
    if j.description.is_some() {
        sub.push(j.method.clone());
    }
    sub.push(state_text(&j));
    if let Some(ms) = j.finished_ms.or(j.started_ms) {
        sub.push(crate::fmt::relative_ms(ms));
    }
    texts.append(&gtk::Label::builder().label(sub.join("\n")).xalign(0.0).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).css_classes(["caption", "dim-label"]).build());
    line.append(&texts);
    if can_abort && j.abortable && j.active() {
        let b = gtk::Button::builder().label(t("Stop")).css_classes(["flat"]).valign(gtk::Align::Center).build();
        let (weak, job) = (Rc::downgrade(l), j.clone());
        b.connect_clicked(move |_| {
            let Some(l) = weak.upgrade() else { return };
            let l2 = l.clone();
            let id = job.id;
            widgets::confirm(
                &l.win,
                t("Stop this job?"),
                Some(&f("{a0} is stopped where it is. Some jobs leave things half done when stopped.", &[("a0", &job_name(&job))])),
                t("Stop"),
                true,
                move || {
                    let c = session::require();
                    l2.change(t("Job stopped").to_string(), async move { Ok(system::abort_job(&c?, id).await?) });
                },
            );
        });
        line.append(&b);
    }
    col.append(&line);
    if j.active() {
        let bar = widgets::progress(j.percent.map(|p| p / 100.0).unwrap_or(0.0), "accent");
        bar.add_css_class("sys-job-progress");
        if j.percent.is_none() {
            bar.set_pulse_step(0.08);
            let weak = bar.downgrade();
            glib::timeout_add_local(std::time::Duration::from_millis(120), move || {
                let Some(b) = weak.upgrade() else { return glib::ControlFlow::Break };
                if b.parent().is_none() {
                    return glib::ControlFlow::Break;
                }
                b.pulse();
                glib::ControlFlow::Continue
            });
        }
        col.append(&bar);
    }
    row.set_child(Some(&col));
    row
}
