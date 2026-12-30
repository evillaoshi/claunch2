use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Clone, Serialize, Deserialize)]
pub struct AppConfig {
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(default = "default_rows")]
    pub rows: usize,
    #[serde(default = "default_cols")]
    pub cols: usize,
    #[serde(default)]
    pub pages: Vec<PageConfig>,

    // Window / behaviour options. All have defaults so version-2 configs keep
    // working without a manual migration.
    #[serde(default = "default_caption")]
    pub caption: String,
    /// Bottom-edge left click shows the panel.
    #[serde(default = "default_true")]
    pub edge_click: bool,
    /// Mouse leaving the panel hides it (after `hide_delay_ms`).
    #[serde(default = "default_true")]
    pub auto_hide: bool,
    #[serde(default = "default_hide_delay")]
    pub hide_delay_ms: u64,
    #[serde(default = "default_true")]
    pub always_on_top: bool,
    /// Pinned panel: do not auto-hide after the leave timeout.
    #[serde(default)]
    pub pinned: bool,
    /// Clipboard history recording and Win+V interception.
    #[serde(default = "default_true")]
    pub clipboard_enabled: bool,
    /// Keep history in SQLite across restarts.
    #[serde(default)]
    pub clipboard_persist: bool,
    /// Number of recent clipboard entries to keep.
    #[serde(default = "default_clipboard_limit")]
    pub clipboard_max_entries: usize,
    /// Maximum number of entries displayed in the Win+V panel.
    #[serde(default = "default_clipboard_display_count")]
    pub clipboard_display_count: usize,
    /// Clipboard history item text size in logical pixels.
    #[serde(default = "default_clipboard_item_font_size")]
    pub clipboard_item_font_size: u32,
    /// File entry paste mode: 0 = CF_HDROP file only, 1 = path text only, 2 = file + path text.
    #[serde(default = "default_clipboard_file_output_mode")]
    pub clipboard_file_output_mode: u32,
    /// Pause clipboard recording while keeping existing history.
    #[serde(default)]
    pub clipboard_paused: bool,
    /// Skip clipboard updates coming from password managers.
    #[serde(default = "default_true")]
    pub clipboard_ignore_password_managers: bool,
    /// Comma/semicolon/newline separated process blacklist (optional .exe suffix).
    #[serde(default)]
    pub clipboard_blacklist: String,
    /// Mask sensitive content in the clipboard panel (paste still uses plaintext).
    #[serde(default = "default_true")]
    pub clipboard_sensitive_mask: bool,
    /// Burn-after-reading delay for sensitive entries in minutes (0 = off).
    #[serde(default = "default_clipboard_burn_minutes")]
    pub clipboard_burn_minutes: u32,
    /// Icon size in the 48px-wide tile.
    #[serde(default = "default_icon_size")]
    pub icon_size: u32,
    /// Item label font size (SimSun).
    #[serde(default = "default_label_size")]
    pub label_size: u32,
    #[serde(default = "default_true")]
    pub show_labels: bool,
    /// Built-in appearance theme id, e.g. `winc-paper` or `winc-night`.
    #[serde(default = "default_theme")]
    pub theme: String,
    /// Capture screenshot with the mouse cursor when available.
    #[serde(default)]
    pub screenshot_include_cursor: bool,
    /// Also place a temporary image file on the clipboard (paste as file).
    #[serde(default = "default_true")]
    pub screenshot_paste_as_file: bool,
    /// Temporary clipboard file format: 0 PNG, 1 JPEG, 2 BMP.
    #[serde(default)]
    pub screenshot_file_format: u32,
    /// Global screenshot hotkey, e.g. "Ctrl+F1", "Ctrl+E", "Ctrl+Alt+S".
    #[serde(default = "default_screenshot_hotkey")]
    pub screenshot_hotkey: String,
    /// Whether the global screenshot hotkey is active.
    #[serde(default = "default_true")]
    pub screenshot_hotkey_enabled: bool,
    /// Automatically run OCR after creating a pinned screenshot.
    #[serde(default = "default_true")]
    pub screenshot_pin_auto_ocr: bool,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct PageConfig {
    pub name: String,
    #[serde(default)]
    pub items: Vec<ItemConfig>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct ItemConfig {
    pub label: String,
    pub command: String,
    /// A deleted item becomes an empty slot: the index is preserved so later
    /// icons do not shift left.
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// File name under %WINDIR%\System32, or an absolute path.
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub tint: Option<u32>,
    /// Optional command-line parameters passed to the target.
    #[serde(default)]
    pub args: Option<String>,
    /// Optional working directory (CLaunch.ini Directory).
    #[serde(default)]
    pub working_dir: Option<String>,
}

impl ItemConfig {
    pub fn empty() -> Self {
        Self {
            label: String::new(),
            command: String::new(),
            enabled: false,
            icon: None,
            tint: None,
            args: None,
            working_dir: None,
        }
    }
}

fn default_version() -> u32 { 9 }
fn default_screenshot_hotkey() -> String { "Ctrl+F1".to_string() }
fn default_caption() -> String { "claunch2".to_string() }
fn default_true() -> bool { true }
fn default_hide_delay() -> u64 { 300 }
fn default_clipboard_limit() -> usize { 100 }
fn default_clipboard_display_count() -> usize { 10 }
fn default_clipboard_item_font_size() -> u32 { 12 }
fn default_clipboard_file_output_mode() -> u32 { 2 }
fn default_clipboard_burn_minutes() -> u32 { 5 }
fn default_theme() -> String { crate::theme::DEFAULT_ID.to_string() }
fn default_icon_size() -> u32 { 32 }
fn default_label_size() -> u32 { 12 }
fn default_rows() -> usize { 2 }
pub fn screenshot_include_cursor() -> bool { load_or_create().screenshot_include_cursor }
pub fn screenshot_paste_as_file() -> bool { load_or_create().screenshot_paste_as_file }
pub fn screenshot_file_format() -> u32 { load_or_create().screenshot_file_format }
pub fn screenshot_hotkey() -> String { load_or_create().screenshot_hotkey.clone() }
pub fn screenshot_hotkey_enabled() -> bool { load_or_create().screenshot_hotkey_enabled }
pub fn screenshot_pin_auto_ocr() -> bool { load_or_create().screenshot_pin_auto_ocr }
pub fn clipboard_file_output_mode() -> u32 { load_or_create().clipboard_file_output_mode }
fn default_cols() -> usize { 12 }

/// Portable config location: the directory containing the executable, not
/// `%APPDATA%`. This keeps settings next to `claunch2.exe` so the whole
/// program folder can be copied or moved as one unit.
///
/// `current_exe()` is preferred over `current_dir()` because a shortcut can
/// start the process with an unrelated working directory (sometimes
/// `C:\Windows\System32`), which would put the config somewhere unexpected.
pub fn config_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|p| p.to_path_buf()))
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Old location used up to v0.6.2. Kept only to migrate the user's existing
/// settings into the portable location once.
fn legacy_config_path() -> Option<PathBuf> {
    std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .map(|base| base.join("CLaunchClone").join("config.json"))
}

fn migrate_legacy_config(path: &Path) {
    if path.exists() {
        return;
    }
    let Some(legacy) = legacy_config_path() else {
        return;
    };
    if legacy == path || !legacy.exists() {
        return;
    }
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    match fs::copy(&legacy, path) {
        Ok(bytes) => {
            crate::platform::log::write(&format!(
                "migrated config from {} to {} ({bytes} bytes)",
                legacy.display(),
                path.display()
            ));
        }
        Err(err) => {
            crate::platform::log::write(&format!(
                "failed to migrate config {} -> {}: {err}",
                legacy.display(),
                path.display()
            ));
        }
    }
}

pub fn config_path() -> PathBuf {
    config_dir().join("config.json")
}

pub fn load_or_create() -> AppConfig {
    let dir = config_dir();
    let _ = fs::create_dir_all(&dir);
    let path = config_path();
    migrate_legacy_config(&path);
    if path.exists() {
        match load() {
            Ok(mut config) => {
                crate::platform::log::write(&format!("loaded config: {}", path.display()));
                if config.version < 2 {
                    config.version = 2;
                    if config.cols == 10 {
                        config.cols = 12;
                    }
                    crate::platform::log::write("migrated config to version 2 (12 columns)");
                }
                if config.version < 3 {
                    config.version = 3;
                    let _ = save(&config);
                    crate::platform::log::write("migrated config to version 3 (window options)");
                }
                if config.version < 4 {
                    config.version = 4;
                    if !crate::theme::exists(&config.theme) {
                        config.theme = default_theme();
                    }
                    let _ = save(&config);
                    crate::platform::log::write("migrated config to version 4 (appearance theme)");
                }
                if config.version < 5 {
                    config.version = 5;
                    if !crate::config::valid_clipboard_limit(config.clipboard_max_entries) {
                        config.clipboard_max_entries = default_clipboard_limit();
                    }
                    let _ = save(&config);
                    crate::platform::log::write("migrated config to version 5 (clipboard history)");
                }
                if config.version < 6 {
                    config.version = 6;
                    if !crate::config::valid_clipboard_item_font_size(
                        config.clipboard_item_font_size,
                    ) {
                        config.clipboard_item_font_size = default_clipboard_item_font_size();
                    }
                    let _ = save(&config);
                    crate::platform::log::write(
                        "migrated config to version 6 (clipboard item font size)",
                    );
                }
                if config.version < 7 {
                    config.version = 7;
                    if !crate::config::valid_clipboard_display_count(config.clipboard_display_count) {
                        config.clipboard_display_count = default_clipboard_display_count();
                    }
                    let _ = save(&config);
                    crate::platform::log::write("migrated config to version 7 (clipboard display count)");
                }
                if config.version < 8 {
                    config.version = 8;
                    if config.screenshot_file_format > 2 { config.screenshot_file_format = 0; }
                    let _ = save(&config);
                    crate::platform::log::write("migrated config to version 8 (screenshot options)");
                }
                if config.version < 9 {
                    config.version = 9;
                    if config.screenshot_hotkey.trim().is_empty() {
                        config.screenshot_hotkey = default_screenshot_hotkey();
                    }
                    let _ = save(&config);
                    crate::platform::log::write("migrated config to version 9 (screenshot hotkey)");
                }
                if config.version < 10 {
                    config.version = 10;
                    // LumaShot-compatible default: do not bake the pointer into screenshots.
                    // Users may opt in explicitly via settings.
                    config.screenshot_include_cursor = false;
                    let _ = save(&config);
                    crate::platform::log::write("migrated config to version 10 (screenshot cursor excluded by default)");
                }
                if config.version < 11 {
                    config.version = 11;
                    let _ = save(&config);
                    crate::platform::log::write("migrated config to version 11 (screenshot hotkey toggle)");
                }
                if config.version < 12 {
                    config.version = 12;
                    config.screenshot_pin_auto_ocr = true;
                    let _ = save(&config);
                    crate::platform::log::write("migrated config to version 12 (automatic pin OCR)");
                }
                if config.version < 13 {
                    config.version = 13;
                    if config.clipboard_file_output_mode > 2 {
                        config.clipboard_file_output_mode = default_clipboard_file_output_mode();
                    }
                    if config.clipboard_burn_minutes > 1440 {
                        config.clipboard_burn_minutes = default_clipboard_burn_minutes();
                    }
                    let _ = save(&config);
                    crate::platform::log::write("migrated config to version 13 (clipboard privacy/options)");
                }
                if config.theme.trim().is_empty() || !crate::theme::exists(&config.theme) {
                    config.theme = default_theme();
                }
                return config;
            }
            Err(err) => {
                crate::platform::log::write(&format!(
                    "failed to load config {}: {err}; backing up and recreating",
                    path.display()
                ));
                let backup = path.with_extension("json.bad");
                let _ = fs::rename(&path, backup);
            }
        }
    }

    let config = default_config();
    match serde_json::to_string_pretty(&config) {
        Ok(json) => {
            if let Err(err) = fs::write(&path, json) {
                crate::platform::log::write(&format!(
                    "failed to write default config {}: {err}",
                    path.display()
                ));
            } else {
                crate::platform::log::write(&format!(
                    "created default config: {}",
                    path.display()
                ));
            }
        }
        Err(err) => {
            crate::platform::log::write(&format!("serialize default config failed: {err}"));
        }
    }
    config
}

pub fn load() -> Result<AppConfig, String> {
    let path = config_path();
    let text = fs::read_to_string(&path).map_err(|e| e.to_string())?;
    serde_json::from_str(&text).map_err(|e| e.to_string())
}

pub fn save(config: &AppConfig) -> Result<(), String> {
    let path = config_path();
    let _ = fs::create_dir_all(config_dir());
    match serde_json::to_string_pretty(config) {
        Ok(json) => {
            if let Err(err) = fs::write(&path, json) {
                let message = format!("failed to save config {}: {err}", path.display());
                crate::platform::log::write(&message);
                return Err(message);
            }
            Ok(())
        }
        Err(err) => {
            let message = format!("serialize config failed: {err}");
            crate::platform::log::write(&message);
            Err(message)
        }
    }
}


pub fn default_config() -> AppConfig {
    let item = |label: &str, command: &str, icon: &str, tint: u32| ItemConfig {
        label: label.to_string(),
        command: command.to_string(),
        enabled: true,
        icon: if icon.is_empty() {
            None
        } else {
            Some(icon.to_string())
        },
        tint: Some(tint),
        args: None,
        working_dir: None,
    };

    // Mirrors the supplied CLaunch.ini: three pages, with the original five
    // button registrations on Page 1. Empty pages keep their slots.
    AppConfig {
        version: 13,
        rows: 2,
        cols: 12,
        caption: default_caption(),
        edge_click: true,
        auto_hide: true,
        hide_delay_ms: default_hide_delay(),
        always_on_top: true,
        pinned: false,
        clipboard_enabled: true,
        clipboard_persist: false,
        clipboard_max_entries: default_clipboard_limit(),
        clipboard_display_count: default_clipboard_display_count(),
        clipboard_item_font_size: default_clipboard_item_font_size(),
        clipboard_file_output_mode: default_clipboard_file_output_mode(),
        clipboard_paused: false,
        clipboard_ignore_password_managers: true,
        clipboard_blacklist: String::new(),
        clipboard_sensitive_mask: true,
        clipboard_burn_minutes: default_clipboard_burn_minutes(),
        icon_size: 32,
        label_size: 12,
        show_labels: true,
        theme: default_theme(),
        screenshot_include_cursor: false,
        screenshot_paste_as_file: true,
        screenshot_file_format: 0,
        screenshot_hotkey: default_screenshot_hotkey(),
        screenshot_hotkey_enabled: true,
        screenshot_pin_auto_ocr: true,
        pages: vec![
            PageConfig {
                name: "Page 1".to_string(),
                items: vec![
                    item("我的电脑", "shell:MyComputerFolder", "", 0x2f6fa8),
                    item("控制面板", "control.exe", "control.exe", 0x3a7bd5),
                    item("文档", "shell:Personal", "", 0xd4a017),
                    item("回收站", "shell:RecycleBinFolder", "", 0x0078d4),
                    item(
                        "スクリーンセーバー停止",
                        "rundll32.exe user32.dll,UpdatePerUserSystemParameters",
                        "rundll32.exe",
                        0x8e44ad,
                    ),
                ],
            },
            PageConfig {
                name: "Page 2".to_string(),
                items: Vec::new(),
            },
            PageConfig {
                name: "Page 3".to_string(),
                items: Vec::new(),
            },
        ],
    }
}


pub fn valid_clipboard_limit(value: usize) -> bool {
    (10..=1_000).contains(&value)
}

pub fn valid_clipboard_display_count(value: usize) -> bool {
    (1..=1_000).contains(&value)
}

pub fn valid_clipboard_item_font_size(value: u32) -> bool {
    (8..=32).contains(&value)
}
