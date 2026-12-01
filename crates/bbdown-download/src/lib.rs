//! Download engine: native multi-range transfer, aria2 JSON-RPC, or FluxDown's
//! official management API.

use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use indicatif::{ProgressBar, ProgressStyle};

pub mod aria2;
pub mod fluxdown;
pub mod native;

pub use aria2::{Aria2Client, Aria2Options, AuthStyle};
pub use fluxdown::{FluxDownClient, FluxDownOptions};
pub use native::NativeDownloader;

/// A single stream to fetch.
#[derive(Debug, Clone)]
pub struct FetchRequest {
    pub url: String,
    pub dest: PathBuf,
    /// Extra headers required by the CDN (`Referer`, `Cookie`, ...).
    pub headers: Vec<(String, String)>,
    /// Known size in bytes, when the API reported it.
    pub size: Option<u64>,
    /// Rewrite `https:` to `http:` for flaky CDNs (upstream default).
    pub force_http: bool,
}

impl FetchRequest {
    pub fn new(url: impl Into<String>, dest: impl Into<PathBuf>) -> Self {
        Self {
            url: url.into(),
            dest: dest.into(),
            headers: Vec::new(),
            size: None,
            force_http: false,
        }
    }

    pub fn with_header(mut self, k: impl Into<String>, v: impl Into<String>) -> Self {
        self.headers.push((k.into(), v.into()));
        self
    }

    pub fn effective_url(&self) -> String {
        if self.force_http
            && self.url.starts_with("https:")
            && !self.url.contains(".mcdn.bilivideo.cn:")
        {
            self.url.replacen("https:", "http:", 1)
        } else {
            self.url.clone()
        }
    }
}

#[derive(Debug, Clone)]
pub struct DownloadOptions {
    pub concurrency: usize,
    pub chunk_size: u64,
    pub retries: u32,
}

impl Default for DownloadOptions {
    fn default() -> Self {
        Self {
            concurrency: 8,
            chunk_size: 16 * 1024 * 1024,
            retries: 3,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backend {
    Native,
    Aria2,
    FluxDown,
    Auto,
}

pub struct Downloader {
    native: NativeDownloader,
    aria2: Option<Aria2Client>,
    fluxdown: Option<FluxDownClient>,
    backend: Backend,
}

impl Downloader {
    pub fn new(
        options: DownloadOptions,
        backend: Backend,
        aria2: Option<Aria2Options>,
        fluxdown: Option<FluxDownOptions>,
    ) -> Result<Self> {
        Ok(Self {
            native: NativeDownloader::new(options)?,
            aria2: aria2.map(Aria2Client::new).transpose()?,
            fluxdown: fluxdown.map(FluxDownClient::new).transpose()?,
            backend,
        })
    }

    /// Which backend will actually be used, resolving `Auto`.
    pub async fn resolve_backend(&self) -> Backend {
        match self.backend {
            Backend::Auto => {
                if let Some(f) = &self.fluxdown {
                    if f.ensure_running().await.is_ok() {
                        return Backend::FluxDown;
                    }
                }
                if let Some(a) = &self.aria2 {
                    if a.ping().await.is_ok() {
                        return Backend::Aria2;
                    }
                }
                Backend::Native
            }
            other => other,
        }
    }

    pub async fn shutdown(&self) {
        if let Some(f) = &self.fluxdown {
            f.shutdown().await;
        }
    }

    pub async fn fetch(&self, req: &FetchRequest, label: &str) -> Result<()> {
        prepare_dest(&req.dest)?;
        let backend = self.resolve_backend().await;
        match backend {
            Backend::FluxDown => {
                let client = self.fluxdown.as_ref().context("FluxDown 未配置")?;
                if let Err(e) = client.fetch(req, label).await {
                    tracing::warn!("FluxDown 下载失败，回退到原生引擎: {e}");
                    return self.native.fetch(req, label).await;
                }
                Ok(())
            }
            Backend::Aria2 => {
                let client = self.aria2.as_ref().context("aria2 未配置")?;
                client.fetch(req, label).await
            }
            _ => self.native.fetch(req, label).await,
        }
    }
}

pub fn prepare_dest(dest: &Path) -> Result<()> {
    if let Some(parent) = dest.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("创建目录失败: {}", parent.display()))?;
        }
    }
    Ok(())
}

pub fn progress_bar(total: Option<u64>, label: &str) -> ProgressBar {
    let bar = match total {
        Some(n) if n > 0 => ProgressBar::new(n),
        _ => ProgressBar::new_spinner(),
    };
    let template = if total.is_some() {
        "{spinner:.green} {msg} [{bar:40.cyan/blue}] {bytes}/{total_bytes} ({bytes_per_sec}, {eta})"
    } else {
        "{spinner:.green} {msg} {bytes} ({bytes_per_sec})"
    };
    bar.set_style(
        ProgressStyle::with_template(template)
            .unwrap_or_else(|_| ProgressStyle::with_template("{msg} {bytes}").unwrap())
            .progress_chars("=>-"),
    );
    bar.set_message(label.to_string());
    bar
}

pub fn human_size(n: u64) -> String {
    bbdown_core::util::format_file_size(n as f64)
}

/// Guard against obviously broken inputs before touching the network.
pub fn validate_request(req: &FetchRequest) -> Result<()> {
    if req.url.is_empty() {
        bail!("下载地址为空");
    }
    if !(req.url.starts_with("http://") || req.url.starts_with("https://")) {
        bail!("仅支持 HTTP(S) 下载地址: {}", req.url);
    }
    Ok(())
}
