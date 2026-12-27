//! The Pane's own settings, saved in %LOCALAPPDATA%\The Pane\settings.json.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter};

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Settings {
    /// US ZIP code for the weather ("" = not set).
    pub zip: String,
    /// Widget packages turned off in Pane settings (e.g. "steam"): their
    /// widgets can't be added, and none are placed. The packages themselves,
    /// and which widgets are in each, are in src/widgets/list.js.
    pub disabled_packages: Vec<String>,
}

fn file() -> Option<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA")?;
    Some(PathBuf::from(base).join("The Pane").join("settings.json"))
}

pub fn load() -> Settings {
    file()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

/// Save the settings and tell every window (the pane and the desktop).
fn store(app: &AppHandle, settings: &Settings) -> Result<(), String> {
    let path = file().ok_or("No settings folder")?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let json = serde_json::to_string_pretty(settings).map_err(|e| e.to_string())?;
    // Write a temporary file and swap it in, so a crash can't leave half a file.
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, json).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, &path).map_err(|e| e.to_string())?;
    let _ = app.emit("settings-changed", settings);
    Ok(())
}

#[tauri::command]
pub fn get_settings() -> Settings {
    load()
}

/// Saves the settings and tells every window. Widget packages are turned on
/// and off with `set_widget_package`, so they're kept as they are here.
#[tauri::command]
pub fn save_settings(app: AppHandle, settings: Settings) -> Result<(), String> {
    let zip = settings.zip.trim();
    if !zip.is_empty() && !(zip.len() == 5 && zip.bytes().all(|b| b.is_ascii_digit())) {
        return Err("ZIP code must be 5 digits".into());
    }
    let settings = Settings { zip: zip.to_string(), disabled_packages: load().disabled_packages };
    store(&app, &settings)
}

/// Turn a widget package on or off. Turning it off removes its widgets
/// (`kinds`) from the pane and the desktop.
#[tauri::command]
pub fn set_widget_package(app: AppHandle, package: String, enabled: bool, kinds: Vec<String>) -> Result<(), String> {
    if package.is_empty() {
        return Err("No package".into());
    }
    let mut settings = load();
    settings.disabled_packages.retain(|p| p != &package);
    if !enabled {
        settings.disabled_packages.push(package);
        crate::widgets::remove_kinds(&app, &kinds)?;
    }
    store(&app, &settings)
}
