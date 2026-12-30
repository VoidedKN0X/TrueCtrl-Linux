// SPDX-License-Identifier: GPL-3.0-only
//! Saves TrueNAS's configuration backup to a file you pick (ConfigBackup.kt). Asks what to include
//! first: the secret seed (needed to read the saved passwords back after a fresh install) and root's
//! SSH keys both make the file more sensitive, so both start off. The download keeps going when the
//! screen is left; a toast says how it went.

use std::cell::Cell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};

use crate::api::admin;
use crate::data::session;
use crate::i18n::{f, t};
use crate::rt;
use crate::ui::{widgets, window::Window};

/// "truenas-25.10.1-20261121-184500.tar": a tar when extras are included, otherwise the database file.
fn file_name(hostname: &str, version: &str, tar: bool, stamp: &str) -> String {
    let safe = |s: &str| {
        let mut out = String::new();
        let mut dash = false;
        for c in s.chars() {
            if c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-' {
                out.push(c);
                dash = false;
            } else if !dash {
                out.push('-');
                dash = true;
            }
        }
        out.trim_matches('-').to_string()
    };
    let host = safe(hostname);
    let parts: Vec<String> = [if host.is_empty() { "truenas".to_string() } else { host }, safe(version), stamp.to_string()].into_iter().filter(|s| !s.is_empty()).collect();
    format!("{}{}", parts.join("-"), if tar { ".tar" } else { ".db" })
}

pub fn open(win: &Window) {
    let hostname = super::hostname();
    let version = super::system_info().map(|i| i.version).unwrap_or_default();
    let d = adw::AlertDialog::new(Some(t("Configuration backup")), Some(t("Saves this server's configuration (its settings, users, shares and tasks; not the data in your pools) to a file you pick. You can upload that file in the TrueNAS web UI to restore it.")));
    d.connect_map(|d| crate::ui::widgets::whole_buttons(d.upcast_ref()));
    widgets::dialog_title_fits(&d);
    let seed = Rc::new(Cell::new(false));
    let keys = Rc::new(Cell::new(false));
    let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
    {
        let s = seed.clone();
        list.append(&widgets::switch_row(t("Include the secret seed"), Some(t("Needed to restore saved passwords onto a fresh install")), None, false, move |v| s.set(v)));
    }
    {
        let k = keys.clone();
        list.append(&widgets::switch_row(t("Include root's SSH keys"), Some(t("The keys that may sign in as root")), None, false, move |v| k.set(v)));
    }
    let b = gtk::Box::new(gtk::Orientation::Vertical, 10);
    b.append(&list);
    b.append(&widgets::text(t("The file holds password hashes and, with the options above, secrets. Keep it somewhere safe."), &["caption"]));
    d.set_extra_child(Some(&b));
    d.add_responses(&[("cancel", t("Cancel")), ("ok", t("Choose where to save"))]);
    d.set_response_appearance("ok", adw::ResponseAppearance::Suggested);
    d.set_close_response("cancel");
    let w = win.clone();
    d.connect_response(None, move |_, r| {
        if r != "ok" {
            return;
        }
        let (seed, keys) = (seed.get(), keys.get());
        let stamp = glib::DateTime::now_local().ok().and_then(|d| d.format("%Y%m%d-%H%M%S").ok()).map(|s| s.to_string()).unwrap_or_default();
        let name = file_name(&hostname, &version, seed || keys, &stamp);
        // The file picker opens over TrueCtrl: that isn't leaving the app.
        crate::ui::lock::expect_return();
        let dialog = gtk::FileDialog::builder().title(t("Configuration backup")).initial_name(&name).modal(true).build();
        let w2 = w.clone();
        dialog.save(Some(w.widget()), gio::Cancellable::NONE, move |r| {
            if let Ok(file) = r {
                download(&w2, file, seed, keys, name.clone());
            }
        });
    });
    d.present(Some(win.widget()));
}

fn download(win: &Window, file: gio::File, seed: bool, keys: bool, name: String) {
    // While it downloads: a dialog that can't be closed.
    let busy = adw::AlertDialog::new(Some(t("Configuration backup")), Some(t("Downloading the configuration…")));
    let bar = gtk::ProgressBar::builder().css_classes(["ctrl-progress", "accent"]).pulse_step(0.08).build();
    busy.set_extra_child(Some(&bar));
    busy.set_can_close(false);
    busy.present(Some(win.widget()));
    let weak = bar.downgrade();
    glib::timeout_add_local(std::time::Duration::from_millis(120), move || {
        let Some(b) = weak.upgrade() else { return glib::ControlFlow::Break };
        if !b.is_mapped() && b.root().is_none() {
            return glib::ControlFlow::Break;
        }
        b.pulse();
        glib::ControlFlow::Continue
    });
    let c = session::require();
    let w = win.clone();
    rt::spawn_local(async move {
        let r = rt::run(async move { Ok::<_, anyhow::Error>(admin::download_config(&c?, seed, keys, &name).await?) }).await;
        let message = match r {
            Ok(bytes) if !bytes.is_empty() => {
                let n = bytes.len() as i64;
                match file.replace_contents_future(bytes, None, false, gio::FileCreateFlags::REPLACE_DESTINATION).await {
                    Ok(_) => f("Configuration backup saved ({a0})", &[("a0", &crate::fmt::bytes(n))]),
                    Err(_) => failed(&file, t("Something went wrong.")).await,
                }
            }
            Ok(_) => failed(&file, t("Something went wrong.")).await,
            Err(e) => failed(&file, &crate::ui::util::humanize(&e)).await,
        };
        busy.set_can_close(true);
        busy.force_close();
        w.toast(&message);
    });
}

/// The file may have been made a moment ago for this download and holds nothing useful: remove it again.
async fn failed(file: &gio::File, why: &str) -> String {
    if let Ok(info) = file.query_info_future(gio::FILE_ATTRIBUTE_STANDARD_SIZE, gio::FileQueryInfoFlags::NONE, glib::Priority::DEFAULT).await {
        if info.size() == 0 {
            let _ = file.delete_future(glib::Priority::DEFAULT).await;
        }
    }
    f("The configuration backup wasn't saved. {a0}", &[("a0", &why)])
}

#[cfg(test)]
mod tests {
    #[test]
    fn names() {
        assert_eq!(super::file_name("truenas", "TrueNAS-25.10.1", false, "20261121-184500"), "truenas-TrueNAS-25.10.1-20261121-184500.db");
        assert_eq!(super::file_name(" my nas! ", "", true, "x"), "my-nas-x.tar");
        assert_eq!(super::file_name("", "25.04", true, "x"), "truenas-25.04-x.tar");
    }
}
