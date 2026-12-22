// SPDX-License-Identifier: GPL-3.0-only
//! The server's users and groups: who exists, what they may do and who is in which group
//! (AccountsScreen.kt), with adding and changing them (account_edit.rs).

use std::cell::Cell;
use std::rc::Rc;

use adw::prelude::*;

use super::account_edit;
use super::load::{Fact, Load, facts_sheet, tint_row};
use crate::api::admin::{self, Accounts, GroupInfo, UserInfo};
use crate::data::session;
use crate::i18n::{p, t};
use crate::ui::{widgets, window::Window};

pub fn open(win: &Window) {
    let builtin = Rc::new(Cell::new(false));
    Load::open(
        win,
        t("Users and groups"),
        "avatar-default-symbolic",
        t("Couldn't load users and groups"),
        120,
        || {
            let (c, caps) = (session::require(), session::caps());
            async move {
                let caps = caps.ok_or_else(|| anyhow::Error::new(crate::api::TnError::Unreachable("no connection".into())))?;
                Ok(admin::accounts(&c?, &caps).await?)
            }
        },
        move |l, body, all: Accounts| show(l, body, Rc::new(all), builtin.clone()),
    );
}

fn show(l: &Rc<Load<Accounts>>, body: &gtk::Box, all: Rc<Accounts>, builtin: Rc<Cell<bool>>) {
    while let Some(c) = body.first_child() {
        body.remove(&c);
        crate::ui::release::removed(&c);
    }
    let filter = widgets::Group::new(None);
    {
        let (l, body, all, b2) = (Rc::downgrade(l), body.clone(), all.clone(), builtin.clone());
        filter.add(&widgets::switch_row(t("Show built-in accounts"), Some(t("The system's own users and groups, like root and daemon")), None, builtin.get(), move |v| {
            b2.set(v);
            let Some(l) = l.upgrade() else { return };
            let (l, body, all, b3) = (l.clone(), body.clone(), all.clone(), b2.clone());
            // After the switch has finished flipping.
            gtk::glib::idle_add_local_once(move || show(&l, &body, all, b3));
        }));
    }
    body.append(&filter.root);
    let show_builtin = builtin.get();
    let sep = "  ·  ";

    let g = widgets::Group::new(Some(t("Users")));
    let users: Vec<&UserInfo> = all.users.iter().filter(|u| show_builtin || !u.builtin).collect();
    if users.is_empty() {
        g.add(&widgets::row(t("No users to show"), None, None));
    }
    for u in users {
        let mut sub: Vec<String> = vec![];
        if !u.full_name.trim().is_empty() {
            sub.push(u.full_name.clone());
        }
        if u.locked {
            sub.push(t("Locked").to_string());
        }
        if !u.roles.is_empty() {
            sub.push(t("TrueNAS access").to_string());
        }
        let (w, u2, all2) = (l.win.clone(), u.clone(), all.clone());
        let weak = Rc::downgrade(l);
        g.add(&tint_row(&u.username, Some(&sub.join(sep)), Some("avatar-default-symbolic"), if u.locked { "warning" } else { "ok" }, true, Some(move || user_sheet(&w, &u2, &all2, weak.upgrade()))));
    }
    if account_edit::can("user.create") {
        let (weak, all2) = (Rc::downgrade(l), all.clone());
        g.add(&widgets::button_row(t("Add user"), None, Some("list-add-symbolic"), move || {
            if let Some(l) = weak.upgrade() {
                account_edit::open(&l, &all2, None);
            }
        }));
    }
    body.append(&g.root);

    let g = widgets::Group::new(Some(t("Groups")));
    let groups: Vec<&GroupInfo> = all.groups.iter().filter(|g| show_builtin || !g.builtin).collect();
    if groups.is_empty() {
        g.add(&widgets::row(t("No groups to show"), None, None));
    }
    for gr in groups {
        let mut sub = vec![p("{n} member", "{n} members", gr.user_ids.len() as i64, &[])];
        if !gr.roles.is_empty() {
            sub.push(t("TrueNAS access").to_string());
        }
        let (w, g2, all2) = (l.win.clone(), gr.clone(), all.clone());
        g.add(&tint_row(&gr.name, Some(&sub.join(sep)), Some("system-users-symbolic"), "accent", true, Some(move || group_sheet(&w, &g2, &all2))));
    }
    if account_edit::can("group.create") {
        let (weak, all2) = (Rc::downgrade(l), all.clone());
        g.add(&widgets::button_row(t("Add group"), None, Some("list-add-symbolic"), move || {
            if let Some(l) = weak.upgrade().filter(|l| !l.busy()) {
                account_edit::add_group(&l, &all2);
            }
        }));
    }
    body.append(&g.root);
}

/// TrueNAS's built-in admin roles in the phone's language; other roles made readable (SOME_ROLE → Some role).
fn role_label(role: &str) -> String {
    match role {
        "FULL_ADMIN" => t("Full admin").to_string(),
        "SHARING_ADMIN" => t("Sharing admin").to_string(),
        "READONLY_ADMIN" => t("Read-only admin").to_string(),
        r => {
            let l = r.to_lowercase().replace('_', " ");
            let mut c = l.chars();
            c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
        }
    }
}

fn yes_no(v: bool) -> String {
    if v { t("Yes") } else { t("No") }.to_string()
}

fn or_dash(s: &str) -> String {
    if s.trim().is_empty() { t("—").to_string() } else { s.to_string() }
}

fn or_none(s: String) -> String {
    if s.trim().is_empty() { t("None").to_string() } else { s }
}

fn kind(builtin: bool, local: bool) -> String {
    if builtin {
        t("Built in")
    } else if local {
        t("Made on this server")
    } else {
        t("From a directory service")
    }
    .to_string()
}

fn user_sheet(win: &Window, u: &UserInfo, all: &Rc<Accounts>, l: Option<Rc<Load<Accounts>>>) {
    let other_groups: Vec<String> = all.groups.iter().filter(|g| u.group_ids.contains(&g.id)).map(|g| g.name.clone()).collect();
    let mut facts: Vec<Fact> = vec![
        (t("User ID").into(), u.uid.to_string()),
        (t("Kind").into(), kind(u.builtin, u.local)),
        (t("Primary group").into(), or_dash(&u.group)),
        (t("Other groups").into(), or_none(other_groups.join(", "))),
        (t("TrueNAS roles").into(), or_none(u.roles.iter().map(|r| role_label(r)).collect::<Vec<_>>().join(", "))),
        (t("Locked").into(), yes_no(u.locked)),
        (t("Password sign-in").into(), if u.password_disabled { t("Turned off") } else { t("Allowed") }.into()),
    ];
    if let Some(ms) = u.password_changed_ms {
        facts.push((t("Password changed").into(), crate::fmt::relative_ms(ms)));
    }
    facts.push((t("Two-factor sign-in set up").into(), yes_no(u.two_factor)));
    facts.push((t("API keys").into(), u.api_keys.to_string()));
    facts.push((t("Can use SMB shares").into(), yes_no(u.smb)));
    let mut ssh: Vec<&str> = vec![];
    if u.ssh_password {
        ssh.push(t("With a password"));
    }
    if u.has_ssh_key {
        ssh.push(t("With a key"));
    }
    facts.push((t("SSH sign-in").into(), if ssh.is_empty() { t("No").to_string() } else { ssh.join(", ") }));
    facts.push((t("May use sudo").into(), yes_no(u.sudo)));
    facts.push((t("Home folder").into(), or_dash(&u.home)));
    facts.push((t("Shell").into(), or_dash(&u.shell)));
    if let Some(e) = &u.email {
        facts.push((t("E-mail").into(), e.clone()));
    }
    let full = Some(u.full_name.as_str()).filter(|n| !n.trim().is_empty());
    // The system's own accounts and those of a directory service are managed elsewhere.
    let edit = l.filter(|_| u.local && !u.builtin && !u.immutable && account_edit::can("user.update")).map(|l| {
        let (u, all) = (u.clone(), all.clone());
        widgets::cta(t("Change this user"), Some("document-edit-symbolic"), move |b| {
            if let Some(d) = b.ancestor(adw::Dialog::static_type()).and_downcast::<adw::Dialog>() {
                d.close();
            }
            account_edit::open(&l, &all, Some(&u));
        })
        .upcast::<gtk::Widget>()
    });
    facts_sheet(win, &u.username, full, facts, edit);
}

fn group_sheet(win: &Window, g: &GroupInfo, all: &Accounts) {
    let members: Vec<String> = all.users.iter().filter(|u| g.user_ids.contains(&u.id)).map(|u| u.username.clone()).collect();
    let facts: Vec<Fact> = vec![
        (t("Group ID").into(), g.gid.to_string()),
        (t("Kind").into(), kind(g.builtin, g.local)),
        (t("Members").into(), or_none(members.join(", "))),
        (t("TrueNAS roles").into(), or_none(g.roles.iter().map(|r| role_label(r)).collect::<Vec<_>>().join(", "))),
        (t("Can use SMB shares").into(), yes_no(g.smb)),
        (t("May use sudo").into(), yes_no(g.sudo)),
    ];
    facts_sheet(win, &g.name, None, facts, None);
}
