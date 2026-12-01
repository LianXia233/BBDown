//! aria2 JSON-RPC client, reused for FluxDown's aria2-compatible endpoint.
//!
//! FluxDown (`https://github.com/zerx-lab/FluxDown`) exposes `/jsonrpc` on its
//! local API port and ships a Rust/Tokio engine with adaptive segmentation,
//! slow-segment rescue, resume and multi-protocol support. Using its HTTP RPC
//! instead of linking the engine keeps this crate MIT-licensed while still
//! delegating the heavy lifting to FluxDown (AGPL-3.0).

use std::path::Path;
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use reqwest::header::{AUTHORIZATION, CONTENT_TYPE};
use serde_json::{json, Value};

use crate::{progress_bar, validate_request, FetchRequest};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthStyle {
    /// aria2 classic: secret is passed as the first RPC parameter as `token:xxx`.
    TokenParam,
    /// FluxDown / modern HTTP APIs: `Authorization: Bearer <token>`.
    Bearer,
}

#[derive(Debug, Clone)]
pub struct Aria2Options {
    pub endpoint: String,
    pub secret: Option<String>,
    pub auth: AuthStyle,
}

impl Aria2Options {
    pub fn aria2(endpoint: impl Into<String>, secret: Option<String>) -> Self {
        Self {
            endpoint: endpoint.into(),
            secret,
            auth: AuthStyle::TokenParam,
        }
    }

    /// FluxDown defaults: `http://127.0.0.1:17800/jsonrpc`.
    pub fn fluxdown(endpoint: Option<String>, token: Option<String>) -> Self {
        Self {
            endpoint: endpoint.unwrap_or_else(|| "http://127.0.0.1:17800/jsonrpc".into()),
            secret: token,
            auth: AuthStyle::Bearer,
        }
    }
}

pub struct Aria2Client {
    http: reqwest::Client,
    opts: Aria2Options,
    next_id: std::sync::atomic::AtomicU64,
}

impl Aria2Client {
    pub fn new(opts: Aria2Options) -> Result<Self> {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .build()
            .context("构建 RPC 客户端失败")?;
        Ok(Self {
            http,
            opts,
            next_id: std::sync::atomic::AtomicU64::new(1),
        })
    }

    async fn rpc(&self, method: &str, params: Vec<Value>) -> Result<Value> {
        let mut params = params;
        if let Some(secret) = &self.opts.secret {
            if self.opts.auth == AuthStyle::TokenParam {
                params.insert(0, Value::String(format!("token:{secret}")));
            }
        }
        let id = self
            .next_id
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let body = json!({
            "jsonrpc": "2.0",
            "id": id.to_string(),
            "method": method,
            "params": params,
        });

        let mut rb = self
            .http
            .post(&self.opts.endpoint)
            .header(CONTENT_TYPE, "application/json")
            .json(&body);
        if self.opts.auth == AuthStyle::Bearer {
            if let Some(secret) = &self.opts.secret {
                rb = rb.header(AUTHORIZATION, format!("Bearer {secret}"));
            }
        }
        let resp = rb
            .send()
            .await
            .with_context(|| format!("连接下载器失败: {}", self.opts.endpoint))?;
        let status = resp.status();
        let text = resp.text().await?;
        if !status.is_success() {
            bail!("下载器返回 HTTP {status}: {}", truncate(&text, 200));
        }
        let v: Value = serde_json::from_str(&text)
            .with_context(|| format!("解析 RPC 响应失败: {}", truncate(&text, 200)))?;
        if let Some(err) = v.get("error") {
            bail!(
                "RPC 错误: {}",
                err.get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown")
            );
        }
        Ok(v.get("result").cloned().unwrap_or(Value::Null))
    }

    /// Cheap health check used by `--downloader auto`.
    pub async fn ping(&self) -> Result<()> {
        let v = self.rpc("aria2.getVersion", vec![]).await?;
        if v.get("version").is_some() {
            Ok(())
        } else {
            bail!("目标不是 aria2 兼容服务")
        }
    }

    async fn add_uri(&self, req: &FetchRequest) -> Result<String> {
        let parent = req
            .dest
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| std::path::PathBuf::from("."));
        std::fs::create_dir_all(&parent).ok();
        let out = req
            .dest
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .ok_or_else(|| anyhow!("非法目标路径: {}", req.dest.display()))?;
        let headers: Vec<Value> = req
            .headers
            .iter()
            .map(|(k, v)| Value::String(format!("{k}: {v}")))
            .collect();

        let options = json!({
            "dir": parent.to_string_lossy(),
            "out": out,
            "header": headers,
            "split": "16",
            "max-connection-per-server": "16",
            "min-split-size": "5M",
            "continue": "true",
            "auto-file-renaming": "false",
            "allow-overwrite": "true",
            "console-log-level": "warn",
        });
        let result = self
            .rpc("aria2.addUri", vec![json!([req.effective_url()]), options])
            .await?;
        result
            .as_str()
            .map(str::to_string)
            .ok_or_else(|| anyhow!("下载器没有返回 GID"))
    }

    async fn tell(&self, gid: &str) -> Result<Value> {
        let keys = json!([
            "gid",
            "status",
            "completedLength",
            "totalLength",
            "downloadSpeed",
            "errorMessage",
            "files"
        ]);
        self.rpc("aria2.tellStatus", vec![json!(gid), keys]).await
    }

    /// Add the URI and block until it finishes or fails.
    pub async fn fetch(&self, req: &FetchRequest, label: &str) -> Result<()> {
        validate_request(req)?;
        let gid = self.add_uri(req).await?;
        tracing::debug!("RPC 任务已创建: {gid} ({})", req.dest.display());

        let bar = progress_bar(req.size, label);
        let mut last_printed = 0u64;
        loop {
            tokio::time::sleep(Duration::from_millis(500)).await;
            let v = self.tell(&gid).await?;
            let completed: u64 = v["completedLength"]
                .as_str()
                .and_then(|s| s.parse().ok())
                .or_else(|| v["completedLength"].as_u64())
                .unwrap_or(0);
            let total: u64 = v["totalLength"]
                .as_str()
                .and_then(|s| s.parse().ok())
                .or_else(|| v["totalLength"].as_u64())
                .unwrap_or(0);
            if total > 0 {
                if bar.length().is_none() {
                    bar.set_length(total);
                }
                bar.set_position(completed);
            } else {
                bar.set_position(completed);
            }
            if completed > last_printed {
                last_printed = completed;
            }

            match v["status"].as_str().unwrap_or("") {
                "complete" => {
                    bar.finish_with_message(format!("{label} 完成"));
                    return self.finalize(&gid, req).await;
                }
                "error" => {
                    bar.abandon_with_message(format!("{label} 失败"));
                    bail!(
                        "下载器错误: {}",
                        v["errorMessage"].as_str().unwrap_or("unknown")
                    );
                }
                "removed" => bail!("下载任务已被移除"),
                _ => continue,
            }
        }
    }

    async fn finalize(&self, gid: &str, req: &FetchRequest) -> Result<()> {
        let v = self.tell(gid).await?;
        let path_str = v
            .pointer("/files/0/path")
            .and_then(Value::as_str)
            .filter(|p| !p.is_empty())
            .ok_or_else(|| anyhow!("下载器未报告文件路径"))?
            .to_string();
        let path = Path::new(&path_str);
        if path == req.dest {
            return Ok(());
        }
        if !path.exists() {
            bail!("下载器报告完成但文件不存在: {}", path.display());
        }
        if req.dest.exists() {
            std::fs::remove_file(&req.dest).ok();
        }
        std::fs::rename(path, &req.dest)
            .or_else(|_| std::fs::copy(path, &req.dest).map(|_| ()))
            .with_context(|| format!("移动下载结果失败: {}", req.dest.display()))?;
        Ok(())
    }
}

fn truncate(text: &str, max: usize) -> String {
    if text.len() <= max {
        text.to_string()
    } else {
        format!("{}…", &text[..max])
    }
}
