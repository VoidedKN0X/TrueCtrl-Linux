// SPDX-License-Identifier: GPL-3.0-only
//! Background checks and push (placeholder).
pub fn start(_app: &adw::Application) {}
/// Notifications of any kind are on: TrueCtrl keeps running with the window closed.
pub fn keeps_running() -> bool {
    crate::data::prefs::load().notifications_in_use()
}
