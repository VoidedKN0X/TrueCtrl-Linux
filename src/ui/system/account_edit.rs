// SPDX-License-Identifier: GPL-3.0-only
//! Adding and changing a user of the server, and adding a group.

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::rc::Rc;

use adw::prelude::*;
use serde_json::{Value, json};

use super::load::Load;
use crate::api::accounts::{Problem, UserForm, name_ok};
use crate::api::admin::{Accounts, UserInfo};
use crate::data::session;
use crate::i18n::{f, t};
use crate::rt;
use crate::ui::widgets::{self, Group};

pub fn can(method: &str) -> bool {
    session::has(method) && session::can_write(&["ACCOUNT_WRITE"])
}

fn form_of(u: &UserInfo) -> UserForm {
    UserForm {
        username: u.username.clone(),
        full_name: u.full_name.clone(),
        password: String::new(),
        has_password: !u.password_disabled,
        email: u.email.clone().unwrap_or_default(),
        smb: u.smb,
        locked: u.locked,
        home: u.home.clone(),
        ssh_key: u.ssh_key.clone(),
        groups: u.group_ids.iter().copied().collect(),
    }
}

fn problem_text(p: Problem) -> &'static str {
    match p {
        Problem::Name => t("Up to 32 letters, digits, _ . or -, not starting with . or -"),
        Problem::NameTaken => t("There is a user with this name already"),
        Problem::SmbPassword => t("A user needs a password to use SMB shares"),
        Problem::Email => t("This isn't an e-mail address"),
        Problem::Home => t("Use a folder on a pool, like /mnt/tank/home/alice"),
        Problem::Key => t("Paste public keys, one per line (they start with ssh-ed25519, ssh-rsa or the like). Never paste a private key"),
        Problem::KeyHome => t("SSH keys are kept in the home folder: choose one first"),
    }
}

/// The form for `user`, or for a new one.
pub fn open(l: &Rc<Load<Accounts>>, all: &Rc<Accounts>, user: Option<&UserInfo>) {
    let win = l.win.clone();
    let old: Option<Rc<UserForm>> = user.map(|u| Rc::new(form_of(u)));
    let form = Rc::new(RefCell::new(old.as_deref().cloned().unwrap_or_default()));
    let taken: Rc<Vec<String>> = Rc::new(all.users.iter().map(|u| u.username.clone()).collect());
    let col = widgets::column();
    // Filled in below; every field calls it.
    let check: Rc<RefCell<Option<Rc<dyn Fn()>>>> = Rc::default();
    let changed: Rc<dyn Fn()> = {
        let check = Rc::downgrade(&check);
        Rc::new(move || {
            let f = check.upgrade().and_then(|c| c.borrow().clone());
            if let Some(f) = f {
                f();
            }
        })
    };
    let bind = |row: &adw::EntryRow, set: fn(&mut UserForm, String)| {
        let (form, changed) = (form.clone(), changed.clone());
        row.connect_changed(move |r| {
            set(&mut form.borrow_mut(), r.text().to_string());
            changed();
        });
    };

    let who = Group::new(None);
    // The fields, and the problems each one is marked for.
    let mut marks: Vec<(gtk::Widget, &'static [Problem])> = vec![];
    if old.is_none() {
        let name = widgets::entry_row(t("Username"), "");
        marks.push((name.clone().upcast(), &[Problem::Name, Problem::NameTaken]));
        name.set_input_purpose(gtk::InputPurpose::Url);
        bind(&name, |f, v| f.username = v.trim().to_string());
        who.add(&name);
    }
    let start = form.borrow().clone();
    let full = widgets::entry_row(t("Full name"), &start.full_name);
    bind(&full, |f, v| f.full_name = v);
    who.add(&full);
    let mail = widgets::entry_row(t("E-mail"), &start.email);
    mail.set_input_purpose(gtk::InputPurpose::Email);
    bind(&mail, |f, v| f.email = v);
    marks.push((mail.clone().upcast(), &[Problem::Email]));
    who.add(&mail);
    col.append(&who.root);

    let access = Group::new(Some(t("Access")));
    let pass = adw::PasswordEntryRow::builder().title(if start.has_password { t("New password") } else { t("Password") }).build();
    crate::ui::hint::fits(&pass);
    bind(pass.upcast_ref(), |f, v| f.password = v);
    marks.push((pass.clone().upcast(), &[Problem::SmbPassword]));
    access.add(&pass);
    {
        let (form, changed) = (form.clone(), changed.clone());
        access.add(&widgets::switch_row(t("Can use SMB shares"), Some(t("Signs in to network folders with this name and password")), None, start.smb, move |v| {
            form.borrow_mut().smb = v;
            changed();
        }));
    }
    if old.is_some() {
        let (form, changed) = (form.clone(), changed.clone());
        access.add(&widgets::switch_row(t("Locked"), Some(t("Can't sign in with a password")), None, start.locked, move |v| {
            form.borrow_mut().locked = v;
            changed();
        }));
    }
    col.append(&access.root);

    let ssh = Group::new(Some("SSH"));
    let home = widgets::entry_row(t("Home folder"), &start.home);
    home.set_input_purpose(gtk::InputPurpose::Url);
    bind(&home, |f, v| f.home = v);
    marks.push((home.clone().upcast(), &[Problem::Home, Problem::KeyHome]));
    ssh.add(&home);
    let key_box = gtk::Box::new(gtk::Orientation::Vertical, 6);
    for m in [gtk::Box::set_margin_start, gtk::Box::set_margin_end] {
        m(&key_box, 14);
    }
    key_box.set_margin_top(10);
    key_box.set_margin_bottom(12);
    key_box.append(&widgets::text(t("Public keys"), &["caption", "dim-label"]));
    let key = gtk::TextView::builder().monospace(true).wrap_mode(gtk::WrapMode::Char).accepts_tab(false).css_classes(["sys-json"]).build();
    key.set_size_request(-1, 72);
    key.update_property(&[gtk::accessible::Property::Label(t("Public keys"))]);
    key.buffer().set_text(&start.ssh_key);
    {
        let (form, changed) = (Rc::downgrade(&form), changed.clone());
        key.buffer().connect_changed(move |b| {
            let Some(form) = form.upgrade() else { return };
            form.borrow_mut().ssh_key = b.text(&b.start_iter(), &b.end_iter(), false).to_string();
            changed();
        });
    }
    marks.push((key.clone().upcast(), &[Problem::Key]));
    key_box.append(&key);
    widgets::follows_width(&key);
    widgets::follows_cursor(&key);
    ssh.add(&gtk::ListBoxRow::builder().activatable(false).child(&key_box).build());
    col.append(&ssh.root);

    // Groups made on this server, and any other the user is in already.
    let groups: Vec<_> = all.groups.iter().filter(|g| g.local && (!g.builtin || start.groups.contains(&g.id)) && !user.is_some_and(|u| u.group == g.name)).collect();
    if !groups.is_empty() {
        let g = Group::new(Some(t("Groups")));
        for gr in groups {
            let (form, changed, id) = (form.clone(), changed.clone(), gr.id);
            g.add(&widgets::switch_row(&gr.name, None, None, start.groups.contains(&gr.id), move |v| {
                {
                    let s: &mut BTreeSet<i64> = &mut form.borrow_mut().groups;
                    if v { s.insert(id) } else { s.remove(&id) };
                }
                changed();
            }));
        }
        col.append(&g.root);
    }

    let save = widgets::cta(if old.is_some() { t("Save") } else { t("Add user") }, None, |_| {});
    let hint = widgets::text("", &["dim-label", "caption"]);
    let end = gtk::Box::new(gtk::Orientation::Vertical, 8);
    end.set_margin_start(16);
    end.set_margin_end(16);
    end.set_margin_top(12);
    end.set_margin_bottom(24);
    end.append(&save);
    end.append(&hint);
    col.append(&end);

    let title = user.map(|u| u.username.as_str()).unwrap_or(t("Add user"));
    let (page, _) = widgets::page(title, &widgets::scroll(&col));
    let busy = Rc::new(Cell::new(false));
    let update: Rc<dyn Fn()> = {
        let (form, old, taken, save, hint, busy) = (form.clone(), old.clone(), taken.clone(), save.clone(), hint.clone(), busy.clone());
        let (who, access, ssh) = (who.root.downgrade(), access, ssh);
        let who_g = who;
        let marks: Vec<_> = marks.into_iter().map(|(w, of)| (w.downgrade(), of)).collect();
        Rc::new(move || {
            if who_g.upgrade().is_none() {
                return;
            }
            let fo = form.borrow();
            let ps = fo.problems(old.as_deref(), &taken);
            let first = |of: &[Problem]| ps.iter().find(|p| of.contains(p)).map(|p| problem_text(*p));
            access.set_footer(first(&[Problem::SmbPassword]).or(if old.is_none() { Some(t("Without a password the user can't sign in with one; a key for SSH still works.")) } else { None }));
            ssh.set_footer(first(&[Problem::Home, Problem::Key, Problem::KeyHome]).or(Some(t("The home folder gets the user's name: if the path doesn't end in it, a folder with that name is made there."))));
            // An empty form isn't wrong yet: it says nothing until there is a name.
            let general = if fo.username.is_empty() { None } else { first(&[Problem::Name, Problem::NameTaken, Problem::Email]) };
            for (w, of) in &marks {
                let Some(w) = w.upgrade() else { continue };
                let wrong = of.iter().any(|p| ps.contains(p)) && !(of.contains(&Problem::Name) && fo.username.is_empty());
                if wrong == w.has_css_class("error") {
                    continue;
                }
                if wrong { w.add_css_class("error") } else { w.remove_css_class("error") }
                w.update_state(&[gtk::accessible::State::Invalid(if wrong { gtk::AccessibleInvalidState::True } else { gtk::AccessibleInvalidState::False })]);
            }
            hint.set_label(general.unwrap_or(""));
            hint.set_visible(general.is_some());
            let something = old.as_deref().is_none_or(|o| !fo.changes(o).is_empty());
            save.set_sensitive(ps.is_empty() && something && !busy.get());
        })
    };
    update();
    check.replace(Some(update));
    {
        let (l, form, old, win, page, id) = (l.clone(), form.clone(), old.clone(), win.clone(), page.downgrade(), user.map(|u| u.id));
        let changed = changed.clone();
        // (The page owns the check while it is open.)
        let keep = check.clone();
        save.connect_clicked(move |_| {
            let _ = &keep;
            if busy.replace(true) {
                return;
            }
            changed();
            let fo = form.borrow().clone();
            let (method, args) = match (&old, id) {
                (Some(o), Some(id)) => ("user.update", json!([id, Value::Object(fo.changes(o))])),
                _ => ("user.create", json!([fo.create()])),
            };
            let c = session::require();
            let done = if id.is_some() { f("{a0} saved", &[("a0", &fo.username)]) } else { f("{a0} added", &[("a0", &fo.username)]) };
            let (l, win, page, busy, changed) = (l.clone(), win.clone(), page.clone(), busy.clone(), changed.clone());
            rt::spawn_local(async move {
                let r = rt::run(async move { Ok::<_, anyhow::Error>(c?.call(method, args).await?) }).await;
                busy.set(false);
                match r {
                    Ok(_) => {
                        l.refresh();
                        win.toast(&done);
                        if let Some(p) = page.upgrade().filter(|p| win.nav().visible_page().as_ref() == Some(p)) {
                            let _ = p;
                            win.pop();
                        }
                    }
                    Err(e) => {
                        changed();
                        win.toast(&crate::ui::util::humanize(&e));
                    }
                }
            });
        });
    }
    win.push(&page);
}

/// Asks for a new group's name.
pub fn add_group(l: &Rc<Load<Accounts>>, all: &Rc<Accounts>) {
    let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
    let name = widgets::entry_row(t("Name"), "");
    name.set_input_purpose(gtk::InputPurpose::Url);
    name.set_activates_default(true);
    list.append(&name);
    let smb = Rc::new(Cell::new(true));
    let s2 = smb.clone();
    list.append(&widgets::switch_row(t("Can use SMB shares"), Some(t("Can be given access to network folders")), None, true, move |v| s2.set(v)));
    let d = adw::AlertDialog::new(Some(t("Add group")), Some(t("Put users in it from the user's own page.")));
    d.set_extra_child(Some(&list));
    d.add_responses(&[("cancel", t("Cancel")), ("ok", t("Add"))]);
    d.set_response_appearance("ok", adw::ResponseAppearance::Suggested);
    d.set_default_response(Some("ok"));
    d.set_close_response("cancel");
    d.set_response_enabled("ok", false);
    let (d2, all) = (d.downgrade(), all.clone());
    name.connect_changed(move |e| {
        let n = e.text();
        let n = n.trim();
        let ok = name_ok(n) && !all.groups.iter().any(|g| g.name.eq_ignore_ascii_case(n));
        if ok || n.is_empty() { e.remove_css_class("error") } else { e.add_css_class("error") }
        if let Some(d) = d2.upgrade() {
            d.set_response_enabled("ok", ok);
        }
    });
    let (l2, name2) = (l.clone(), name.clone());
    d.connect_response(None, move |_, r| {
        if r != "ok" {
            return;
        }
        let n = name2.text().trim().to_string();
        let c = session::require();
        let arg = json!([{"name": n, "smb": smb.get()}]);
        l2.change(f("{a0} added", &[("a0", &n)]), async move {
            c?.call("group.create", arg).await?;
            Ok(())
        });
    });
    d.connect_map(|d| crate::ui::widgets::whole_buttons(d.upcast_ref()));
    d.present(Some(l.win.widget()));
    name.grab_focus();
}
