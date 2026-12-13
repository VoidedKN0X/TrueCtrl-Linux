// SPDX-License-Identifier: GPL-3.0-only
//! The app lock screens (placeholder).
use crate::ui::window::Window;
pub fn on_background() {}
pub fn on_foreground() {}
pub fn lock_screen(_win: &Window) {}
pub fn open_after_unlock(_target: &str) {}
/// An outside app (browser) is about to open from TrueCtrl: coming back soon doesn't count as leaving.
pub fn expect_return() {}
pub fn open_target(_win: &Window, _parts: &[&str]) -> bool {
    false
}
