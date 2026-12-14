// SPDX-License-Identifier: GPL-3.0-only
//! Boot environments: every TrueNAS version still installed on the boot pool (BootEnvsScreen.kt). Pick
//! the one for the next boot, protect one from the updater's clean-up, or delete one (after typing its
//! name).

use std::rc::Rc;

use gtk::prelude::*;

use super::load::{Load, SheetAction, sheet, tint_row};
use crate::api::admin::{self, BootEnv};
use crate::data::session;
use crate::i18n::{f, t};
use crate::ui::{parts, widgets, window::Window};

const ICON: &str = "drive-multidisk-symbolic";

struct Allowed {
    activate: bool,
    keep: bool,
    destroy: bool,
}

fn allowed() -> Allowed {
    let can_write = !session::read_only() && session::caps().is_some_and(|c| c.has_role("BOOT_ENV_WRITE"));
    Allowed {
        activate: can_write && session::has("boot.environment.activate"),
        keep: can_write && session::has("boot.environment.keep"),
        destroy: can_write && session::has("boot.environment.destroy"),
    }
}

pub fn open(win: &Window) {
    Load::open(
        win,
        t("Boot environments"),
        ICON,
        t("Couldn't load boot environments"),
        60,
        || {
            let c = session::require();
            async move { Ok(admin::boot_envs(&c?).await?) }
        },
        show,
    );
}

/// Medium date with a short time, in the phone's format.
fn when(ms: i64) -> String {
    gtk::glib::DateTime::from_unix_local(ms / 1000).ok().and_then(|d| d.format("%e %b %Y %H:%M").ok()).map(|s| s.trim().to_string()).unwrap_or_default()
}

fn show(l: &Rc<Load<Vec<BootEnv>>>, body: &gtk::Box, envs: Vec<BootEnv>) {
    let a = allowed();
    let g = widgets::Group::new(None);
    g.set_footer(Some(if session::read_only() {
        t("Read-only mode is on for this server, so changes are hidden. Turn it off in Servers to make changes.")
    } else if !a.activate && !a.keep && !a.destroy {
        t("Your TrueNAS user can look at boot environments, but not change them.")
    } else {
        t("Each one is a TrueNAS version still installed on the boot pool. An update makes a new one, so you can go back to the previous version.")
    }));
    if envs.is_empty() {
        g.add(&widgets::row(t("No boot environments"), None, None));
    }
    for e in envs {
        let any = (a.activate && e.can_activate && !e.activated) || a.keep || (a.destroy && !e.active && !e.activated);
        let mut sub: Vec<String> = vec![];
        if e.active && e.activated {
            sub.push(t("Running now, and next boot").to_string());
        } else if e.active {
            sub.push(t("Running now").to_string());
        } else if e.activated {
            sub.push(t("Next boot").to_string());
        }
        if let Some(ms) = e.created_ms {
            sub.push(when(ms));
        }
        sub.push(crate::fmt::bytes(e.used_bytes));
        if e.keep {
            sub.push(t("Kept").to_string());
        }
        let on = any.then(|| {
            let (weak, e) = (Rc::downgrade(l), e.clone());
            move || {
                if let Some(l) = weak.upgrade().filter(|l| !l.busy()) {
                    menu(&l, &e);
                }
            }
        });
        g.add(&tint_row(&e.id, Some(&sub.join("  ·  ")), Some(ICON), if e.active || e.activated { "ok" } else { "idle" }, any, on));
    }
    body.append(&g.root);
}

fn menu(l: &Rc<Load<Vec<BootEnv>>>, e: &BootEnv) {
    let a = allowed();
    let mut actions = vec![];
    if a.activate && e.can_activate && !e.activated {
        let (l2, e2) = (l.clone(), e.clone());
        actions.push(SheetAction::new(t("Use for the next boot"), Some(t("TrueNAS starts from this one after a reboot")), move || {
            let (l3, id) = (l2.clone(), e2.id.clone());
            widgets::confirm(
                &l2.win,
                &f("Start from {a0} next time?", &[("a0", &e2.id)]),
                Some(t("Nothing changes until TrueNAS reboots. After the reboot it runs this version, with the settings as they were when this boot environment was last used.")),
                t("Use for the next boot"),
                false,
                move || {
                    let c = session::require();
                    let id = id.clone();
                    l3.change(t("Set for the next boot").to_string(), async move { Ok(admin::activate_boot_env(&c?, &id).await?) });
                },
            );
        }));
    }
    if a.keep {
        let (l2, id, keep) = (l.clone(), e.id.clone(), e.keep);
        actions.push(SheetAction::new(
            if keep { t("Stop keeping") } else { t("Keep") },
            Some(if keep { t("The updater may delete it when it needs room") } else { t("The updater won't delete it to make room") }),
            move || {
                let c = session::require();
                let id = id.clone();
                l2.change(if keep { t("No longer kept") } else { t("Kept") }.to_string(), async move { Ok(admin::keep_boot_env(&c?, &id, !keep).await?) });
            },
        ));
    }
    if a.destroy && !e.active && !e.activated {
        let (l2, e2) = (l.clone(), e.clone());
        actions.push(
            SheetAction::new(t("Delete"), Some(t("Removes this version from the boot pool for good")), move || {
                let l3 = l2.clone();
                let id = e2.id.clone();
                parts::typed_confirm(
                    &l2.win,
                    &f("Delete {a0}?", &[("a0", &e2.id)]),
                    &f("This removes that TrueNAS version from the boot pool and frees {a0}. You can't go back to it afterwards, and it can't be undone.", &[("a0", &crate::fmt::bytes(e2.used_bytes))]),
                    &e2.id,
                    t("Delete"),
                    vec![],
                    move |_| {
                        let c = session::require();
                        let id = id.clone();
                        l3.change(t("Boot environment deleted").to_string(), async move { Ok(admin::destroy_boot_env(&c?, &id).await?) });
                    },
                );
            })
            .destructive(),
        );
    }
    sheet(&l.win, &e.id, actions);
}
