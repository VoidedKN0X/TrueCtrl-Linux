// SPDX-License-Identifier: GPL-3.0-only
//! Virtual machines and containers: what runs, and start, shut down, restart and power off
//! (GuestsScreen.kt).

use std::rc::Rc;

use gtk::prelude::*;

use super::load::{Load, SheetAction, sheet, tint_row};
use crate::api::admin::{self, GuestVerb, Guests, InstanceInfo, VmInfo};
use crate::data::session;
use crate::i18n::{f, p, t};
use crate::ui::{widgets, window::Window};

/// A VM (by number) or a container (by name) picked on the screen.
#[derive(Clone)]
struct Guest {
    vm_id: Option<i64>,
    instance_id: Option<String>,
    name: String,
    running: bool,
}

pub fn open(win: &Window) {
    Load::open(
        win,
        t("Virtual machines and containers"),
        "computer-symbolic",
        t("Couldn't load virtual machines and containers"),
        10,
        || {
            let (c, caps) = (session::require(), session::caps());
            async move {
                let caps = caps.ok_or_else(|| anyhow::Error::new(crate::api::TnError::Unreachable("no connection".into())))?;
                Ok(admin::guests(&c?, &caps).await?)
            }
        },
        show,
    );
}

fn guest_state(state: &str) -> String {
    match state {
        "RUNNING" => t("Running").to_string(),
        "STOPPED" => t("Stopped").to_string(),
        "SUSPENDED" | "FROZEN" => t("Paused").to_string(),
        "" => t("—").to_string(),
        s => {
            let l = s.to_lowercase();
            let mut c = l.chars();
            c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
        }
    }
}

fn vm_line(vm: &VmInfo) -> String {
    let mut parts = vec![guest_state(&vm.state), p("{n} CPU", "{n} CPUs", vm.cpu_count(), &[])];
    if vm.memory_mib > 0 {
        parts.push(crate::fmt::bytes(vm.memory_mib * 1024 * 1024));
    }
    if vm.autostart {
        parts.push(t("Starts on boot").to_string());
    }
    if !vm.description.trim().is_empty() {
        parts.push(vm.description.clone());
    }
    parts.join("  ·  ")
}

fn instance_line(i: &InstanceInfo) -> String {
    let mut parts = vec![guest_state(&i.status)];
    if i.kind == "VM" {
        parts.push(t("Virtual machine").to_string());
    }
    if !i.image.trim().is_empty() {
        parts.push(i.image.clone());
    }
    if let Some(m) = i.memory {
        parts.push(crate::fmt::bytes(m));
    }
    if i.autostart {
        parts.push(t("Starts on boot").to_string());
    }
    if let Some(a) = i.addresses.first() {
        parts.push(a.clone());
    }
    parts.join("  ·  ")
}

fn show(l: &Rc<Load<Guests>>, body: &gtk::Box, guests: Guests) {
    let read_only = session::read_only();
    let caps = session::caps();
    let can_vm = !read_only && caps.as_ref().is_some_and(|c| c.has("vm.start") && c.has_role("VM_WRITE"));
    let can_instance = !read_only && caps.as_ref().is_some_and(|c| c.has("virt.instance.start") && c.has_role("VIRT_INSTANCE_WRITE"));
    if let Some(vms) = &guests.vms {
        let g = widgets::Group::new(Some(t("Virtual machines")));
        g.set_footer(if read_only {
            Some(t("Read-only mode is on for this server, so changes are hidden. Turn it off in Servers to make changes."))
        } else if !can_vm && !vms.is_empty() {
            Some(t("Your TrueNAS user can look at these, but not start or stop them."))
        } else {
            None
        });
        if vms.is_empty() {
            g.add(&widgets::row(t("No virtual machines"), None, None));
        }
        for vm in vms {
            let guest = Guest { vm_id: Some(vm.id), instance_id: None, name: vm.name.clone(), running: vm.running() };
            let on = can_vm.then(|| {
                let weak = Rc::downgrade(l);
                move || {
                    if let Some(l) = weak.upgrade().filter(|l| !l.busy()) {
                        menu(&l, guest.clone());
                    }
                }
            });
            g.add(&tint_row(&vm.name, Some(&vm_line(vm)), Some("computer-symbolic"), if vm.running() { "ok" } else { "idle" }, can_vm, on));
        }
        body.append(&g.root);
    }
    if let Some(list) = &guests.instances {
        let g = widgets::Group::new(Some(t("Containers")));
        g.set_footer(if read_only && guests.vms.is_none() {
            Some(t("Read-only mode is on for this server, so changes are hidden. Turn it off in Servers to make changes."))
        } else if !read_only && !can_instance && !list.is_empty() {
            Some(t("Your TrueNAS user can look at these, but not start or stop them."))
        } else {
            None
        });
        if list.is_empty() {
            g.add(&widgets::row(t("No containers"), None, None));
        }
        for i in list {
            let guest = Guest { vm_id: None, instance_id: Some(i.id.clone()), name: i.name.clone(), running: i.running() };
            let on = can_instance.then(|| {
                let weak = Rc::downgrade(l);
                move || {
                    if let Some(l) = weak.upgrade().filter(|l| !l.busy()) {
                        menu(&l, guest.clone());
                    }
                }
            });
            let tint = if i.running() {
                "ok"
            } else if i.status == "ERROR" {
                "error"
            } else {
                "idle"
            };
            g.add(&tint_row(&i.name, Some(&instance_line(i)), Some("package-x-generic-symbolic"), tint, can_instance, on));
        }
        body.append(&g.root);
    }
}

fn menu(l: &Rc<Load<Guests>>, g: Guest) {
    let mut actions = vec![];
    if !g.running {
        let (l2, g2) = (l.clone(), g.clone());
        actions.push(SheetAction::new(t("Start"), None, move || run(&l2, &g2, GuestVerb::Start)));
    } else {
        for (verb, title, sub) in [
            (GuestVerb::Stop, t("Shut down"), t("Asks it to shut down by itself")),
            (GuestVerb::Restart, t("Restart"), t("Shuts it down and starts it again")),
            (GuestVerb::PowerOff, t("Power off"), t("Stops it at once, like pulling the plug")),
        ] {
            let (l2, g2) = (l.clone(), g.clone());
            let a = SheetAction::new(title, Some(sub), move || confirm(&l2, &g2, verb));
            actions.push(if verb == GuestVerb::PowerOff { a.destructive() } else { a });
        }
    }
    sheet(&l.win, &g.name, actions);
}

fn confirm(l: &Rc<Load<Guests>>, g: &Guest, verb: GuestVerb) {
    let (title, body, label) = match verb {
        GuestVerb::Restart => (f("Restart {a0}?", &[("a0", &g.name)]), t("It shuts down and starts again. Whatever it serves is away for a moment."), t("Restart")),
        GuestVerb::PowerOff => (
            f("Power off {a0}?", &[("a0", &g.name)]),
            t("It stops at once without shutting down cleanly. Unsaved work inside it is lost, and its disk may need a check afterwards."),
            t("Power off"),
        ),
        _ => (f("Shut down {a0}?", &[("a0", &g.name)]), t("TrueNAS asks it to shut down. Whatever it serves stops until you start it again."), t("Shut down")),
    };
    let (l2, g2) = (l.clone(), g.clone());
    widgets::confirm(&l.win, &title, Some(body), label, verb == GuestVerb::PowerOff, move || run(&l2, &g2, verb));
}

fn run(l: &Rc<Load<Guests>>, g: &Guest, verb: GuestVerb) {
    let done = match verb {
        GuestVerb::Start => f("{a0} is starting", &[("a0", &g.name)]),
        GuestVerb::Stop => f("{a0} is shutting down", &[("a0", &g.name)]),
        GuestVerb::PowerOff => f("{a0} is powered off", &[("a0", &g.name)]),
        GuestVerb::Restart => f("{a0} is restarting", &[("a0", &g.name)]),
    };
    let c = session::require();
    let (vm_id, instance_id) = (g.vm_id, g.instance_id.clone());
    l.change(done, async move {
        let c = c?;
        if let Some(id) = vm_id {
            admin::vm(&c, id, verb).await?;
        } else if let Some(id) = instance_id {
            admin::instance(&c, &id, verb).await?;
        }
        Ok(())
    });
}
