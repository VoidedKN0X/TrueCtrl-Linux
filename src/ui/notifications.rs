// SPDX-License-Identifier: GPL-3.0-only
//! Notifications settings (placeholder).
use crate::ui::window::Window;
pub fn open(_win: &Window) {}
pub fn open_target(_win: &Window, _parts: &[&str]) -> bool {
    false
}
