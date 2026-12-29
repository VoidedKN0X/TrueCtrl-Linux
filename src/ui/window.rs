// SPDX-License-Identifier: GPL-3.0-only
//! The one window: a navigation stack (tabs at the bottom, pushed screens on top), toasts, and the
//! app lock watching when you leave and come back.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;

#[derive(Clone)]
pub struct Window(Rc<Inner>);

struct Inner {
    win: adw::ApplicationWindow,
    nav: adw::NavigationView,
    toasts: adw::ToastOverlay,
    tabs: RefCell<Option<adw::ViewStack>>,
}

thread_local! {
    static CURRENT: RefCell<Option<Window>> = const { RefCell::new(None) };
}

impl Window {
    pub fn new(app: &adw::Application) -> Self {
        let nav = adw::NavigationView::new();
        let toasts = adw::ToastOverlay::new();
        toasts.set_child(Some(&nav));
        let overlay = gtk::Overlay::new();
        overlay.set_child(Some(&toasts));
        let win = adw::ApplicationWindow::builder()
            .application(app)
            .title("TrueCtrl")
            .default_width(400)
            .default_height(800)
            .width_request(360)
            .height_request(120)
            .build();
        crate::ui::calm::dialogs(&win);
        crate::ui::inview::pages(&win);
        crate::ui::touchtext::install(&win);
        crate::ui::cover::install(&win, &overlay);
        crate::rt::watch_touch(&win);
        crate::ui::release::watch(&win, &nav);
        // With notifications on, closing the window keeps the checks running in the background.
        win.connect_close_request(|w| {
            if crate::notify::keeps_running() {
                w.set_visible(false);
                crate::ui::lock::on_background();
                gtk::glib::Propagation::Stop
            } else {
                gtk::glib::Propagation::Proceed
            }
        });
        win.connect_is_active_notify(|w| {
            if w.is_active() {
                crate::ui::lock::on_foreground();
                crate::data::session::set_foreground(true);
            } else {
                crate::ui::lock::on_background();
            }
        });
        // The connection is open while the window is shown; closed (hidden) means background.
        win.connect_visible_notify(|w| crate::data::session::set_foreground(w.is_visible()));
        let this = Self(Rc::new(Inner { win, nav, toasts, tabs: RefCell::new(None) }));
        CURRENT.with(|c| c.replace(Some(this.clone())));
        this
    }

    pub fn current() -> Option<Window> {
        CURRENT.with(|c| c.borrow().clone())
    }
    /// Calls `f` each time the window comes on the screen after it was hidden or closed.
    pub fn on_show(&self, f: fn()) {
        self.0.win.connect_show(move |_| f());
    }
    pub fn present(&self) {
        self.0.win.present();
    }
    pub fn widget(&self) -> &adw::ApplicationWindow {
        &self.0.win
    }
    pub fn nav(&self) -> &adw::NavigationView {
        &self.0.nav
    }
    pub fn push(&self, p: &adw::NavigationPage) {
        // A selectable label never selects itself (and shows the keyboard's selection handles) on focus.
        if let Some(st) = gtk::Settings::default() {
            st.set_gtk_label_select_on_focus(false);
        }
        self.0.nav.push(p);
        // AdwNavigationView focuses the new page's first text field: that would pop up the keyboard,
        // which Android doesn't do. Tapping the field still does.
        let page = p.downgrade();
        gtk::glib::idle_add_local_once(move || {
            if let Some(r) = page.upgrade().and_then(|p| p.root())
                && r.focus().is_some_and(|f| f.is::<gtk::Text>() || f.is::<gtk::Label>() || f.is::<gtk::TextView>())
            {
                r.set_focus(None::<&gtk::Widget>);
            }
        });
    }
    pub fn pop(&self) {
        self.0.nav.pop();
    }
    /// Messages sit above the floating tab bar while the tabs show, not on it.
    fn lift_toasts(&self) {
        if self.0.nav.visible_page().and_then(|p| p.tag()).is_some_and(|t| t == "home") {
            self.0.toasts.add_css_class("above-bar");
        } else {
            self.0.toasts.remove_css_class("above-bar");
        }
    }
    pub fn toast(&self, t: &str) {
        // A long text wraps instead of being cut off at the edge of the message.
        let toast = adw::Toast::new("");
        // Fewer characters a line when the text is large, or the message is measured wider than the
        // screen, too low for its lines, and the first and last line are cut off.
        let chars = (30.0 * 98304.0 / gtk::Settings::default().map_or(98304, |s| s.gtk_xft_dpi()).max(98304) as f64) as i32;
        let label = gtk::Label::builder().label(t).wrap(t.chars().count() as i32 > chars).wrap_mode(gtk::pango::WrapMode::WordChar).max_width_chars(chars).justify(gtk::Justification::Center).build();
        toast.set_custom_title(Some(&label));
        toast.set_timeout(4);
        self.lift_toasts();
        self.0.toasts.add_toast(toast);
    }
    pub fn set_tabs(&self, s: Option<adw::ViewStack>) {
        self.0.tabs.replace(s);
    }
    /// Shows a main tab ("overview", "storage", "protection", "sharing", "system"), closing pushed screens.
    pub fn select_tab(&self, name: &str) {
        self.0.nav.pop_to_tag("home");
        let s = self.0.tabs.borrow().clone();
        if let Some(s) = &s {
            s.set_visible_child_name(name);
        }
    }

    /// Builds the main screen (setup when no server is saved), and the lock screen over it when the
    /// app lock is on.
    pub fn start(&self) {
        test_server();
        self.show_root();
        let w = self.clone();
        let had = std::cell::Cell::new(!crate::data::servers::all().is_empty());
        crate::data::servers::watch(&self.0.nav, move || {
            let has = !crate::data::servers::all().is_empty();
            if has != had.get() {
                had.set(has);
                w.show_root();
            }
            crate::data::session::changed();
        });
        // For checking screens on a device: TRUECTRL_SCROLL=<pixels> scrolls what's on screen.
        if let Some(px) = crate::hook!("TRUECTRL_SCROLL").ok().and_then(|v| v.parse::<f64>().ok()) {
            let w = self.clone();
            gtk::glib::timeout_add_local_once(std::time::Duration::from_millis(3500), move || w.debug_scroll(px));
        }
        if crate::hook!("TRUECTRL_DEBUG").as_deref() == Ok("size") {
            let w = self.clone();
            gtk::glib::timeout_add_local_once(std::time::Duration::from_secs(4), move || w.report_wide());
        }
        if crate::data::lock::enabled() && !crate::data::lock::is_open() {
            crate::ui::lock::lock_screen(self);
        } else {
            crate::data::session::changed();
        }
        tell_unreadable(self.widget());
        let me = self.clone();
        crate::saved::on_failure(move || {
            let now = me.widget().is_visible() && !(crate::data::lock::enabled() && !crate::data::lock::is_open());
            if now {
                me.toast(crate::i18n::t("This couldn't be saved. Is this phone's storage full?"));
            }
            now
        });
        crate::saved::later();
    }

    /// Testing aid: scrolls every scrolled view that's on screen by `px`.
    pub fn debug_scroll(&self, px: f64) {
        fn walk(w: &gtk::Widget, px: f64) {
            if let Some(sw) = w.downcast_ref::<gtk::ScrolledWindow>() {
                if sw.is_mapped() {
                    let adj = sw.vadjustment();
                    adj.set_value((adj.value() + px).min(adj.upper() - adj.page_size()));
                }
            }
            let mut c = w.first_child();
            while let Some(ch) = c {
                walk(&ch, px);
                c = ch.next_sibling();
            }
        }
        walk(self.0.win.upcast_ref(), px);
    }

    /// Debugging aid (TRUECTRL_DEBUG=size): lists the deepest widgets wider than a phone screen.
    pub fn report_wide(&self) {
        fn walk(w: &gtk::Widget, depth: usize, out: &mut Vec<String>) -> bool {
            let (min, _, _, _) = w.measure(gtk::Orientation::Horizontal, -1);
            let mut child_wide = false;
            let mut c = w.first_child();
            while let Some(ch) = c {
                if walk(&ch, depth + 1, out) {
                    child_wide = true;
                }
                c = ch.next_sibling();
            }
            if min > 360 && !child_wide {
                let text = w.downcast_ref::<gtk::Label>().map(|l| l.label().to_string()).unwrap_or_default();
                out.push(format!("{} {} min={} {:?} {}", depth, w.type_().name(), min, w.css_classes(), text));
            }
            min > 360
        }
        let mut out = vec![];
        walk(self.0.win.upcast_ref(), 0, &mut out);
        for l in out {
            eprintln!("wide: {l}");
        }
    }

    /// First start (or every server removed): setup fills the screen, no tabs.
    fn show_root(&self) {
        if crate::data::servers::all().is_empty() {
            self.set_tabs(None);
            self.0.nav.replace(&[crate::ui::setup::first_page(self)]);
        } else {
            self.0.nav.replace(&[crate::ui::home::page(self)]);
        }
    }
}

/// Testing hook: TRUECTRL_TEST_SERVER="<url>|password|<user>|<password>" (or "|apikey|<user>|<key>[|<pin>]")
/// adds that server when none is saved yet, so screens can be checked against a test server without
/// typing anything.
fn test_server() {
    use crate::data::servers::{self, AuthMethod, Secrets, Server};
    let Ok(spec) = crate::hook!("TRUECTRL_TEST_SERVER") else { return };
    if !servers::all().is_empty() {
        return;
    }
    let p: Vec<&str> = spec.split('|').collect();
    if p.len() < 4 {
        return;
    }
    let api = p[1].eq_ignore_ascii_case("apikey");
    let server = Server {
        name: "Test NAS".into(),
        url: p[0].trim_end_matches('/').to_string(),
        auth: if api { AuthMethod::ApiKey } else { AuthMethod::Password },
        username: p[2].into(),
        cert_pin: p.get(4).map(|s| s.to_lowercase()).unwrap_or_default(),
        http_accepted: p[0].starts_with("http://"),
        ..Default::default()
    };
    let secrets = if api { Secrets { api_key: p[3].into(), ..Default::default() } } else { Secrets { password: p[3].into(), ..Default::default() } };
    if let Err(e) = servers::add(server, &secrets) {
        eprintln!("truectrl: test server not added: {e}");
    }
}

/// Says once what of the app's own files couldn't be read.
/// Not behind the app lock: the note stays until it is unlocked (lock.rs asks again then).
pub fn tell_unreadable(win: &adw::ApplicationWindow) {
    if crate::ui::cover::shown(win) {
        return;
    }
    use crate::i18n::t;
    let dir = crate::data::prefs::dir();
    crate::ui::unreadable::tell(win, &[
        (dir.join("settings.json"), t("Settings: some are back to what they were at the start, so notifications may be off. Check them.")),
        (dir.join("servers.json"), t("Servers: one may be missing (add it again), and the others are read-only now, until you turn that off.")),
        (crate::data::lock::lost_file(), t("App lock: what it saved was damaged, so the lock is off now. Set a PIN again.")),
    ]);
}
