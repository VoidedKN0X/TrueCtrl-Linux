// SPDX-License-Identifier: GPL-3.0-only
//! Overview, Storage, Protection, Sharing and System on the floating tab bar; the profile picture at
//! the top right opens You (AppRoot.kt, Ui.kt ProfileButton).

use adw::prelude::*;

use crate::data::session;
use crate::i18n::t;
use crate::ui::window::Window;

/// The profile picture, top right on every main screen: the active server's first letter.
pub fn avatar(win: &Window) -> gtk::Widget {
    let b = gtk::Button::builder().tooltip_text(t("You")).css_classes(["square-button"]).valign(gtk::Align::Center).build();
    let fill = {
        let b = b.clone();
        move || {
            match session::active() {
                Some(s) => {
                    b.set_icon_name("");
                    b.set_label(&s.initial());
                }
                None => b.set_icon_name("avatar-default-symbolic"),
            }
            // (Its text, the initial, is its name otherwise.)
            b.reset_relation(gtk::AccessibleRelation::LabelledBy);
            b.update_property(&[gtk::accessible::Property::Label(t("You"))]);
        }
    };
    fill();
    session::watch_active(&b, fill);
    let w = win.clone();
    b.connect_clicked(move |_| crate::ui::you::open(&w));
    b.upcast()
}

/// The header of a main tab (CtrlTopBar): the "TRUE/CTRL" wordmark on the left (CtrlWordmark: the
/// system font, 13, semibold, the slash in the accent), the profile picture on the right.
pub fn tab_header(win: &Window) -> adw::HeaderBar {
    let h = adw::HeaderBar::builder().show_start_title_buttons(false).show_end_title_buttons(false).css_classes(["ctrl-topbar"]).build();
    h.set_show_title(false);
    let mark = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    mark.add_css_class("ctrl-wordmark");
    mark.update_property(&[gtk::accessible::Property::Label("TrueCtrl")]);
    mark.append(&gtk::Label::new(Some("TRUE")));
    mark.append(&gtk::Label::builder().label("/").css_classes(["wordmark-slash"]).build());
    mark.append(&gtk::Label::new(Some("CTRL")));
    h.pack_start(&mark);
    h.pack_end(&avatar(win));
    h
}

/// The floating tab bar (CtrlBottomBar): a pill only as wide as its tabs, centred, in the see-through
/// bar tone with a thin edge and a soft shadow. The selected tab is a soft block of a deeper accent tone
/// with its icon and name; the others show just their icon. A light tick when the tab changes.
fn tab_bar(stack: &adw::ViewStack, tabs: &[(&'static str, &'static str, &'static str)]) -> gtk::Box {
    let bar = gtk::Box::new(gtk::Orientation::Horizontal, 2);
    bar.add_css_class("ctrl-tabbar");
    bar.set_halign(gtk::Align::Center);
    bar.set_valign(gtk::Align::End);
    let mut parts: Vec<(&'static str, gtk::Button, gtk::Image, gtk::Label)> = vec![];
    for (name, title, icon_name) in tabs {
        let img = gtk::Image::from_icon_name(icon_name);
        let label = gtk::Label::builder().label(*title).ellipsize(gtk::pango::EllipsizeMode::End).css_classes(["ctrl-tab-label"]).build();
        let inner = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        inner.set_halign(gtk::Align::Center);
        inner.append(&img);
        inner.append(&label);
        let b = gtk::Button::builder().child(&inner).css_classes(["ctrl-tab"]).tooltip_text(*title).build();
        b.update_property(&[gtk::accessible::Property::Label(title)]);
        let (st, n) = (stack.clone(), *name);
        b.connect_clicked(move |_| {
            if st.visible_child_name().as_deref() != Some(n) {
                crate::ui::util::haptic(crate::haptic::TOUCH);
            } else if let Some(page) = st.visible_child() {
                // The tab you are on: back to the top of its list.
                to_top(&page);
            }
            st.set_visible_child_name(n);
        });
        bar.append(&b);
        crate::ui::widgets::tab_fits(&bar, &label);
        parts.push((name, b, img, label));
    }
    let update = move |st: &adw::ViewStack| {
        let cur = st.visible_child_name();
        for (name, b, img, label) in &parts {
            let sel = cur.as_deref() == Some(*name);
            if sel {
                b.add_css_class("selected");
            } else {
                b.remove_css_class("selected");
            }
            img.set_pixel_size(if sel { 20 } else { 22 });
            label.set_visible(sel);
            b.set_hexpand(false);
            b.set_has_tooltip(!sel);
        }
    };
    update(stack);
    stack.connect_visible_child_name_notify(update);
    bar
}

pub fn page(win: &Window) -> adw::NavigationPage {
    // (Each tab as high as it needs to be, not as the highest of them: with the keyboard open there is little height.)
    let stack = adw::ViewStack::builder().vhomogeneous(false).build();
    let tabs: [(&'static str, &'static str, &'static str); 5] = [
        ("overview", t("Overview"), "view-grid-symbolic"),
        ("storage", t("Storage"), "drive-harddisk-symbolic"),
        ("protection", t("Protection"), "security-high-symbolic"),
        ("sharing", t("Sharing"), "folder-remote-symbolic"),
        ("system", t("System"), "network-server-symbolic"),
    ];
    let mut headers = vec![];
    for (name, title, icon) in tabs {
        let h = tab_header(win);
        let content = match name {
            "overview" => crate::ui::overview::tab(win, &h),
            "storage" => crate::ui::storage::tab(win, &h),
            "protection" => crate::ui::protection::tab(win, &h),
            "sharing" => crate::ui::sharing::tab(win, &h),
            _ => crate::ui::system::tab(win, &h),
        };
        let tv = adw::ToolbarView::new();
        tv.add_top_bar(&h);
        tv.set_content(Some(&content));
        stack.add_titled_with_icon(&tv, Some(name), title, icon);
        headers.push(h);
    }
    let bar = tab_bar(&stack, &tabs);
    let overlay = gtk::Overlay::new();
    overlay.set_child(Some(&stack));
    // The bar floats over the page with the page blurred behind it (blurbar.rs), like Android's Haze.
    let bar_blur = crate::ui::blurbar::BlurBar::new(&bar, &stack, 999.0, false);
    bar_blur.set_halign(gtk::Align::Center);
    bar_blur.set_valign(gtk::Align::End);
    overlay.add_overlay(&bar_blur);
    crate::ui::room::bar(win.widget(), &bar_blur);
    // Tablets and landscape: the tabs move to the header, the floating bar goes.
    let wide = adw::Breakpoint::new(adw::BreakpointCondition::new_length(adw::BreakpointConditionLengthType::MinWidth, 700.0, adw::LengthUnit::Sp));
    wide.add_setter(&bar_blur, "visible", Some(&false.to_value()));
    for h in &headers {
        let top = adw::ViewSwitcher::builder().stack(&stack).policy(adw::ViewSwitcherPolicy::Wide).visible(false).build();
        h.set_title_widget(Some(&top));
        h.set_show_title(true);
        wide.add_setter(&top, "visible", Some(&true.to_value()));
    }
    win.widget().add_breakpoint(wide);
    win.set_tabs(Some(stack.clone()));
    // For checking screens on a device: TRUECTRL_TAB=storage, TRUECTRL_PAGE=you|settings|pool/1|…
    if let Ok(t) = crate::hook!("TRUECTRL_TAB") {
        stack.set_visible_child_name(&t);
    }
    if let Ok(p) = crate::hook!("TRUECTRL_PAGE") {
        let w = win.clone();
        gtk::glib::timeout_add_local_once(std::time::Duration::from_millis(900), move || crate::ui::open_target(&w, &p));
    }
    // TRUECTRL_TEST_SOAK=<secs> (testhooks builds): every few seconds the next tab or screen, for long runs.
    #[cfg(feature = "testhooks")]
    {
        use crate::ui::soak::Step;
        let mut steps: Vec<Step> = vec![];
        for tab in ["overview", "storage", "protection", "sharing", "system"] {
            let s = stack.clone();
            steps.push((tab, std::rc::Rc::new(move || s.set_visible_child_name(tab))));
        }
        for p in ["you", "settings", "notifications", "servers", "apps", "app/plex", "storage/datasets", "storage/disks", "snapshots", "cron", "jobs", "services", "updates"] {
            let w = win.clone();
            steps.push((p, std::rc::Rc::new(move || crate::ui::open_target(&w, p))));
        }
        crate::ui::soak::start(win.widget(), "TRUECTRL_TEST_SOAK", "TRUECTRL_TEST_FONT", steps);
    }
    // TRUECTRL_TEST_FRAMES=12 (testhooks builds): after 12 s, scrolls the open tab's list for 4 s and prints
    // the frame times.
    #[cfg(feature = "testhooks")]
    crate::ui::frametest::schedule(&stack, "TRUECTRL_TEST_FRAMES");
    no_text_focus(&stack);
    adw::NavigationPage::builder().title("TrueCtrl").tag("home").child(&overlay).build()
}

/// Opening a tab, or the window, never puts the cursor in a search field (that would pop up the
/// keyboard), as on Android; tapping the field does.
fn no_text_focus(stack: &adw::ViewStack) {
    fn clear(w: &impl IsA<gtk::Widget>) {
        if let Some(r) = w.root()
            && r.focus().is_some_and(|f| f.is::<gtk::Text>())
        {
            r.set_focus(None::<&gtk::Widget>);
        }
    }
    stack.connect_visible_child_name_notify(clear);
    stack.connect_map(|s| {
        let w = s.downgrade();
        gtk::glib::idle_add_local_once(move || {
            if let Some(s) = w.upgrade() {
                clear(&s);
            }
        });
    });
}

/// Scrolls the tab's main list back to its top (a tap on the tab that is already open): the first
/// scrolled list on screen under `page` that isn't at its top. Animated over a quarter of a second;
/// at once when animations are off or the way is long. At the top already: nothing happens.
fn to_top(page: &gtk::Widget) {
    use adw::prelude::*;
    let mut queue = std::collections::VecDeque::from([page.clone()]);
    while let Some(w) = queue.pop_front() {
        if !w.is_mapped() {
            continue;
        }
        if let Some(sc) = w.downcast_ref::<gtk::ScrolledWindow>() {
            let adj = sc.vadjustment();
            let from = adj.value();
            if from > adj.lower() {
                let animate = gtk::Settings::default().is_none_or(|s| s.is_gtk_enable_animations()) && from - adj.lower() < 20.0 * adj.page_size().max(1.0);
                if animate {
                    let (a2, to) = (adj.clone(), adj.lower());
                    let target = adw::CallbackAnimationTarget::new(move |v| a2.set_value(v));
                    adw::TimedAnimation::builder().widget(sc).value_from(from).value_to(to).duration(250).easing(adw::Easing::EaseOutCubic).target(&target).build().play();
                } else {
                    adj.set_value(adj.lower());
                }
                return;
            }
        }
        let mut c = w.first_child();
        while let Some(x) = c {
            c = x.next_sibling();
            queue.push_back(x);
        }
    }
}
