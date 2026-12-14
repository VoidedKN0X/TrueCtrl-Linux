// SPDX-License-Identifier: GPL-3.0-only
//! Network interfaces with their addresses and live traffic (NetworkScreen.kt). The traffic comes from
//! the reporting.realtime subscription while the screen is open.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;

use super::load::{Load, tint_row};
use crate::api::system::{self, NetInterface, NetRate};
use crate::data::session;
use crate::i18n::{f, t};
use crate::ui::{widgets, window::Window};

const ICON: &str = "network-wired-symbolic";

/// The rows that live traffic updates, per interface.
struct Live {
    iface: NetInterface,
    link: adw::ActionRow,
    traffic: adw::ActionRow,
}

#[derive(Default)]
struct State {
    rates: HashMap<String, NetRate>,
    rows: Vec<Live>,
}

fn rate(bytes_per_second: f64) -> String {
    f("{a0}/s", &[("a0", &crate::fmt::bytes(bytes_per_second as i64))])
}

fn link_line(i: &NetInterface, r: Option<&NetRate>) -> String {
    let mut parts: Vec<String> = vec![];
    if !i.description.trim().is_empty() {
        parts.push(i.description.clone());
    }
    if !i.kind.trim().is_empty() {
        let k = i.kind.to_lowercase().replace('_', " ");
        let mut c = k.chars();
        parts.push(c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default());
    }
    if let Some(s) = r.and_then(|r| r.speed_mbps) {
        parts.push(f("{a0} Mb/s", &[("a0", &s)]));
    }
    if let Some(m) = i.mtu {
        parts.push(f("MTU {a0}", &[("a0", &m)]));
    }
    parts.join("  ·  ")
}

fn apply(state: &State) {
    for live in &state.rows {
        let r = state.rates.get(&live.iface.name);
        live.link.set_subtitle(&glib::markup_escape_text(&link_line(&live.iface, r)));
        if let Some(r) = r {
            live.traffic.set_subtitle(&glib::markup_escape_text(&f("↓ {a0}   ↑ {a1}", &[("a0", &rate(r.rx)), ("a1", &rate(r.tx))])));
        }
        live.traffic.set_visible(r.is_some());
    }
}

pub fn open(win: &Window) {
    let state: Rc<RefCell<State>> = Rc::default();
    let s2 = state.clone();
    let (l, _) = Load::open(
        win,
        t("Network"),
        ICON,
        t("Couldn't load network interfaces"),
        3600,
        || {
            let c = session::require();
            async move { Ok(system::interfaces(&c?).await?) }
        },
        move |_, body, list: Vec<NetInterface>| show(&s2, body, list),
    );
    // Live traffic, every 2 seconds. Subscribes again for another server.
    let subscribe = {
        let (state, top) = (state.clone(), l.top.clone());
        move || {
            let Some(c) = session::conn() else { return };
            let st = state.clone();
            let guard = crate::rt::forward(
                move || c.subscribe(system::REALTIME_EVENT),
                move |ev: crate::api::RpcEvent| {
                    if let Some(rates) = system::net_rates(&ev.fields) {
                        st.borrow_mut().rates = rates;
                        apply(&st.borrow());
                    }
                },
            );
            unsafe { top.set_data("realtime", guard) };
        }
    };
    subscribe();
    session::watch_active(&l.top, subscribe);
}

fn show(state: &Rc<RefCell<State>>, body: &gtk::Box, list: Vec<NetInterface>) {
    if list.is_empty() {
        state.borrow_mut().rows.clear();
        body.append(&widgets::empty(ICON, t("No network interfaces"), None));
        return;
    }
    let mut rows = vec![];
    for i in list {
        let g = widgets::Group::new(Some(&i.name));
        let link = tint_row(if i.link_up { t("Link up") } else { t("Link down") }, Some(&link_line(&i, None)), Some(ICON), if i.link_up { "ok" } else { "idle" }, false, None::<fn()>);
        g.add(&link);
        let mut addrs: Vec<String> = if i.addresses.is_empty() { vec![t("None").to_string()] } else { i.addresses.clone() };
        if i.dhcp {
            addrs.push(t("Address from DHCP").to_string());
        }
        g.add(&widgets::row(t("Addresses"), Some(&addrs.join("\n")), None));
        let traffic = widgets::row(t("Traffic now"), None, None);
        traffic.add_css_class("numeric");
        g.add(&traffic);
        body.append(&g.root);
        rows.push(Live { iface: i, link, traffic });
    }
    let mut st = state.borrow_mut();
    st.rows = rows;
    drop(st);
    apply(&state.borrow());
}
