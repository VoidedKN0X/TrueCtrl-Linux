// SPDX-License-Identifier: GPL-3.0-only
//! Schedules and task runs in words (ScheduleText.kt).

use gtk::glib;

use crate::api::protection::{LastRun, Schedule};
use crate::cron::Cron;
use crate::i18n::{f, t};

/// The weekday's name in the phone's language; 0 and 7 are Sunday.
fn weekday(dow: i64) -> String {
    let d = if dow == 7 { 0 } else { dow.clamp(0, 6) };
    // 7 January 2024 was a Sunday.
    glib::DateTime::from_local(2024, 1, 7 + d as i32, 12, 0, 0.0).ok().and_then(|x| x.format("%A").ok()).map(|s| s.to_string()).unwrap_or_default()
}

/// A schedule in words when it's a common one ("Every day at 00:00"), otherwise as cron fields.
pub fn schedule_text(s: Option<&Schedule>) -> String {
    let Some(s) = s else { return t("No schedule").into() };
    let minute = s.minute.trim().parse::<u32>().ok();
    let hour = s.hour.trim().parse::<u32>().ok();
    let all_days = s.dom == "*" && s.month == "*";
    let time = match (minute, hour) {
        (Some(m), Some(h)) => Some(format!("{h:02}:{m:02}")),
        _ => None,
    };
    if let (Some(m), true, true, true) = (minute, s.hour == "*", all_days, s.dow == "*") {
        return f("Every hour at minute {a0}", &[("a0", &m)]);
    }
    if let Some(time) = &time {
        if all_days && s.dow == "*" {
            return f("Every day at {a0}", &[("a0", time)]);
        }
        if let (true, Ok(d)) = (all_days, s.dow.trim().parse::<i64>()) {
            return f("Every {a0} at {a1}", &[("a0", &weekday(d)), ("a1", time)]);
        }
        if let (Ok(d), true, true) = (s.dom.trim().parse::<u32>(), s.month == "*", s.dow == "*") {
            return f("Day {a0} of every month at {a1}", &[("a0", &d), ("a1", time)]);
        }
    }
    f("Custom schedule: {a0}", &[("a0", &format!("{} {} {} {} {}", s.minute, s.hour, s.dom, s.month, s.dow))])
}

/// When the schedule runs next (Unix ms), or None when it can't be worked out.
pub fn next_run(s: Option<&Schedule>) -> Option<i64> {
    let s = s?;
    Cron::new(&s.minute, &s.hour, &s.dom, &s.month, &s.dow).next_after(crate::fmt::now_ms())
}

pub fn next_run_text(s: Option<&Schedule>, enabled: bool) -> Option<String> {
    if !enabled {
        return Some(t("Disabled").into());
    }
    let next = next_run(s)?;
    Some(f("Next run {a0}", &[("a0", &crate::fmt::date_time(next / 1000))]))
}

/// "Succeeded 2 hours ago", "Failed yesterday: <error>", "Running, 45%".
pub fn last_run_text(last: Option<&LastRun>) -> String {
    let Some(last) = last.filter(|l| !l.state.trim().is_empty()) else { return t("Hasn't run yet").into() };
    if last.running() {
        return match last.progress {
            Some(p) => f("Running, {a0}%", &[("a0", &(p as i64))]),
            None => t("Running").into(),
        };
    }
    if last.succeeded() {
        return match last.at_ms {
            Some(at) => f("Succeeded {a0}", &[("a0", &crate::fmt::relative_ms(at))]),
            None => t("Succeeded").into(),
        };
    }
    if last.failed() {
        let head = match last.at_ms {
            Some(at) => f("Failed {a0}", &[("a0", &crate::fmt::relative_ms(at))]),
            None => t("Failed").into(),
        };
        return match &last.error {
            Some(e) => format!("{head}: {e}"),
            None => head,
        };
    }
    let state = match last.state.as_str() {
        "PENDING" => t("Pending").to_string(),
        "HOLD" => t("On hold").to_string(),
        "ABORTED" => t("Aborted").to_string(),
        other => {
            let lower = other.to_lowercase();
            let mut c = lower.chars();
            c.next().map(|x| x.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
        }
    };
    match last.at_ms {
        Some(at) => format!("{state}  ·  {}", crate::fmt::relative_ms(at)),
        None => state,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(m: &str, h: &str, dom: &str, mon: &str, dow: &str) -> Schedule {
        Schedule { minute: m.into(), hour: h.into(), dom: dom.into(), month: mon.into(), dow: dow.into() }
    }

    #[test]
    fn words() {
        if crate::i18n::language() != "en" {
            return;
        }
        assert_eq!(schedule_text(None), "No schedule");
        assert_eq!(schedule_text(Some(&s("15", "*", "*", "*", "*"))), "Every hour at minute 15");
        assert_eq!(schedule_text(Some(&s("0", "3", "*", "*", "*"))), "Every day at 03:00");
        assert_eq!(schedule_text(Some(&s("30", "1", "5", "*", "*"))), "Day 5 of every month at 01:30");
        assert_eq!(schedule_text(Some(&s("*/5", "*", "*", "*", "*"))), "Custom schedule: */5 * * * *");
        assert!(schedule_text(Some(&s("0", "0", "*", "*", "0"))).starts_with("Every "));
        assert_eq!(last_run_text(None), "Hasn't run yet");
        let r = LastRun { state: "RUNNING".into(), progress: Some(45.6), ..Default::default() };
        assert_eq!(last_run_text(Some(&r)), "Running, 45%");
        let e = LastRun { state: "ERROR".into(), error: Some("boom".into()), ..Default::default() };
        assert_eq!(last_run_text(Some(&e)), "Failed: boom");
        let p = LastRun { state: "PENDING".into(), ..Default::default() };
        assert_eq!(last_run_text(Some(&p)), "Pending");
    }
}
