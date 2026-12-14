// SPDX-License-Identifier: GPL-3.0-only
//! The UPS: whether the service runs, the battery and power readings, TrueNAS's UPS alerts and how
//! it's set up (UpsScreen.kt).

use std::rc::Rc;

use adw::prelude::*;
use serde_json::json;

use super::load::{Load, tint_row};
use crate::api::J;
use crate::api::admin::{self, UpsStatus};
use crate::api::system::AlertBrief;
use crate::data::session;
use crate::i18n::{f, t};
use crate::ui::{widgets, window::Window};

const ICON: &str = "battery-full-charging-symbolic";

struct Data {
    ups: UpsStatus,
    /// TrueNAS reports "on battery", "battery low" and "lost contact" as alerts of the UPS classes.
    alerts: Vec<AlertBrief>,
}

pub fn open(win: &Window) {
    Load::open(
        win,
        t("UPS"),
        ICON,
        t("Couldn't load the UPS status"),
        30,
        || {
            let (c, caps) = (session::require(), session::caps());
            async move {
                let c = c?;
                let caps = caps.ok_or_else(|| anyhow::Error::new(crate::api::TnError::Unreachable("no connection".into())))?;
                let ups = admin::ups(&c, &caps).await?;
                let alerts = if caps.has("alert.list") {
                    c.call("alert.list", json!([])).await.map(|a| a.arr().iter().filter_map(AlertBrief::from).collect()).unwrap_or_default()
                } else {
                    vec![]
                };
                Ok(Data { ups, alerts })
            }
        },
        show,
    );
}

/// An alert's text without its bits of HTML (AlertText.kt).
pub(crate) fn alert_text(raw: &str) -> String {
    if !raw.contains('<') && !raw.contains('&') {
        return raw.trim().to_string();
    }
    let mut out = String::new();
    let mut rest = raw;
    while let Some(i) = rest.find('<') {
        out.push_str(&rest[..i]);
        let Some(j) = rest[i..].find('>') else {
            out.push_str(&rest[i..]);
            rest = "";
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
    let mut s = lines.join("\n");
    while s.contains("\n\n\n") {
        s = s.replace("\n\n\n", "\n\n");
    }
    s.trim().to_string()
}

fn severity_icon(severity: &str) -> gtk::Image {
    let (icon, tint, label) = match severity {
        "critical" => ("dialog-error-symbolic", "error", t("Critical")),
        "warning" => ("dialog-warning-symbolic", "warning", t("Warning")),
        _ => ("dialog-information-symbolic", "", t("Info")),
    };
    let img = gtk::Image::from_icon_name(icon);
    img.add_css_class("sys-icon");
    if !tint.is_empty() {
        img.add_css_class(tint);
    }
    img.set_tooltip_text(Some(label));
    img
}

fn volts(v: f64) -> String {
    format!("{} V", crate::fmt::one(v))
}

fn percent(v: f64) -> String {
    f("{a0}%", &[("a0", &(v as i64))])
}

fn show(_l: &Rc<Load<Data>>, body: &gtk::Box, d: Data) {
    let ups = d.ups;
    let running = ups.service.as_ref().is_some_and(|s| s.running());
    let none = None::<fn()>;
    let g = widgets::Group::new(Some(t("Status")));
    let sub = if running {
        t("TrueNAS is watching the UPS")
    } else if ups.service.as_ref().is_some_and(|s| s.enable) {
        t("It's set to start on boot but stopped. Check the UPS cable and the service in the TrueNAS web UI.")
    } else {
        t("TrueNAS isn't watching a UPS. Turn the service on in the TrueNAS web UI if one is connected.")
    };
    g.add(&tint_row(if running { t("The UPS service is running") } else { t("The UPS service isn't running") }, Some(sub), Some(ICON), if running { "ok" } else { "idle" }, false, none));
    for a in d.alerts.iter().filter(|a| !a.dismissed && a.klass.to_uppercase().starts_with("UPS")) {
        let r = widgets::row(&alert_text(&a.text), None, None);
        r.set_title_lines(0);
        r.add_suffix(&severity_icon(a.severity()));
        g.add(&r);
    }
    body.append(&g.root);

    if running {
        let g = widgets::Group::new(Some(t("Readings")));
        if ups.has_readings() {
            g.set_footer(Some(t("The newest values from TrueNAS reporting, which can be a minute or two old.")));
        } else {
            g.add(&widgets::row(t("No readings yet"), Some(t("TrueNAS has no graphs for this UPS (yet), or your user can't read reporting.")), None));
        }
        let readings: [(Option<f64>, &str, fn(f64) -> String); 7] = [
            (ups.charge, t("Battery charge"), percent),
            (ups.runtime_seconds, t("Runtime on battery"), |v| crate::fmt::uptime(v as i64)),
            (ups.load, t("Load"), percent),
            (ups.input_voltage, t("Input voltage"), volts),
            (ups.output_voltage, t("Output voltage"), volts),
            (ups.battery_voltage, t("Battery voltage"), volts),
            (ups.temperature, t("Temperature"), |v| format!("{v:.0} °C")),
        ];
        for (v, label, fmt) in readings {
            if let Some(v) = v {
                g.add(&widgets::row(label, Some(&fmt(v)), None));
            }
        }
        body.append(&g.root);
    }

    let sep = "  ·  ";
    let g = widgets::Group::new(Some(t("Setup")));
    let name: Vec<&str> = [ups.identifier.as_str(), ups.description.as_str()].into_iter().filter(|s| !s.trim().is_empty()).collect();
    g.add(&widgets::row(t("Name"), Some(&if name.is_empty() { t("—").to_string() } else { name.join(sep) }), None));
    let slave = ups.mode == "SLAVE";
    let mut mode = if slave { t("Shared by another server") } else { t("Connected to this server") }.to_string();
    if slave && !ups.remote_host.trim().is_empty() {
        mode = format!("{mode}{sep}{}", ups.remote_host);
    }
    g.add(&widgets::row(t("Mode"), Some(&mode), None));
    if !slave {
        let driver = ups.driver.split('$').next().unwrap_or("").to_string();
        let parts: Vec<&str> = [driver.as_str(), ups.port.as_str()].into_iter().filter(|s| !s.trim().is_empty()).collect();
        g.add(&widgets::row(t("Driver and port"), Some(&if parts.is_empty() { t("—").to_string() } else { parts.join(sep) }), None));
    }
    let mut shutdown = if ups.shutdown == "LOWBATT" { t("When the battery is low") } else { t("When the UPS goes on battery") }.to_string();
    if let Some(s) = ups.shutdown_timer {
        shutdown = format!("{shutdown}{sep}{}", f("after {a0} s", &[("a0", &s)]));
    }
    g.add(&widgets::row(t("Shuts TrueNAS down"), Some(&shutdown), None));
    body.append(&g.root);
}

#[cfg(test)]
mod tests {
    #[test]
    fn alert_html() {
        assert_eq!(super::alert_text("UPS <b>ups</b> is on battery.<br>Runtime: 5&nbsp;min"), "UPS ups is on battery.\nRuntime: 5 min");
        assert_eq!(super::alert_text(" plain "), "plain");
    }
}
