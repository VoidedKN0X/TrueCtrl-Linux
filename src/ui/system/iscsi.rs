// SPDX-License-Identifier: GPL-3.0-only
//! iSCSI at a glance: the service, each target with what it shares and to whom, the extents and who
//! is connected (IscsiScreen.kt).

use std::rc::Rc;

use adw::prelude::*;

use super::load::{Load, tint_row};
use crate::api::admin::{self, IscsiExtent, IscsiOverview};
use crate::data::session;
use crate::i18n::{f, t};
use crate::ui::{widgets, window::Window};

const ICON: &str = "network-transmit-receive-symbolic";

pub fn open(win: &Window) {
    Load::open(
        win,
        t("iSCSI"),
        ICON,
        t("Couldn't load iSCSI"),
        30,
        || {
            let (c, caps) = (session::require(), session::caps());
            async move {
                let caps = caps.ok_or_else(|| anyhow::Error::new(crate::api::TnError::Unreachable("no connection".into())))?;
                Ok(admin::iscsi(&c?, &caps).await?)
            }
        },
        show,
    );
}

fn extent_line(e: &IscsiExtent) -> String {
    [e.name.as_str(), e.source.as_str()].into_iter().filter(|s| !s.trim().is_empty()).collect::<Vec<_>>().join("  ·  ")
}

fn show(_l: &Rc<Load<IscsiOverview>>, body: &gtk::Box, i: IscsiOverview) {
    let sep = "  ·  ";
    let running = i.service.as_ref().is_some_and(|s| s.running());
    let g = widgets::Group::new(Some(t("Service")));
    let mut sub = vec![if i.service.as_ref().is_some_and(|s| s.enable) { t("Starts on boot") } else { t("Doesn't start on boot") }.to_string()];
    if let Some(p) = i.listen_port {
        sub.push(f("Port {a0}", &[("a0", &p)]));
    }
    g.add(&tint_row(
        if running { t("The iSCSI service is running") } else { t("The iSCSI service isn't running") },
        Some(&sub.join(sep)),
        Some(ICON),
        if running { "ok" } else { "idle" },
        false,
        None::<fn()>,
    ));
    if !i.basename.trim().is_empty() {
        g.add(&widgets::row(t("Base name"), Some(&i.basename), None));
    }
    body.append(&g.root);

    let g = widgets::Group::new(Some(t("Targets")));
    if i.targets.is_empty() {
        g.add(&widgets::row(t("No targets"), None, None));
    }
    for tg in &i.targets {
        let mut lines: Vec<String> = vec![];
        if let Some(a) = &tg.alias {
            lines.push(a.clone());
        }
        if !tg.mode.trim().is_empty() && tg.mode != "ISCSI" {
            lines.push(f("Mode {a0}", &[("a0", &tg.mode)]));
        }
        if tg.luns.is_empty() {
            lines.push(t("Shares nothing yet (no extent attached)").to_string());
        }
        for l in &tg.luns {
            let what = l.extent.as_ref().map(extent_line).unwrap_or_else(|| t("—").to_string());
            lines.push(f("LUN {a0}: {a1}", &[("a0", &l.lun_id), ("a1", &what)]));
        }
        for gr in &tg.groups {
            let portal = if gr.portal.trim().is_empty() { t("—").to_string() } else { gr.portal.clone() };
            let who = gr.initiators.clone().filter(|s| !s.trim().is_empty()).unwrap_or_else(|| t("anyone").to_string());
            let mut parts = vec![f("Portal {a0}", &[("a0", &portal)]), f("Initiators: {a0}", &[("a0", &who)])];
            if !gr.auth_method.trim().is_empty() && gr.auth_method != "NONE" {
                parts.push(gr.auth_method.replace('_', " "));
            }
            lines.push(parts.join(sep));
        }
        if !tg.networks.is_empty() {
            lines.push(f("Allowed networks: {a0}", &[("a0", &tg.networks.join(", "))]));
        }
        let title = if i.basename.trim().is_empty() { tg.name.clone() } else { format!("{}:{}", i.basename, tg.name) };
        let r = widgets::row(&title, Some(&lines.join("\n")), None);
        r.set_subtitle_lines(0);
        widgets::plain_breaks(&r);
        g.add(&r);
    }
    body.append(&g.root);

    let g = widgets::Group::new(Some(t("Extents")));
    if i.extents.is_empty() {
        g.add(&widgets::row(t("No extents"), None, None));
    }
    for e in &i.extents {
        let mut parts: Vec<String> = vec![];
        if !e.source.trim().is_empty() {
            parts.push(e.source.clone());
        }
        parts.push(if e.kind == "FILE" { t("File") } else { t("Zvol") }.to_string());
        if !e.enabled {
            parts.push(t("Turned off").to_string());
        }
        if e.read_only {
            parts.push(t("Read-only").to_string());
        }
        if e.locked {
            parts.push(t("Locked").to_string());
        }
        if !e.comment.trim().is_empty() {
            parts.push(e.comment.clone());
        }
        let r = widgets::row(&e.name, Some(&parts.join(sep)), None);
        widgets::plain_breaks(&r);
        g.add(&r);
    }
    body.append(&g.root);

    if let Some(sessions) = &i.sessions {
        let g = widgets::Group::new(Some(t("Connected now")));
        if sessions.is_empty() {
            g.add(&widgets::row(t("Nobody is connected"), None, None));
        }
        for s in sessions {
            let mut lines: Vec<String> = vec![];
            if !s.address.trim().is_empty() {
                lines.push(s.address.clone());
            }
            if s.alias.is_some() {
                lines.push(s.initiator.clone());
            }
            if !s.target.trim().is_empty() {
                lines.push(s.target.clone());
            }
            let r = widgets::row(s.alias.as_deref().unwrap_or(&s.initiator), Some(&lines.join("\n")), None);
            widgets::plain_breaks(&r);
            g.add(&r);
        }
        body.append(&g.root);
    }
}
