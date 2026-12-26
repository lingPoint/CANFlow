//! Local display preference for the analysis window chrome.
//!
//! Theme choice is stored beside other per-user CANFlow Rust files. It is not
//! part of the project schema.

use std::path::PathBuf;

use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::{px, App};

pub fn apply_startup_theme(cx: &mut App) {
    match load_saved_theme() {
        Some(mode) => Theme::change(mode, None, cx),
        None => Theme::sync_system_appearance(None, cx),
    }
    apply_chrome_radius(cx);
}

pub fn set_theme(mode: ThemeMode, cx: &mut App) {
    Theme::change(mode, None, cx);
    apply_chrome_radius(cx);
    remember_theme(mode);
}

fn apply_chrome_radius(cx: &mut App) {
    Theme::update(cx, |theme| {
        theme.radius = px(6.0);
        theme.radius_lg = px(8.0);
    });
}

pub fn remember_theme(mode: ThemeMode) {
    let path = theme_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(path, mode.name());
}

fn load_saved_theme() -> Option<ThemeMode> {
    let text = std::fs::read_to_string(theme_path()).ok()?;
    match text.trim() {
        "light" => Some(ThemeMode::Light),
        "dark" => Some(ThemeMode::Dark),
        _ => None,
    }
}

fn theme_path() -> PathBuf {
    config_dir().join("theme.txt")
}

fn config_dir() -> PathBuf {
    if let Ok(appdata) = std::env::var("APPDATA") {
        if !appdata.is_empty() {
            return PathBuf::from(appdata).join("canflow-rs");
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        if !home.is_empty() {
            return PathBuf::from(home).join(".config").join("canflow-rs");
        }
    }
    std::env::temp_dir().join("canflow-rs")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_theme_names_are_light_or_dark() {
        assert_eq!(ThemeMode::Light.name(), "light");
        assert_eq!(ThemeMode::Dark.name(), "dark");
    }
}
