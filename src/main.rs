// SPDX-License-Identifier: GPL-3.0-only
//! TrueCtrl for Linux phones: monitor and manage your TrueNAS server, on GTK4/libadwaita.

/// A test or debug hook from the environment (`<APP>_TAB`, …): only in builds with the
/// `testhooks` feature; release builds don't read (or contain) them.
#[macro_export]
macro_rules! hook {
    ($name:literal) => {{
        #[cfg(feature = "testhooks")]
        let v = std::env::var($name);
        #[cfg(not(feature = "testhooks"))]
        let v: ::std::result::Result<String, ::std::env::VarError> = Err(std::env::VarError::NotPresent);
        v
    }};
}

/// [hook] for `var_os`.
#[macro_export]
macro_rules! hook_os {
    ($name:literal) => {{
        #[cfg(feature = "testhooks")]
        let v = std::env::var_os($name);
        #[cfg(not(feature = "testhooks"))]
        let v: Option<std::ffi::OsString> = None;
        v
    }};
}

/// Forgets a test hook once it has been used (testhooks builds only).
#[macro_export]
macro_rules! unhook {
    ($name:literal) => {{
        #[cfg(feature = "testhooks")]
        {
            let name: &str = $name;
            unsafe { std::env::remove_var(name) };
        }
    }};
}

mod api;
mod nethost;
mod cron;
mod data;
mod fmt;
mod haptic;
mod i18n;
mod picsize;
// (Shared: each app uses the part it needs.)
#[allow(dead_code)]
mod intact;
mod notify;
mod ntfyctrl;
mod plain_svg;
mod refused;
mod rt;
mod saved;
mod theme;
mod ui;

use std::sync::atomic::{AtomicBool, Ordering};

use adw::prelude::*;
use gtk::gio;

/// Started at login with --background: check and notify without opening the window.
static BACKGROUND: AtomicBool = AtomicBool::new(false);

pub const APP_ID: &str = "com.vknxworks.TrueCtrl";

/// TRUECTRL_TEST=1: a test instance for checking screens on a device, with its own app id (so it never
/// talks to a running TrueCtrl) and its keys only in memory (nothing goes into the keyring). Use it
/// with temporary XDG_CONFIG_HOME, XDG_DATA_HOME and XDG_CACHE_HOME folders.
pub fn test_mode() -> bool {
    static TEST: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *TEST.get_or_init(|| crate::hook!("TRUECTRL_TEST").as_deref() == Ok("1"))
}

/// The application id: APP_ID, or its own one for a test instance.
pub fn app_id() -> &'static str {
    if test_mode() { "com.vknxworks.TrueCtrl.Test" } else { APP_ID }
}

/// Debug output with TRUECTRL_DEBUG set (never anything secret).
pub fn debug(_msg: &str) {
    #[cfg(feature = "testhooks")]
    if std::env::var_os("TRUECTRL_DEBUG").is_some() {
        eprintln!("truectrl: {_msg}");
    }
}

fn main() -> gtk::glib::ExitCode {
    // The main thread owns the main context from here on: a thread that is ready before run() starts would take it otherwise, and the app
    // wouldn't open.
    let context = gtk::glib::MainContext::default();
    let _main = context.acquire();
    data::guard::harden_process();
    // How the lock's file is, before anything is written.
    data::lock::init();
    let _ = rt::rt();
    // "Forgot PIN?" that was cut off is finished before anything shows.
    data::reset::finish();
    // The app lock's state in the keyring and in the app's files are brought in line, off the start
    // path (it asks the keyring). A lock that was taken off by deleting a file comes back on.
    std::thread::spawn(|| {
        let turned_on = data::lock::reconcile();
        gtk::glib::MainContext::default().invoke(move || ui::lock::settled(turned_on));
    });
    gio::resources_register_include!("truectrl.gresource").expect("bundled resources");
    let app = adw::Application::builder().application_id(app_id()).flags(gio::ApplicationFlags::HANDLES_COMMAND_LINE).build();
    app.connect_startup(|app| {
        // The phone locks its screen or goes to sleep: TrueCtrl locks with it.
        data::guard::on_screen_lock(|| {
            if data::lock::enabled() && data::lock::is_open() {
                ui::lock::lock_now();
            }
        });
        let p = data::prefs::load();
        // Test hooks: TRUECTRL_TEST_FONT=1.25 (or CTRL_FONT_SCALE) scales every text like the phone's text size setting.
        #[cfg(feature = "testhooks")]
        ui::soak::font("TRUECTRL_TEST_FONT");
        theme::init("/com/vknxworks/TrueCtrl", &p.theme, p.wallpaper_colour, p.reduce_transparency);
        data::session::init();
        let quit = gio::SimpleAction::new("quit", None);
        let a = app.clone();
        quit.connect_activate(move |_, _| a.quit());
        app.add_action(&quit);
        // A tapped notification: "overview", "alerts", "pool/<id>", "jobs", …
        let open = gio::SimpleAction::new("open", Some(gtk::glib::VariantTy::STRING));
        let a = app.clone();
        open.connect_activate(move |_, v| {
            if let Some(target) = v.and_then(|v| v.str().map(str::to_owned)) {
                activate(&a, true);
                if let Some(w) = ui::window::Window::current() {
                    ui::open_target(&w, &target);
                }
            }
        });
        app.add_action(&open);
        refused::keep_in(data::prefs::data_dir().join("refused"));
        // NtfyCtrl wakes TrueCtrl for a push or a due check (see ntfyctrl.rs).
        ntfyctrl::install_action(app, notify::on_wake);
        notify::start(app);
    });
    app.connect_command_line(|app, cl| {
        let args: Vec<String> = cl.arguments().iter().map(|a| a.to_string_lossy().to_string()).collect();
        let background = args.iter().any(|a| a == "--background");
        activate(app, !background && !BACKGROUND.swap(false, Ordering::SeqCst));
        if let Some(i) = args.iter().position(|a| a == "--open") {
            if let (Some(t), Some(w)) = (args.get(i + 1), ui::window::Window::current()) {
                ui::open_target(&w, t);
            }
        }
        0.into()
    });
    app.connect_activate(|app| activate(app, !BACKGROUND.swap(false, Ordering::SeqCst)));
    let mut args: Vec<String> = std::env::args().collect();
    if let Some(i) = args.iter().position(|a| a == "--background") {
        args.remove(i);
        BACKGROUND.store(true, Ordering::SeqCst);
    }
    app.run_with_args(&args)
}

fn activate(app: &adw::Application, show: bool) {
    // Started at login while NtfyCtrl does the background work: start-up already handed over
    // (registration up to date, own autostart entry gone); nothing more to do.
    // Also when "Run in the background" is off (or nothing needs it): started with --background, it
    // ends right away.
    if !show && ui::window::Window::current().is_none() && (ntfyctrl::in_use() || !notify::keeps_running()) {
        return;
    }
    if let Some(w) = ui::window::Window::current() {
        if show {
            w.present();
        }
        return;
    }
    // Running on with the window closed is notify::apply()'s hold (only while it's wanted).
    // Somebody is here: a sign-in that was refused goes out once more. Not for a window made hidden at login.
    if show {
        api::conn::ask_refused_again();
    }
    let win = ui::window::Window::new(app);
    win.start();
    if show {
        win.present();
    }
    win.on_show(api::conn::ask_refused_again);
}
