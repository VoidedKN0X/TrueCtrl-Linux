// SPDX-License-Identifier: GPL-3.0-only
//! Adding and editing a server (placeholder).
use crate::ui::window::Window;
pub fn first_page(_win: &Window) -> adw::NavigationPage {
    adw::NavigationPage::builder().title("TrueCtrl").child(&crate::ui::widgets::empty("network-server-symbolic", "TrueCtrl", None)).build()
}
pub fn open_add(_win: &Window) {}
pub fn open_edit(_win: &Window, _id: &str) {}
pub fn open_target(_win: &Window, _parts: &[&str]) -> bool {
    false
}
