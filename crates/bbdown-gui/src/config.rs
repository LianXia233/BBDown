//! Persistent GUI settings (stored next to BBDown's data files).

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct GuiConfig {
    pub output_dir: String,
    pub cookie: String,
    pub ffmpeg_path: String,
    pub quality_idx: usize,
    pub encoding_idx: usize,
    pub audio_only: bool,
    pub download_danmaku: bool,
    pub skip_mux: bool,
    /// true = built-in FluxDown (private isolated instance), false = native.
    pub use_fluxdown: bool,
    pub concurrency: usize,
}

impl Default for GuiConfig {
    fn default() -> Self {
        Self {
            output_dir: default_output_dir().to_string_lossy().to_string(),
            cookie: String::new(),
            ffmpeg_path: String::new(),
            quality_idx: 0,
            encoding_idx: 0,
            audio_only: false,
            download_danmaku: false,
            skip_mux: false,
            use_fluxdown: true,
            concurrency: 8,
        }
    }
}

pub fn config_dir() -> PathBuf {
    if cfg!(windows) {
        if let Some(d) = std::env::var_os("LOCALAPPDATA") {
            return PathBuf::from(d).join("BBDown").join("gui");
        }
    }
    if cfg!(target_os = "macos") {
        if let Some(h) = std::env::var_os("HOME") {
            return PathBuf::from(h)
                .join("Library")
                .join("Application Support")
                .join("BBDown");
        }
    }
    if let Some(d) = std::env::var_os("XDG_CONFIG_HOME") {
        if !d.is_empty() {
            return PathBuf::from(d).join("bbdown");
        }
    }
    if let Some(h) = std::env::var_os("HOME") {
        return PathBuf::from(h).join(".config").join("bbdown");
    }
    std::env::temp_dir().join("bbdown-gui")
}

fn default_output_dir() -> PathBuf {
    if cfg!(windows) {
        if let Some(profile) = std::env::var_os("USERPROFILE") {
            return PathBuf::from(profile).join("Downloads").join("BBDown");
        }
    }
    if let Some(home) = std::env::var_os("HOME") {
        return PathBuf::from(home).join("Downloads").join("BBDown");
    }
    std::env::temp_dir().join("BBDown")
}

pub fn config_path() -> PathBuf {
    config_dir().join("config.json")
}

impl GuiConfig {
    pub fn load() -> Self {
        let mut cfg: Self = std::fs::read_to_string(config_path())
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        if cfg.output_dir.trim().is_empty() {
            cfg.output_dir = default_output_dir().to_string_lossy().to_string();
        }
        cfg.quality_idx %= QUALITY_PRESETS.len();
        cfg.encoding_idx %= ENCODING_PRESETS.len();
        cfg.concurrency = cfg.concurrency.clamp(1, 32);
        cfg
    }

    pub fn save(&self) {
        let dir = config_dir();
        let _ = std::fs::create_dir_all(&dir);
        if let Ok(text) = serde_json::to_string_pretty(self) {
            let _ = std::fs::write(config_path(), text);
        }
    }
}

/// Quality priority presets (comma separated, fed to `JobConfig::dfn_priority`).
pub const QUALITY_PRESETS: &[(&str, &str)] = &[
    ("1080P 高码率 · 自动", "1080P 高码率,1080P 高清,720P 高清"),
    ("4K 超清", "4K 超清,1080P 高码率,1080P 高清"),
    ("8K 超高清", "8K 超高清,4K 超清,1080P 高码率"),
    ("1080P 高清", "1080P 高清,720P 高清"),
    ("480P 省流", "480P 清晰,360P 流畅"),
];

/// Codec priority presets.
pub const ENCODING_PRESETS: &[(&str, &str)] = &[
    ("HEVC 优先", "hevc,av1,avc"),
    ("兼容优先 AVC", "avc,hevc,av1"),
    ("AV1 优先", "av1,hevc,avc"),
    ("仅 HEVC", "hevc"),
    ("仅 AVC", "avc"),
];
