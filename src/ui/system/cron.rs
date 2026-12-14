// SPDX-License-Identifier: GPL-3.0-only
//! Cron jobs: what runs when and as whom; turn one on or off, or run it now (CronScreen.kt).

use std::rc::Rc;

use gtk::prelude::*;

use super::load::{Load, SheetAction, sheet, tint_row};
use crate::api::admin::{self, CronJob, Schedule};
use crate::data::session;
use crate::i18n::{f, t};
use crate::ui::{widgets, window::Window};

const ICON: &str = "alarm-symbolic";

/// The name of weekday `dow` (0 or 7 is Sunday) in the phone's language.
fn weekday(dow: u32) -> String {
    // 2024-01-07 was a Sunday.
    let day = if dow == 7 { 0 } else { dow.min(6) } as i32;
    gtk::glib::DateTime::from_local(2024, 1, 7 + day, 12, 0, 0.0).ok().and_then(|d| d.format("%A").ok()).map(|s| s.to_string()).unwrap_or_default()
}

/// A schedule in words when it's a common one ("Every day at 00:00"), otherwise as cron fields (ScheduleText.kt).
pub fn schedule_text(s: Option<&Schedule>) -> String {
    let Some(s) = s else { return t("No schedule").to_string() };
    let minute = s.minute.parse::<u32>().ok();
    let hour = s.hour.parse::<u32>().ok();
    let all_days = s.dom == "*" && s.month == "*";
    let time = minute.zip(hour).map(|(m, h)| format!("{h:02}:{m:02}"));
    match (minute, &time) {
        (Some(m), _) if s.hour == "*" && all_days && s.dow == "*" => f("Every hour at minute {a0}", &[("a0", &m)]),
        (_, Some(time)) if all_days && s.dow == "*" => f("Every day at {a0}", &[("a0", time)]),
        (_, Some(time)) if all_days && s.dow.parse::<u32>().is_ok() => f("Every {a0} at {a1}", &[("a0", &weekday(s.dow.parse().unwrap_or(0))), ("a1", time)]),
        (_, Some(time)) if s.dom.parse::<u32>().is_ok() && s.month == "*" && s.dow == "*" => f("Day {a0} of every month at {a1}", &[("a0", &s.dom.parse::<u32>().unwrap_or(0)), ("a1", time)]),
        _ => f("Custom schedule: {a0}", &[("a0", &format!("{} {} {} {} {}", s.minute, s.hour, s.dom, s.month, s.dow))]),
    }
}

struct Allowed {
    toggle: bool,
    run: bool,
}

fn allowed() -> Allowed {
    let can_write = !session::read_only() && session::caps().is_some_and(|c| c.has_role("SYSTEM_CRON_WRITE"));
    Allowed { toggle: can_write && session::has("cronjob.update"), run: can_write && session::has("cronjob.run") }
}

pub fn open(win: &Window) {
    Load::open(
        win,
        t("Cron jobs"),
        ICON,
        t("Couldn't load cron jobs"),
        60,
        || {
            let c = session::require();
            async move { Ok(admin::cron_jobs(&c?).await?) }
        },
        show,
    );
}

fn show(l: &Rc<Load<Vec<CronJob>>>, body: &gtk::Box, jobs: Vec<CronJob>) {
    let a = allowed();
    let g = widgets::Group::new(None);
    g.set_footer(if session::read_only() {
        Some(t("Read-only mode is on for this server, so changes are hidden. Turn it off in Servers to make changes."))
    } else if !a.toggle && !a.run && !jobs.is_empty() {
        Some(t("Your TrueNAS user can look at cron jobs, but not run or change them."))
    } else {
        None
    });
    if jobs.is_empty() {
        g.add(&widgets::row(t("No cron jobs"), Some(t("Cron jobs are made in the TrueNAS web UI, under System › Advanced Settings.")), None));
    }
    let any = a.toggle || a.run;
    for j in jobs {
        let mut lines: Vec<String> = vec![];
        if !j.description.trim().is_empty() {
            lines.push(j.command.clone());
        }
        let mut when = vec![schedule_text(j.schedule.as_ref())];
        if !j.user.trim().is_empty() {
            when.push(f("as {a0}", &[("a0", &j.user)]));
        }
        if !j.enabled {
            when.push(t("Turned off").to_string());
        }
        lines.push(when.join("  ·  "));
        let on = any.then(|| {
            let (weak, j) = (Rc::downgrade(l), j.clone());
            move || {
                if let Some(l) = weak.upgrade().filter(|l| !l.busy()) {
                    menu(&l, &j);
                }
            }
        });
        g.add(&tint_row(j.name(), Some(&lines.join("\n")), Some(ICON), if j.enabled { "ok" } else { "idle" }, any, on));
    }
    body.append(&g.root);
}

fn menu(l: &Rc<Load<Vec<CronJob>>>, j: &CronJob) {
    let a = allowed();
    let mut actions = vec![];
    if a.run {
        let (l2, j2) = (l.clone(), j.clone());
        actions.push(SheetAction::new(t("Run now"), Some(t("Runs the command once, right away")), move || {
            let l3 = l2.clone();
            let id = j2.id;
            widgets::confirm(
                &l2.win,
                t("Run this cron job now?"),
                Some(&f("TrueNAS runs this command once, as {a1}:\n\n{a0}", &[("a0", &j2.command), ("a1", &j2.user)])),
                t("Run now"),
                false,
                move || {
                    let c = session::require();
                    l3.change(t("Cron job started. It shows under Jobs.").to_string(), async move { Ok(admin::run_cron(&c?, id).await?) });
                },
            );
        }));
    }
    if a.toggle {
        let (l2, id, enabled) = (l.clone(), j.id, j.enabled);
        actions.push(SheetAction::new(if enabled { t("Turn off") } else { t("Turn on") }, None, move || {
            let c = session::require();
            l2.change(if enabled { t("Cron job turned off") } else { t("Cron job turned on") }.to_string(), async move { Ok(admin::set_cron_enabled(&c?, id, !enabled).await?) });
        }));
    }
    sheet(&l.win, j.name(), actions);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(m: &str, h: &str, dom: &str, mon: &str, dow: &str) -> Schedule {
        Schedule { minute: m.into(), hour: h.into(), dom: dom.into(), month: mon.into(), dow: dow.into() }
    }

    #[test]
    fn schedules() {
        assert_eq!(schedule_text(None), "No schedule");
        assert_eq!(schedule_text(Some(&s("5", "*", "*", "*", "*"))), "Every hour at minute 5");
        assert_eq!(schedule_text(Some(&s("0", "3", "*", "*", "*"))), "Every day at 03:00");
        assert_eq!(schedule_text(Some(&s("30", "2", "1", "*", "*"))), "Day 1 of every month at 02:30");
        assert_eq!(schedule_text(Some(&s("*/5", "*", "*", "*", "1-5"))), "Custom schedule: */5 * * * 1-5");
    }
}
