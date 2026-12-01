//! FluxDown official management API client (`/api/v1/*`).
//!
//! FluxDown ships a headless CLI/server build (`fluxdown-agent --server`) that
//! exposes the same Rust/Tokio engine as the desktop app. We deliberately use
//! the official REST management API instead of its aria2-compatible `/jsonrpc`
//! shim: task creation, progress and errors are first-class there, and we do
//! not have to emulate aria2 option names.
//!
//! The client can either talk to an already running FluxDown instance, or
//! spawn the bundled headless binary itself. The spawned process is bound to
//! loopback with a freshly generated access key, so no credentials are ever
//! written to a config file or exposed on the command line.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use rand::distributions::Alphanumeric;
use rand::Rng;
use reqwest::header::CONTENT_TYPE;
use serde_json::{json, Value};
use tokio::process::{Child, Command};

use crate::{progress_bar, validate_request, FetchRequest};

const DEFAULT_BASE: &str = "http://127.0.0.1:17800";
const DEFAULT_PORT: u16 = 17800;

#[derive(Debug, Clone)]
pub struct FluxDownOptions {
    /// Management API base, e.g. `http://127.0.0.1:17800`.
    pub base: String,
    /// Access key. Falls back to `FLUXDOWN_TOKEN`.
    pub token: Option<String>,
    /// Headless `fluxdown-agent` binary. `None` = only use an existing server.
    pub bin: Option<PathBuf>,
    /// Data directory for the embedded server.
    pub data_dir: Option<PathBuf>,
    /// Spawn the embedded server automatically when `bin` is set and the
    /// configured endpoint is not answering.
    pub auto_start: bool,
}

impl Default for FluxDownOptions {
    fn default() -> Self {
        Self {
            base: DEFAULT_BASE.into(),
            token: None,
            bin: None,
            data_dir: None,
            auto_start: true,
        }
    }
}

pub struct FluxDownClient {
    http: reqwest::Client,
    opts: FluxDownOptions,
    base: String,
    token: std::sync::Mutex<Option<String>>,
    child: tokio::sync::Mutex<Option<Child>>,
}

impl FluxDownClient {
    pub fn new(opts: FluxDownOptions) -> Result<Self> {
        let mut base = opts.base.trim().trim_end_matches('/').to_string();
        if base.is_empty() {
            base = DEFAULT_BASE.into();
        }
        // Tolerate the old aria2 endpoint spelling.
        if let Some(stripped) = base.strip_suffix("/jsonrpc") {
            base = stripped.trim_end_matches('/').to_string();
        }
        let token = opts
            .token
            .clone()
            .filter(|t| !t.trim().is_empty())
            .or_else(|| std::env::var("FLUXDOWN_TOKEN").ok())
            .filter(|t| !t.trim().is_empty());
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .build()
            .context("构建 FluxDown 客户端失败")?;
        Ok(Self {
            http,
            opts,
            base,
            token: std::sync::Mutex::new(token),
            child: tokio::sync::Mutex::new(None),
        })
    }

    fn token(&self) -> Option<String> {
        self.token.lock().ok().and_then(|g| g.clone())
    }

    fn auth(&self, rb: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        match self.token() {
            Some(t) => rb.bearer_auth(t),
            None => rb,
        }
    }

    /// `/ping` is unauthenticated by design and answers as soon as the HTTP
    /// control plane is up (before the engine finishes warming up).
    pub async fn ping(&self) -> Result<()> {
        let url = format!("{}/ping", self.base);
        let resp = self
            .http
            .get(&url)
            .timeout(Duration::from_secs(2))
            .send()
            .await
            .with_context(|| format!("无法连接 FluxDown: {url}"))?;
        if !resp.status().is_success() {
            bail!("FluxDown /ping 返回 {}", resp.status());
        }
        Ok(())
    }

    /// Try the configured endpoint; if it is down and a headless binary is
    /// available, start one and wait for readiness.
    pub async fn ensure_running(&self) -> Result<()> {
        if self.ping().await.is_ok() {
            return Ok(());
        }
        if !self.opts.auto_start {
            bail!("FluxDown 未运行: {}", self.base);
        }

        let mut guard = self.child.lock().await;
        if let Some(child) = guard.as_mut() {
            if let Ok(Some(_)) = child.try_wait() {
                *guard = None;
            }
        }
        if guard.is_none() {
            let bin = self
                .opts
                .bin
                .clone()
                .or_else(|| std::env::var_os("FLUXDOWN_BIN").map(PathBuf::from))
                .or_else(|| find_binary("fluxdown-agent"));
            let Some(bin) = bin else {
                bail!(
                    "FluxDown 未运行，且找不到 fluxdown-agent。可先启动 FluxDown，\
                     或用 --fluxdown-bin 指定 CLI/无头版本的可执行文件"
                );
            };

            let port = self.port()?;
            let token = self.token().unwrap_or_else(generate_token);
            let data_dir = self.opts.data_dir.clone().unwrap_or_else(default_data_dir);
            std::fs::create_dir_all(&data_dir)
                .with_context(|| format!("创建 FluxDown 数据目录失败: {}", data_dir.display()))?;

            tracing::info!(
                "启动内置 FluxDown 下载器: {} (127.0.0.1:{port})",
                bin.display()
            );
            let child = Command::new(&bin)
                .arg("--server")
                .env("FLUXDOWN_BIND", format!("127.0.0.1:{port}"))
                .env("FLUXDOWN_TOKEN", &token)
                .env("FLUXDOWN_TOKEN_FORCE", "1")
                .env("FLUXDOWN_DATA_DIR", &data_dir)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .kill_on_drop(true)
                .spawn()
                .with_context(|| format!("启动 {} 失败", bin.display()))?;

            // Adopt the generated key for every later request. An externally
            // supplied token is left untouched.
            if self.token().is_none() {
                if let Ok(mut slot) = self.token.lock() {
                    *slot = Some(token);
                }
            }
            *guard = Some(child);
        }

        for _ in 0..40 {
            tokio::time::sleep(Duration::from_millis(250)).await;
            if self.ping().await.is_ok() {
                return Ok(());
            }
        }
        bail!("FluxDown 启动超时（10s），请检查 --fluxdown-data-dir 与端口占用")
    }

    fn port(&self) -> Result<u16> {
        let url = url::Url::parse(&self.base)
            .with_context(|| format!("无效的 FluxDown 地址: {}", self.base))?;
        Ok(url.port().unwrap_or(DEFAULT_PORT))
    }

    /// Create a task and block until it reaches a terminal state.
    pub async fn fetch(&self, req: &FetchRequest, label: &str) -> Result<()> {
        validate_request(req)?;
        self.ensure_running().await?;

        let name = req
            .dest
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or_else(|| anyhow!("目标文件名无效: {}", req.dest.display()))?;
        let save_dir = req
            .dest
            .parent()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();

        let mut headers = BTreeMap::new();
        for (k, v) in &req.headers {
            headers.insert(k.clone(), v.clone());
        }
        let user_agent = headers.remove("User-Agent");
        let referrer = headers.remove("Referer");
        let cookies = headers.remove("Cookie");
        let mut body = json!({
            "url": req.effective_url(),
            "fileName": name,
            "saveDir": save_dir,
            "headers": headers,
            "segments": 0,
        });
        if let Some(obj) = body.as_object_mut() {
            if let Some(ua) = user_agent {
                obj.insert("userAgent".into(), Value::String(ua));
            }
            if let Some(referrer) = referrer {
                obj.insert("referrer".into(), Value::String(referrer));
            }
            if let Some(cookies) = cookies {
                obj.insert("cookies".into(), Value::String(cookies));
            }
        }

        let resp = self
            .auth(self.http.post(format!("{}/api/v1/tasks", self.base)))
            .header(CONTENT_TYPE, "application/json")
            .json(&body)
            .send()
            .await
            .context("提交 FluxDown 任务失败")?;
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            bail!("FluxDown 拒绝任务({status}): {}", truncate(&text, 300));
        }
        let task_id = serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|v| v.get("taskId").and_then(Value::as_str).map(str::to_string))
            .ok_or_else(|| anyhow!("FluxDown 响应缺少 taskId: {}", truncate(&text, 300)))?;

        let bar = progress_bar(req.size, label);
        let mut last_path = req.dest.clone();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(60 * 60 * 24);
        loop {
            if tokio::time::Instant::now() > deadline {
                bail!("FluxDown 任务 {task_id} 超时");
            }
            let resp = self
                .auth(
                    self.http
                        .get(format!("{}/api/v1/tasks/{task_id}", self.base)),
                )
                .send()
                .await
                .context("查询 FluxDown 任务失败")?;
            if !resp.status().is_success() {
                bail!("FluxDown 查询任务 {task_id} 返回 {}", resp.status());
            }
            let v: Value = resp.json().await.context("解析 FluxDown 任务失败")?;
            let downloaded = v["downloadedBytes"].as_u64().unwrap_or(0);
            let total = v["totalBytes"].as_u64().unwrap_or(0);
            if total > 0 {
                bar.set_length(total);
            }
            bar.set_position(downloaded.min(bar.length().unwrap_or(u64::MAX)));

            if let (Some(dir), Some(file)) = (v["saveDir"].as_str(), v["fileName"].as_str()) {
                if !dir.is_empty() && !file.is_empty() {
                    last_path = Path::new(dir).join(file);
                }
            }

            match v["status"].as_i64().unwrap_or(0) {
                3 => {
                    bar.finish_and_clear();
                    if v["fileMissing"].as_bool().unwrap_or(false) {
                        bail!("FluxDown 报告文件丢失: {}", last_path.display());
                    }
                    if !last_path.exists() {
                        bail!("FluxDown 完成但文件不存在: {}", last_path.display());
                    }
                    if last_path != req.dest {
                        if let Some(parent) = req.dest.parent() {
                            std::fs::create_dir_all(parent).ok();
                        }
                        std::fs::rename(&last_path, &req.dest).with_context(|| {
                            format!(
                                "移动 FluxDown 产物失败: {} -> {}",
                                last_path.display(),
                                req.dest.display()
                            )
                        })?;
                    }
                    return Ok(());
                }
                4 => {
                    bar.finish_and_clear();
                    let msg = v["errorMessage"].as_str().unwrap_or("未知错误");
                    bail!("FluxDown 下载失败: {msg}");
                }
                2 => {
                    bar.finish_and_clear();
                    bail!("FluxDown 任务被暂停: {task_id}");
                }
                _ => {}
            }
            tokio::time::sleep(Duration::from_millis(400)).await;
        }
    }

    pub async fn shutdown(&self) {
        let mut guard = self.child.lock().await;
        if let Some(mut child) = guard.take() {
            let _ = child.kill().await;
        }
    }
}

fn truncate(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        format!("{}…", s.chars().take(n).collect::<String>())
    }
}

fn generate_token() -> String {
    for _ in 0..8 {
        let s: String = rand::thread_rng()
            .sample_iter(&Alphanumeric)
            .take(24)
            .map(char::from)
            .collect();
        if s.chars().any(|c| c.is_ascii_alphabetic()) && s.chars().any(|c| c.is_ascii_digit()) {
            return s;
        }
    }
    "bbdownFlux2026token".into()
}

fn default_data_dir() -> PathBuf {
    let base = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))
        .unwrap_or_else(std::env::temp_dir);
    base.join("bbdown").join("fluxdown")
}

fn find_binary(name: &str) -> Option<PathBuf> {
    let exe = if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    };
    if let Ok(current) = std::env::current_exe() {
        if let Some(dir) = current.parent() {
            let candidate = dir.join(&exe);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(&exe))
        .find(|p| p.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::mpsc;

    fn serve_once(listener: TcpListener, body_tx: mpsc::Sender<String>) {
        std::thread::spawn(move || {
            for _ in 0..3 {
                let Ok((mut stream, _)) = listener.accept() else {
                    return;
                };
                let mut buf = Vec::new();
                let mut tmp = [0u8; 1024];
                loop {
                    let n = stream.read(&mut tmp).unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                    if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                        break;
                    }
                }
                let head = String::from_utf8_lossy(&buf).to_string();
                let len = head
                    .lines()
                    .find_map(|l| {
                        let (k, v) = l.split_once(':')?;
                        k.eq_ignore_ascii_case("content-length")
                            .then(|| v.trim().parse::<usize>().ok())
                            .flatten()
                    })
                    .unwrap_or(0);
                let body_start = head.find("\r\n\r\n").map(|i| i + 4).unwrap_or(0);
                let mut body_len = buf.len().saturating_sub(body_start);
                while body_len < len {
                    let n = stream.read(&mut tmp).unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                    body_len += n;
                }
                let body = String::from_utf8_lossy(&buf[body_start.min(buf.len())..]).to_string();
                let first = head.lines().next().unwrap_or("");
                let (status, payload) = if first.contains("/ping") {
                    ("200 OK", "pong".to_string())
                } else if first.starts_with("POST /api/v1/tasks") {
                    let _ = body_tx.send(body);
                    ("200 OK", r#"{"taskId":"t1"}"#.to_string())
                } else if first.contains("/api/v1/tasks/t1") {
                    ("200 OK", r#"{"taskId":"t1","url":"","fileName":"out.bin","saveDir":"","status":3,"downloadedBytes":3,"totalBytes":3,"createdAt":"0"}"#.to_string())
                } else {
                    ("404 Not Found", String::new())
                };
                let resp = format!(
                    "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{payload}",
                    payload.len()
                );
                let _ = stream.write_all(resp.as_bytes());
            }
        });
    }

    #[tokio::test]
    async fn rest_task_roundtrip() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (tx, rx) = mpsc::channel();
        serve_once(listener, tx);

        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("out.bin");
        std::fs::write(&dest, b"abc").unwrap();
        let client = FluxDownClient::new(FluxDownOptions {
            base: format!("http://127.0.0.1:{port}"),
            token: Some("token123".into()),
            bin: None,
            data_dir: None,
            auto_start: false,
        })
        .unwrap();

        let req = FetchRequest::new("https://example.com/a.bin", &dest)
            .with_header("Referer", "https://www.bilibili.com")
            .with_header("Cookie", "SESSDATA=x");
        client.fetch(&req, "test").await.unwrap();
        let body: Value = serde_json::from_str(&rx.recv().unwrap()).unwrap();
        assert_eq!(body["url"], "https://example.com/a.bin");
        assert_eq!(body["fileName"], "out.bin");
        assert_eq!(body["referrer"], "https://www.bilibili.com");
        assert_eq!(body["cookies"], "SESSDATA=x");
        assert!(body["headers"].get("Cookie").is_none());
        assert!(body.get("userAgent").is_none());
    }
}
