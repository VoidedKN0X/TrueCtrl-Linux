// SPDX-License-Identifier: GPL-3.0-only
//! Apps, Update all apps, the app catalog, installing and container logs (placeholder until ported).

use crate::ui::window::Window;

/// Opens one of these screens from a target like "apps"; false when it isn't one of them.
pub fn open_target(_win: &Window, _parts: &[&str]) -> bool {
    false
}

/// The apps list (AppsScreen.kt).
pub fn open_apps(_win: &Window) {}

/// Update all apps (AppUpdatesScreen.kt).
pub fn open_app_updates(_win: &Window) {}

/// The app catalog (CatalogScreen.kt).
pub fn open_catalog(_win: &Window) {}
