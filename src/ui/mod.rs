// SPDX-License-Identifier: GPL-3.0-only
#[cfg(feature = "testhooks")]
pub mod frametest;
pub mod aside;
pub mod panel;
pub mod touchtext;
pub mod calm;
pub mod inview;
pub mod room;
pub mod fit;
pub mod flat;
pub mod glow;
pub mod blurbar;
pub mod apps;
pub mod home;
#[allow(dead_code)] // shared file, not every app uses all of it
pub mod cover;
pub mod lock;
pub mod unreadable;
pub mod notifications;
pub mod overview;
pub mod parts;
pub mod protection;
pub mod settings;
pub mod setup;
pub mod sharing;
pub mod storage;
pub mod title_slot;
pub mod system;
pub mod util;
pub mod hint;
pub mod widgets;
pub mod toast_button;
pub mod window;
pub mod you;

use window::Window;

/// Opens what a notification, a link or TRUECTRL_PAGE points at: a tab name ("overview", "storage",
/// "protection", "sharing", "system") or a screen ("alerts", "pool/<id>", "disk/<name>", "jobs", …;
/// each area lists its own in its `open_target`).
pub fn open_target(win: &Window, target: &str) {
    if crate::data::lock::enabled() && !crate::data::lock::is_open() {
        lock::open_after_unlock(target);
        return;
    }
    // Screens decide what's allowed when they open: wait (a few seconds at most) for the connection.
    if !crate::data::session::access().connected && crate::data::session::active().is_some() {
        let (w, target) = (win.clone(), target.to_string());
        crate::rt::spawn_local(async move {
            for _ in 0..40 {
                let a = crate::data::session::access();
                if a.connected || (!a.loading && a.error.is_some()) {
                    break;
                }
                gtk::glib::timeout_future(std::time::Duration::from_millis(200)).await;
            }
            open_now(&w, &target);
        });
        return;
    }
    open_now(win, target);
}

fn open_now(win: &Window, target: &str) {
    let parts: Vec<&str> = target.split('/').collect();
    match parts[0] {
        "overview" | "storage" | "protection" | "sharing" | "system" if parts.len() == 1 => win.select_tab(parts[0]),
        "you" => you::open(win),
        _ => {
            let _ = overview::open_target(win, &parts)
                || storage::open_target(win, &parts)
                || protection::open_target(win, &parts)
                || sharing::open_target(win, &parts)
                || apps::open_target(win, &parts)
                || system::open_target(win, &parts)
                || settings::open_target(win, &parts)
                || notifications::open_target(win, &parts)
                || setup::open_target(win, &parts)
                || lock::open_target(win, &parts);
        }
    }
}
pub mod release;
#[cfg(feature = "testhooks")]
pub mod soak;
