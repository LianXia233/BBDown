//! FluxDown official management API client (`/api/v1/*`).
//!
//! FluxDown ships a headless CLI/server build (`fluxdown-agent --server`) that
//! exposes the same Rust/Tokio engine as the desktop app. We deliberately use
//! the official REST management API instead of its aria2-compatible `/jsonrpc`
//! shim: task creation, progress and errors are first-class there, and we do
//! not have to emulate aria2 option names.
//!
//! Two deployment modes are supported:
//!
//! * **Attach** (`isolated = false`): talk to an already running FluxDown
//!   instance, or spawn one on the configured endpoint.
//! * **Isolated** (`isolated = true`): always run a private engine bound to an
//!   OS-assigned loopback port, with a freshly generated one-off token and a
//!   dedicated data directory. It never probes or attaches to the user's
//!   standalone FluxDown instance (default port 17800), so the two can run side
//!   by side without sharing queues, settings or credentials. This is what the
//!   desktop GUI uses for its built-in engine.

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

use crate::{progress_bar_with, validate_request, FetchRequest};

const DEFAULT_BASE: &str = "http://127.0.0.1:17800";
const DEFAULT_PORT: u16 = 17800;

#[derive(Debug, Clone)]
pub struct FluxDownOptions {
    /// Management API base, e.g. `http://127.0.0.1:17800`. Ignored in isolated
    /// mode, where the port is assigned at runtime.
    pub base: String,
    /// Access key. Falls back to `FLUXDOWN_TOKEN`. Ignored in isolated mode.
    pub token: Option<String>,
    /// Headless `fluxdown-agent` binary. `None` = look next to the executable
    /// and on `PATH`.
    pub bin: Option<PathBuf>,
    /// Data directory for the embedded server.
    pub data_dir: Option<PathBuf>,
    /// Spawn the embedded server automatically when needed.
    pub auto_start: bool,
    /// Run a private, fully isolated engine instance (see module docs).
    pub isolated: bool,
}

impl Default for FluxDownOptions {
    fn default() -> Self {
        Self {
            base: DEFAULT_BASE.into(),
            token: None,
            bin: None,
            data_dir: None,
            auto_start: true,
            isolated: false,
        }
    }
}

pub struct FluxDownClient {
    http: reqwest::Client,
    opts: FluxDownOptions,
    base: std::sync::Mutex<String>,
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
        let token = if opts.isolated {
            // Never reuse the user's token/environment for the private engine.
            None
        } else {
            opts.token
                .clone()
                .filter(|t| !t.trim().is_empty())
                .or_else(|| std::env::var("FLUXDOWN_TOKEN").ok())
                .filter(|t| !t.trim().is_empty())
        };
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .build()
            .context("构建 FluxDown 客户端失败")?;
        Ok(Self {
            http,
            opts,
            base: std::sync::Mutex::new(base),
            token: std::sync::Mutex::new(token),
            child: tokio::sync::Mutex::new(None),
        })
    }

    /// Current management API base (changes once the isolated engine starts).
    pub fn base_url(&self) -> String {
        self.base
            .lock()
            .map(|g| g.clone())
            .unwrap_or_else(|_| DEFAULT_BASE.to_string())
    }

    pub fn is_isolated(&self) -> bool {
        self.opts.isolated
    }

    /// Data directory used by the embedded engine.
    pub fn data_dir(&self) -> PathBuf {
        if let Some(d) = &self.opts.data_dir {
            return d.clone();
        }
        if self.opts.isolated {
            isolated_data_dir()
        } else {
            default_data_dir()
        }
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
        if self.opts.isolated && self.child.lock().await.is_none() {
            bail!("内置 FluxDown 引擎未启动");
        }
        let url = format!("{}/ping", self.base_url());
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

    /// Try the configured endpoint (attach mode) or start the private engine
    /// (isolated mode) and wait for readiness.
    pub async fn ensure_running(&self) -> Result<()> {
        if !self.opts.isolated && self.ping().await.is_ok() {
            return Ok(());
        }
        if !self.opts.auto_start {
            bail!("FluxDown 未运行: {}", self.base_url());
        }

        let mut guard = self.child.lock().await;
        if let Some(child) = guard.as_mut() {
            if let Ok(Some(_)) = child.try_wait() {
                *guard = None;
            }
        }
        if let Some(_child) = guard.as_ref() {
            // Already spawned: wait for it to become ready below.
        } else {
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

            let data_dir = self.data_dir();
            std::fs::create_dir_all(&data_dir)
                .with_context(|| format!("创建 FluxDown 数据目录失败: {}", data_dir.display()))?;

            // Isolated engines pick a fresh loopback port each time; retry on
            // the rare race where the probe port was taken before spawn.
            let attempts = if self.opts.isolated { 4 } else { 1 };
            let mut last_err: Option<anyhow::Error> = None;
            for attempt in 0..attempts {
                let port = if self.opts.isolated {
                    match free_loopback_port() {
                        Ok(p) => p,
                        Err(e) => {
                            last_err = Some(e);
                            continue;
                        }
                    }
                } else {
                    self.configured_port()?
                };
                let token = if self.opts.isolated || self.token().is_none() {
                    generate_token()
                } else {
                    self.token().unwrap_or_else(generate_token)
                };

                tracing::info!(
                    "启动{} FluxDown 下载器: {} (127.0.0.1:{port}, 数据目录 {})",
                    if self.opts.isolated {
                        "独立"
                    } else {
                        "内置"
                    },
                    bin.display(),
                    data_dir.display()
                );
                let mut cmd = Command::new(&bin);
                cmd.arg("--server")
                    .env("FLUXDOWN_BIND", format!("127.0.0.1:{port}"))
                    .env("FLUXDOWN_TOKEN", &token)
                    .env("FLUXDOWN_TOKEN_FORCE", "1")
                    .env("FLUXDOWN_DATA_DIR", &data_dir)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .kill_on_drop(true);
                #[cfg(windows)]
                {
                    // Do not flash a console window when launched from the GUI.
                    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
                    cmd.creation_flags(CREATE_NO_WINDOW);
                }
                let mut child = match cmd.spawn() {
                    Ok(c) => c,
                    Err(e) => {
                        last_err = Some(anyhow!(e).context(format!("启动 {} 失败", bin.display())));
                        continue;
                    }
                };

                // In isolated mode adopt the new endpoint and key before
                // probing, so ping() talks to this instance. The token is
                // only committed if the instance actually comes up.
                if self.opts.isolated {
                    if let Ok(mut base) = self.base.lock() {
                        *base = format!("http://127.0.0.1:{port}");
                    }
                    if let Ok(mut slot) = self.token.lock() {
                        *slot = Some(token.clone());
                    }
                }

                // Wait up to 10s for this specific process to answer.
                let mut ready = false;
                for _ in 0..100 {
                    if let Ok(Some(status)) = child.try_wait() {
                        last_err = Some(anyhow!("FluxDown 启动后立即退出: {status}"));
                        break;
                    }
                    if self.ping().await.is_ok() {
                        ready = true;
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                if ready {
                    if !self.opts.isolated {
                        // Non-isolated auto-start generates a key only when the
                        // caller did not supply one; adopt it for later calls.
                        if self.token().is_none() {
                            if let Ok(mut slot) = self.token.lock() {
                                *slot = Some(token);
                            }
                        }
                    }
                    *guard = Some(child);
                    tracing::info!(
                        "FluxDown 就绪 (尝试 {}/{attempts}): {}",
                        attempt + 1,
                        self.base_url()
                    );
                    return Ok(());
                }
                let _ = child.kill().await;
                if self.opts.isolated {
                    if let Ok(mut slot) = self.token.lock() {
                        *slot = None;
                    }
                }
            }
            return Err(last_err.unwrap_or_else(|| {
                anyhow!("FluxDown 启动超时（10s），请检查 --fluxdown-data-dir 与端口占用")
            }));
        }

        for _ in 0..100 {
            if self.ping().await.is_ok() {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        bail!("FluxDown 启动超时（10s），请检查 --fluxdown-data-dir 与端口占用")
    }

    fn configured_port(&self) -> Result<u16> {
        let base = self.base_url();
        let url =
            url::Url::parse(&base).with_context(|| format!("无效的 FluxDown 地址: {base}"))?;
        Ok(url.port().unwrap_or(DEFAULT_PORT))
    }

    /// Best-effort cancellation for a task we no longer wait for (e.g. before
    /// falling back to the native engine) so it does not keep writing the same
    /// destination file in the background.
    async fn cancel_task(&self, task_id: &str) {
        let url = format!("{}/api/v1/tasks/{task_id}", self.base_url());
        for method in [reqwest::Method::DELETE, reqwest::Method::POST] {
            let req = if method == reqwest::Method::POST {
                self.auth(self.http.post(format!("{url}/cancel")))
            } else {
                self.auth(self.http.delete(&url))
            };
            if let Ok(resp) = req.timeout(Duration::from_secs(2)).send().await {
                if resp.status().is_success() || resp.status().as_u16() == 404 {
                    break;
                }
            }
        }
        // Give the engine a brief moment to release the output file handle.
        tokio::time::sleep(Duration::from_millis(300)).await;
    }

    /// Create a task and block until it reaches a terminal state.
    pub async fn fetch(&self, req: &FetchRequest, label: &str) -> Result<()> {
        validate_request(req)?;
        self.ensure_running().await?;
        let base = self.base_url();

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
            .auth(self.http.post(format!("{base}/api/v1/tasks")))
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

        let bar = progress_bar_with(req.size, label, req.progress.is_some());
        let mut last_path = req.dest.clone();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(60 * 60 * 24);
        let mut poll_interval = Duration::from_millis(250);
        loop {
            if tokio::time::Instant::now() > deadline {
                self.cancel_task(&task_id).await;
                bail!("FluxDown 任务 {task_id} 超时");
            }
            let resp = match self
                .auth(self.http.get(format!("{base}/api/v1/tasks/{task_id}")))
                .send()
                .await
            {
                Ok(r) => r,
                Err(e) => {
                    // Transient poll failure: keep trying until the deadline.
                    tracing::debug!("查询 FluxDown 任务失败: {e}");
                    tokio::time::sleep(poll_interval).await;
                    poll_interval = (poll_interval * 2).min(Duration::from_secs(3));
                    continue;
                }
            };
            poll_interval = Duration::from_millis(250);
            if !resp.status().is_success() {
                self.cancel_task(&task_id).await;
                bail!("FluxDown 查询任务 {task_id} 返回 {}", resp.status());
            }
            let v: Value = match resp.json().await {
                Ok(v) => v,
                Err(e) => {
                    tracing::debug!("解析 FluxDown 任务失败: {e}");
                    tokio::time::sleep(poll_interval).await;
                    continue;
                }
            };
            let downloaded = v["downloadedBytes"].as_u64().unwrap_or(0);
            let total = v["totalBytes"].as_u64().unwrap_or(0);
            let total_opt = (total > 0).then_some(total).or(req.size);
            if total > 0 {
                bar.set_length(total);
            }
            bar.set_position(downloaded.min(bar.length().unwrap_or(u64::MAX)));
            if let Some(cb) = &req.progress {
                cb(downloaded, total_opt);
            }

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
                        move_file(&last_path, &req.dest).with_context(|| {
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
            tokio::time::sleep(poll_interval).await;
        }
    }

    pub async fn shutdown(&self) {
        let mut guard = self.child.lock().await;
        if let Some(mut child) = guard.take() {
            let _ = child.kill().await;
        }
    }
}

fn move_file(from: &Path, to: &Path) -> std::io::Result<()> {
    match std::fs::rename(from, to) {
        Ok(()) => Ok(()),
        Err(_) => {
            // Windows refuses to rename over an existing file.
            if to.exists() {
                let _ = std::fs::remove_file(to);
            }
            std::fs::rename(from, to).or_else(|_| {
                std::fs::copy(from, to)?;
                std::fs::remove_file(from)
            })
        }
    }
}

/// Ask the OS for a free loopback port for the private engine.
fn free_loopback_port() -> Result<u16> {
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0))
        .context("为内置 FluxDown 分配本地端口失败")?;
    Ok(listener.local_addr()?.port())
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
            .take(32)
            .map(char::from)
            .collect();
        if s.chars().any(|c| c.is_ascii_alphabetic()) && s.chars().any(|c| c.is_ascii_digit()) {
            return s;
        }
    }
    // Extremely unlikely fallback: still random, never a hard-coded secret.
    format!(
        "bb{:016x}{:016x}",
        rand::thread_rng().gen::<u64>(),
        rand::thread_rng().gen::<u64>()
    )
}

fn cache_base() -> PathBuf {
    if cfg!(windows) {
        if let Some(dir) = std::env::var_os("LOCALAPPDATA") {
            return PathBuf::from(dir).join("BBDown");
        }
    }
    if cfg!(target_os = "macos") {
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home)
                .join("Library")
                .join("Caches")
                .join("bbdown");
        }
    }
    if let Some(dir) = std::env::var_os("XDG_CACHE_HOME") {
        if !dir.is_empty() {
            return PathBuf::from(dir).join("bbdown");
        }
    }
    if let Some(home) = std::env::var_os("HOME") {
        return PathBuf::from(home).join(".cache").join("bbdown");
    }
    std::env::temp_dir().join("bbdown")
}

fn default_data_dir() -> PathBuf {
    cache_base().join("fluxdown")
}

/// Dedicated data directory for the GUI's private engine; intentionally
/// different from both `default_data_dir()` and FluxDown's own app data dir.
fn isolated_data_dir() -> PathBuf {
    cache_base().join("fluxdown-embedded")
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
            isolated: false,
        })
        .unwrap();

        let req = FetchRequest::new("https://example.com/a.bin", &dest)
            .with_header("Referer", "https://www.bilibili.com")
            .with_header("Cookie", "SESSDATA=x")
            .with_progress(|_, _| {});
        client.fetch(&req, "test").await.unwrap();
        let body: Value = serde_json::from_str(&rx.recv().unwrap()).unwrap();
        assert_eq!(body["url"], "https://example.com/a.bin");
        assert_eq!(body["fileName"], "out.bin");
        assert_eq!(body["referrer"], "https://www.bilibili.com");
        assert_eq!(body["cookies"], "SESSDATA=x");
        assert!(body["headers"].get("Cookie").is_none());
        assert!(body.get("userAgent").is_none());
    }

    #[test]
    fn isolated_defaults_differ_from_standalone() {
        assert_ne!(isolated_data_dir(), default_data_dir());
        let opts = FluxDownOptions {
            token: Some("user-token".into()),
            isolated: true,
            ..Default::default()
        };
        let client = FluxDownClient::new(opts).unwrap();
        assert!(client.is_isolated());
        // The user's token must never leak into the private engine.
        assert!(client.token().is_none());
        assert!(client.data_dir().ends_with("fluxdown-embedded"));
    }
}
