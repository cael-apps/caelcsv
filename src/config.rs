use cael_core::fonts::{sanitize_font_pref, FONT_VALUE_DEFAULT};
use cael_core::i18n::sanitize_config_language;
use cael_core::themes::{sanitize_accent_pref, sanitize_theme_id, ACCENT_VALUE_DEFAULT};
use cael_core::util::{has_ntfs_ads_colon, is_unc_or_device_path_str};
use cael_shell::appearance::ThemeMode;
use cael_shell::config_store::ClampableConfig;
use cael_shell::window::WindowGeometry;
use serde::{Deserialize, Serialize};
use std::path::Path;

pub const MAX_RECENT_FILES: usize = 10;
pub const MIN_ZOOM_PERCENT: u32 = 50;
pub const MAX_ZOOM_PERCENT: u32 = 250;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CaelCsvConfig {
    pub theme_mode: ThemeMode,
    pub color_theme: String,
    pub accent_light: String,
    pub accent_dark: String,
    pub language: String,
    pub ui_font: String,
    pub mono_font: String,
    pub boost_contrast: bool,
    pub backdrop_blur: bool,
    pub mica_backdrop: bool,
    pub match_titlebar_color: bool,
    pub gpu_acceleration: bool,
    pub always_on_top: bool,
    pub show_memory_metrics: bool,
    pub has_header_default: bool,
    pub zoom_percent: u32,
    pub window: WindowGeometry,
    pub recent_files: Vec<String>,
}

impl Default for CaelCsvConfig {
    fn default() -> Self {
        Self {
            theme_mode: ThemeMode::System,
            color_theme: "default".to_string(),
            accent_light: ACCENT_VALUE_DEFAULT.to_string(),
            accent_dark: ACCENT_VALUE_DEFAULT.to_string(),
            language: "system".to_string(),
            ui_font: FONT_VALUE_DEFAULT.to_string(),
            mono_font: FONT_VALUE_DEFAULT.to_string(),
            boost_contrast: false,
            backdrop_blur: false,
            mica_backdrop: false,
            match_titlebar_color: true,
            gpu_acceleration: false,
            always_on_top: false,
            show_memory_metrics: false,
            has_header_default: true,
            zoom_percent: 100,
            window: WindowGeometry::default(),
            recent_files: Vec::new(),
        }
    }
}

impl ClampableConfig for CaelCsvConfig {
    fn clamp(&mut self) {
        self.window.clamp();
        self.color_theme = sanitize_theme_id(&self.color_theme);
        self.accent_light = sanitize_accent_pref(&self.accent_light);
        self.accent_dark = sanitize_accent_pref(&self.accent_dark);
        self.language = sanitize_config_language(&self.language);
        self.ui_font = sanitize_font_pref(&self.ui_font);
        self.mono_font = sanitize_font_pref(&self.mono_font);
        self.zoom_percent = self.zoom_percent.clamp(MIN_ZOOM_PERCENT, MAX_ZOOM_PERCENT);

        let mut deduped: Vec<String> =
            Vec::with_capacity(self.recent_files.len().min(MAX_RECENT_FILES));
        for entry in self.recent_files.drain(..) {
            let trimmed = entry.trim();
            if trimmed.is_empty()
                || trimmed.contains('\0')
                || is_unc_or_device_path_str(trimmed)
                || has_ntfs_ads_colon(Path::new(trimmed))
            {
                continue;
            }
            let already = deduped.iter().any(|existing| {
                #[cfg(target_os = "windows")]
                {
                    existing.eq_ignore_ascii_case(trimmed)
                }
                #[cfg(not(target_os = "windows"))]
                {
                    existing == trimmed
                }
            });
            if !already {
                deduped.push(trimmed.to_string());
                if deduped.len() >= MAX_RECENT_FILES {
                    break;
                }
            }
        }
        self.recent_files = deduped;
    }
}

impl CaelCsvConfig {
    pub fn record_recent_file(&mut self, path: &str) {
        let trimmed = path.trim();
        if trimmed.is_empty()
            || trimmed.contains('\0')
            || is_unc_or_device_path_str(trimmed)
            || has_ntfs_ads_colon(Path::new(trimmed))
        {
            return;
        }
        self.recent_files.retain(|existing| {
            #[cfg(target_os = "windows")]
            {
                !existing.eq_ignore_ascii_case(trimmed)
            }
            #[cfg(not(target_os = "windows"))]
            {
                existing != trimmed
            }
        });
        self.recent_files.insert(0, trimmed.to_string());
        self.clamp();
    }

    pub fn theme_mode_str(&self) -> &'static str {
        match self.theme_mode {
            ThemeMode::System => "system",
            ThemeMode::Light => "light",
            ThemeMode::Dark => "dark",
        }
    }

    pub fn cycle_theme_mode(&mut self) -> ThemeMode {
        self.theme_mode = match self.theme_mode {
            ThemeMode::System => ThemeMode::Light,
            ThemeMode::Light => ThemeMode::Dark,
            ThemeMode::Dark => ThemeMode::System,
        };
        self.theme_mode
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_config_clamp_bounds_and_hostile_entries() {
        let sample_a = if cfg!(target_os = "windows") {
            r"C:\data\a.csv"
        } else {
            "/tmp/data/a.csv"
        };
        let sample_b = if cfg!(target_os = "windows") {
            r"C:\data\b.csv"
        } else {
            "/tmp/data/b.csv"
        };
        let mut cfg = CaelCsvConfig {
            color_theme: "../../etc/passwd".to_string(),
            zoom_percent: 999,
            window: WindowGeometry {
                width: Some(10),
                height: Some(99_999),
                x: Some(-50_000),
                y: Some(50_000),
                maximized: false,
            },
            recent_files: vec![
                "".to_string(),
                r"\\server\share\evil.csv".to_string(),
                r"\\.\PhysicalDrive0".to_string(),
                "file.csv:ads".to_string(),
                "bad\0file.csv".to_string(),
                sample_a.to_string(),
                sample_a.to_string(),
                sample_b.to_string(),
            ],
            ..Default::default()
        };
        cfg.clamp();
        assert_eq!(cfg.color_theme, "etcpasswd");
        assert_eq!(cfg.zoom_percent, MAX_ZOOM_PERCENT);
        assert_eq!(cfg.window.width, Some(480));
        assert_eq!(cfg.window.height, Some(4320));
        assert_eq!(cfg.window.x, Some(-16000));
        assert_eq!(cfg.window.y, Some(16000));
        assert_eq!(cfg.recent_files.len(), 2);
        assert_eq!(cfg.recent_files[0], sample_a);
        assert_eq!(cfg.recent_files[1], sample_b);

        cfg.zoom_percent = 1;
        cfg.clamp();
        assert_eq!(cfg.zoom_percent, MIN_ZOOM_PERCENT);
    }

    #[test]
    fn test_config_recent_files_truncation_and_theme_cycle() {
        let mut cfg = CaelCsvConfig::default();
        for i in 0..15 {
            cfg.record_recent_file(&format!("file_{i}.csv"));
        }
        assert_eq!(cfg.recent_files.len(), MAX_RECENT_FILES);
        assert_eq!(cfg.recent_files[0], "file_14.csv");

        assert_eq!(cfg.theme_mode, ThemeMode::System);
        assert_eq!(cfg.cycle_theme_mode(), ThemeMode::Light);
        assert_eq!(cfg.cycle_theme_mode(), ThemeMode::Dark);
        assert_eq!(cfg.cycle_theme_mode(), ThemeMode::System);
    }

    #[test]
    fn test_language_default_and_clamp() {
        let mut cfg: CaelCsvConfig = serde_json::from_str("{}").expect("deserialize empty config");
        assert_eq!(cfg.language, "system");

        cfg.language = "../en-US".to_string();
        cfg.clamp();
        assert_eq!(cfg.language, "system");

        cfg.language = "NO".to_string();
        cfg.clamp();
        assert_eq!(cfg.language, "nb");
    }

    #[test]
    fn test_font_prefs_default_and_clamp() {
        let mut cfg: CaelCsvConfig = serde_json::from_str("{}").expect("deserialize empty config");
        assert_eq!(cfg.ui_font, "default");
        assert_eq!(cfg.mono_font, "default");

        cfg.ui_font = "System".to_string();
        cfg.mono_font = "Cascadia Mono".to_string();
        cfg.clamp();
        assert_eq!(cfg.ui_font, "system");
        assert_eq!(cfg.mono_font, "Cascadia Mono");

        cfg.ui_font = "Evil; background:url(x)".to_string();
        cfg.mono_font = "Bad<script>".to_string();
        cfg.clamp();
        assert_eq!(cfg.ui_font, "default");
        assert_eq!(cfg.mono_font, "default");

        cfg.ui_font = "a".repeat(120);
        cfg.mono_font = "Roboto\u{202E}Mono".to_string();
        cfg.clamp();
        assert_eq!(cfg.ui_font, "default");
        assert_eq!(cfg.mono_font, "RobotoMono");
    }

    #[test]
    fn test_accent_prefs_default_and_clamp() {
        let mut cfg: CaelCsvConfig = serde_json::from_str("{}").expect("deserialize empty config");
        assert_eq!(cfg.accent_light, "default");
        assert_eq!(cfg.accent_dark, "default");

        cfg.accent_light = "Emerald".to_string();
        cfg.accent_dark = "VIOLET".to_string();
        cfg.clamp();
        assert_eq!(cfg.accent_light, "emerald");
        assert_eq!(cfg.accent_dark, "violet");

        cfg.accent_light = "#abc".to_string();
        cfg.accent_dark = " #F5B83D ".to_string();
        cfg.clamp();
        assert_eq!(cfg.accent_light, "#aabbcc");
        assert_eq!(cfg.accent_dark, "#f5b83d");

        for hostile in [
            "</style><script>alert(1)</script>",
            "#ff0000; background:url(x)",
            "rgb(1,2,3)",
            "var(--bg)",
            "#12345\u{202E}",
            "not-a-color",
        ] {
            cfg.accent_light = hostile.to_string();
            cfg.accent_dark = hostile.to_string();
            cfg.clamp();
            assert_eq!(cfg.accent_light, "default", "hostile: {hostile:?}");
            assert_eq!(cfg.accent_dark, "default", "hostile: {hostile:?}");
        }
    }
}
