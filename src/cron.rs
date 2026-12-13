// SPDX-License-Identifier: GPL-3.0-only
//! The cron schedules TrueNAS uses for its tasks (Cron.kt): minute, hour, day of month, month, day of
//! week, with `*`, `*/n`, lists (`1,15`), ranges (`1-5`) and names (`mon`, `jan`). Like cron, when both
//! day of month and day of week are restricted, a day matching either one runs. TrueNAS runs schedules
//! in its own time zone; the phone's zone is used here, which matches for a NAS in the same place.

use std::collections::BTreeSet;

use gtk::glib;

pub struct Cron {
    minutes: Option<BTreeSet<u32>>,
    hours: Option<BTreeSet<u32>>,
    doms: Option<BTreeSet<u32>>,
    months: Option<BTreeSet<u32>>,
    dows: Option<BTreeSet<u32>>,
    dom_any: bool,
    dow_any: bool,
}

impl Cron {
    pub fn new(minute: &str, hour: &str, dom: &str, month: &str, dow: &str) -> Cron {
        Cron {
            minutes: parse(minute, 0, 59),
            hours: parse(hour, 0, 23),
            doms: parse(dom, 1, 31),
            months: parse(month, 1, 12),
            // 0 and 7 are both Sunday.
            dows: parse(dow, 0, 7).map(|s| s.into_iter().map(|d| if d == 7 { 0 } else { d }).collect()),
            dom_any: dom.trim() == "*",
            dow_any: dow.trim() == "*",
        }
    }

    /// The first run at or after `from_ms`, within about 14 months, as Unix ms; None when the schedule
    /// never runs (or can't be read).
    pub fn next_after(&self, from_ms: i64) -> Option<i64> {
        let hours = self.hours.as_ref()?;
        let minutes = self.minutes.as_ref()?;
        let start = glib::DateTime::from_unix_local(from_ms.div_euclid(1000)).ok()?;
        // Whole minutes: a run at the current minute counts only when its second hasn't passed.
        let start_s = from_ms.div_euclid(1000) + if from_ms.rem_euclid(1000) > 0 { 1 } else { 0 };
        let mut day = glib::DateTime::from_local(start.year(), start.month(), start.day_of_month(), 0, 0, 0.0).ok()?;
        for _ in 0..430 {
            if self.day_matches(&day) {
                for &h in hours {
                    for &m in minutes {
                        if let Ok(t) = glib::DateTime::from_local(day.year(), day.month(), day.day_of_month(), h as i32, m as i32, 0.0) {
                            // A time skipped by a clock change comes out shifted; only take exact matches.
                            if t.hour() as u32 == h && t.minute() as u32 == m && t.to_unix() >= start_s {
                                return Some(t.to_unix() * 1000);
                            }
                        }
                    }
                }
            }
            day = day.add_days(1).ok()?;
        }
        None
    }

    fn day_matches(&self, d: &glib::DateTime) -> bool {
        if !self.months.as_ref().is_some_and(|m| m.contains(&(d.month() as u32))) {
            return false;
        }
        let dom_ok = self.doms.as_ref().is_some_and(|s| s.contains(&(d.day_of_month() as u32)));
        // glib: 1 = Monday … 7 = Sunday; cron: 0 = Sunday.
        let dow = (d.day_of_week() % 7) as u32;
        let dow_ok = self.dows.as_ref().is_some_and(|s| s.contains(&dow));
        match (self.dom_any, self.dow_any) {
            (true, true) => true,
            (true, false) => dow_ok,
            (false, true) => dom_ok,
            (false, false) => dom_ok || dow_ok,
        }
    }
}

fn value(s: &str) -> Option<u32> {
    let s = s.trim().to_lowercase();
    let names = ["sun", "mon", "tue", "wed", "thu", "fri", "sat"];
    let months = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];
    let head: String = s.chars().take(3).collect();
    if let Some(i) = names.iter().position(|n| *n == head) {
        return Some(i as u32);
    }
    if let Some(i) = months.iter().position(|n| *n == head) {
        return Some(i as u32 + 1);
    }
    s.parse().ok()
}

/// The set of values a field allows; None when it can't be read.
pub fn parse(field: &str, min: u32, max: u32) -> Option<BTreeSet<u32>> {
    let mut out = BTreeSet::new();
    for part in field.split(',') {
        let p = part.trim();
        if p.is_empty() {
            return None;
        }
        let mut it = p.splitn(2, '/');
        let range = it.next().unwrap_or("");
        let step: u32 = match it.next() {
            Some(s) => s.trim().parse().ok().filter(|s| *s > 0)?,
            None => 1,
        };
        let (lo, hi) = if range == "*" {
            (min, max)
        } else if let Some((a, b)) = range.split_once('-') {
            (value(a)?, value(b)?)
        } else {
            let v = value(range)?;
            (v, if p.contains('/') { max } else { v })
        };
        if lo > hi {
            return None;
        }
        let mut v = lo;
        while v <= hi {
            if (min..=max).contains(&v) {
                out.insert(v);
            }
            v += step;
        }
    }
    if out.is_empty() { None } else { Some(out) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fields() {
        assert_eq!(parse("*/15", 0, 59).unwrap().into_iter().collect::<Vec<_>>(), vec![0, 15, 30, 45]);
        assert_eq!(parse("1-5", 0, 7).unwrap().len(), 5);
        assert_eq!(parse("mon,fri", 0, 7).unwrap().into_iter().collect::<Vec<_>>(), vec![1, 5]);
        assert_eq!(parse("jan", 1, 12).unwrap().into_iter().collect::<Vec<_>>(), vec![1]);
        assert!(parse("", 0, 59).is_none());
        assert!(parse("5-1", 0, 59).is_none());
        assert!(parse("*/0", 0, 59).is_none());
    }

    #[test]
    fn next_run() {
        // Daily at 00:00: the next run is within a day, at local midnight.
        let now = glib::DateTime::now_local().unwrap();
        let next = Cron::new("0", "0", "*", "*", "*").next_after(now.to_unix() * 1000).unwrap();
        let t = glib::DateTime::from_unix_local(next / 1000).unwrap();
        assert_eq!((t.hour(), t.minute()), (0, 0));
        assert!(next / 1000 - now.to_unix() <= 86_400);
        // Never (31 February).
        assert!(Cron::new("0", "0", "31", "2", "*").next_after(now.to_unix() * 1000).is_none());
    }
}
