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
    /// true = built-in FluxDown, false = native (unless `use_aria2`).
    pub use_fluxdown: bool,
    /// true = aria2 RPC (takes precedence over `use_fluxdown`).
    pub use_aria2: bool,
    pub concurrency: usize,
    /// Chunk cap in MiB for the native engine.
    pub chunk_size_mib: u64,

    // ---- Advanced: downloader ----
    /// Optional explicit path to `fluxdown-agent` / `fluxdown-agent.exe`.
    pub fluxdown_bin: String,
    /// Optional data directory override (empty = isolated default dir).
    pub fluxdown_data_dir: String,
    /// Never attach to a user-run FluxDown; start a private instance.
    pub fluxdown_isolated: bool,
    /// Start FluxDown automatically when using it.
    pub fluxdown_autostart: bool,
    /// URL / token of an existing FluxDown (only used when not isolated).
    pub fluxdown_url: String,
    pub fluxdown_token: String,
    pub aria2_url: String,
    pub aria2_token: String,

    // ---- Advanced: engine / pipeline ----
    /// 0 = Web, 1 = TV, 2 = APP gRPC, 3 = INTL.
    pub api_idx: usize,
    pub area: String,
    pub language: String,
    pub delay_per_page: u64,
    pub file_pattern: String,
    pub multi_file_pattern: String,
    pub video_only: bool,
    pub skip_subtitle: bool,
    pub skip_cover: bool,
    pub simply_mux: bool,
    pub keep_ai: bool,
    pub save_archives: bool,

    /// Whether the "高级设置" panel is expanded.
    pub advanced_open: bool,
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
            use_aria2: false,
            concurrency: 8,
            chunk_size_mib: 16,
            fluxdown_bin: String::new(),
            fluxdown_data_dir: String::new(),
            fluxdown_isolated: true,
            fluxdown_autostart: true,
            fluxdown_url: String::new(),
            fluxdown_token: String::new(),
            aria2_url: String::new(),
            aria2_token: String::new(),
            api_idx: 0,
            area: String::new(),
            language: String::new(),
            delay_per_page: 0,
            file_pattern: String::new(),
            multi_file_pattern: String::new(),
            video_only: false,
            skip_subtitle: false,
            skip_cover: false,
            simply_mux: false,
            keep_ai: false,
            save_archives: false,
            advanced_open: false,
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
        cfg.normalize();
        cfg
    }

    /// Clamp values that could be corrupted or hand-edited in `config.json`.
    pub fn normalize(&mut self) {
        self.quality_idx %= QUALITY_PRESETS.len();
        self.encoding_idx %= ENCODING_PRESETS.len();
        self.concurrency = self.concurrency.clamp(1, 32);
        self.chunk_size_mib = self.chunk_size_mib.clamp(1, 1024);
        self.delay_per_page = self.delay_per_page.min(600);
        self.api_idx %= API_PRESETS.len();
    }

    pub fn save(&self) {
        let dir = config_dir();
        let _ = std::fs::create_dir_all(&dir);
        if let Ok(text) = serde_json::to_string_pretty(self) {
            let _ = std::fs::write(config_path(), text);
        }
    }

    /// Canonical backend id: `"fluxdown"`, `"aria2"` or `"native"`.
    pub fn backend(&self) -> &'static str {
        if self.use_aria2 {
            "aria2"
        } else if self.use_fluxdown {
            "fluxdown"
        } else {
            "native"
        }
    }

    pub fn backend_label(&self) -> &'static str {
        match self.backend() {
            "aria2" => "aria2 RPC",
            "native" => "原生下载",
            _ if self.fluxdown_isolated => "FluxDown · 独立实例",
            _ => "FluxDown · 外部实例",
        }
    }

    pub fn api_label(&self) -> &'static str {
        API_PRESETS[self.api_idx % API_PRESETS.len()].0
    }
}

/// Download backend choices (cycled by the GUI chip).
pub const BACKEND_PRESETS: &[(&str, &str)] = &[
    ("FluxDown（独立实例）", "fluxdown"),
    ("原生分片引擎", "native"),
    ("aria2 RPC", "aria2"),
];

/// API interface choices for `api_idx`.
pub const API_PRESETS: &[(&str, &str)] = &[
    ("Web（默认）", "web"),
    ("TV", "tv"),
    ("APP gRPC", "app"),
    ("国际版 INTL", "intl"),
];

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
