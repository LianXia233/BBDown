//! `bbdown serve` — HTTP task service, mirroring the C# `/add-task` API but
//! with the security holes fixed: loopback by default, mandatory bearer token,
//! and path traversal rejected before a child process is spawned.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Mutex;

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TaskRequest {
    pub url: String,
    #[serde(alias = "Cookie")]
    pub cookie: String,
    #[serde(alias = "AccessToken")]
    pub access_token: String,
    pub select_page: String,
    pub file_pattern: String,
    pub multi_file_pattern: String,
    pub work_dir: String,
    pub dfn_priority: String,
    pub encoding_priority: String,
    pub use_tv_api: bool,
    pub use_app_api: bool,
    pub use_intl_api: bool,
    pub only_show_info: bool,
    pub audio_only: bool,
    pub video_only: bool,
    pub skip_mux: bool,
    pub skip_subtitle: bool,
    pub skip_cover: bool,
    pub download_danmaku: bool,
    pub simply_mux: bool,
    pub interactive: bool,
    pub show_all: bool,
    pub hide_streams: bool,
    pub language: String,
    pub area: String,
    pub host: String,
    pub ep_host: String,
    pub tv_host: String,
    pub ffmpeg_path: String,
    pub concurrency: Option<usize>,
    pub delay_per_page: Option<u64>,
    pub save_archives_to_file: bool,
    pub callback_web_hook: String,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskInfo {
    pub id: String,
    pub url: String,
    pub title: String,
    pub status: String,
    pub successful: bool,
    pub created_at: i64,
    pub save_paths: Vec<String>,
}

struct State {
    token: String,
    tasks: Mutex<Vec<TaskInfo>>,
    next_id: AtomicU64,
    callback: Mutex<BTreeMap<String, String>>,
}

pub async fn run(listen: &str) -> Result<()> {
    let addr = parse_listen(listen)?;
    let token = std::env::var("BBDOWN_API_TOKEN")
        .ok()
        .filter(|t| !t.trim().is_empty())
        .unwrap_or_else(generate_token);
    let state = Arc::new(State {
        token: token.clone(),
        tasks: Mutex::new(Vec::new()),
        next_id: AtomicU64::new(1),
        callback: Mutex::new(BTreeMap::new()),
    });
    let listener = TcpListener::bind(addr)
        .await
        .with_context(|| format!("监听 {addr} 失败"))?;
    println!("BBDown API 服务已启动: http://{addr}");
    println!("访问令牌: {token} （请求头 Authorization: Bearer <token>）");
    println!("默认仅监听回环地址；需要局域网访问请显式 --listen 0.0.0.0:23333");

    loop {
        let (stream, _) = listener.accept().await?;
        let state = state.clone();
        tokio::spawn(async move {
            if let Err(e) = handle(stream, state).await {
                tracing::debug!("请求处理失败: {e}");
            }
        });
    }
}

fn parse_listen(input: &str) -> Result<SocketAddr> {
    let text = input.trim();
    let text = text
        .strip_prefix("http://")
        .or_else(|| text.strip_prefix("https://"))
        .unwrap_or(text);
    let text = text.trim_end_matches('/');
    text.parse()
        .with_context(|| format!("无效的监听地址: {input}"))
}

async fn handle(mut stream: TcpStream, state: Arc<State>) -> Result<()> {
    let mut buf = Vec::new();
    loop {
        let mut chunk = [0u8; 4096];
        let n = stream.read(&mut chunk).await?;
        if n == 0 {
            return Ok(());
        }
        buf.extend_from_slice(&chunk[..n]);
        if buf.windows(4).any(|w| w == b"\r\n\r\n") {
            break;
        }
        if buf.len() > 64 * 1024 {
            return respond(&mut stream, 413, "text/plain", "header too large").await;
        }
    }

    let head_end = buf
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|i| i + 4)
        .unwrap_or(buf.len());
    let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
    let mut lines = head.lines();
    let request_line = lines.next().unwrap_or_default();
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let path = parts.next().unwrap_or("/");

    let mut content_length = 0usize;
    let mut token_header = String::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim().to_ascii_lowercase();
            let value = v.trim().to_string();
            if key == "content-length" {
                content_length = value.parse().unwrap_or(0);
            } else if key == "authorization" {
                token_header = value.trim_start_matches("Bearer ").to_string();
            } else if key == "x-bbdown-token" || key == "x-api-token" {
                token_header = value;
            }
        }
    }
    let mut body = buf[head_end.min(buf.len())..].to_vec();
    while body.len() < content_length {
        let mut chunk = vec![0u8; content_length - body.len()];
        let n = stream.read(&mut chunk).await?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..n]);
    }

    let authorized = constant_time_eq(&token_header, &state.token);
    let route = path.split('?').next().unwrap_or(path);

    if method == "POST" && route == "/add-task" {
        if !authorized {
            return respond(
                &mut stream,
                401,
                "application/json",
                r#"{"error":"unauthorized"}"#,
            )
            .await;
        }
        let req: TaskRequest = match serde_json::from_slice(&body) {
            Ok(v) => v,
            Err(e) => {
                return respond(
                    &mut stream,
                    400,
                    "application/json",
                    &json!({"error": format!("输入有误: {e}")}).to_string(),
                )
                .await
            }
        };
        if let Err(e) = validate(&req) {
            return respond(
                &mut stream,
                400,
                "application/json",
                &json!({"error": e.to_string()}).to_string(),
            )
            .await;
        }
        let id = state.next_id.fetch_add(1, Ordering::Relaxed).to_string();
        let task = TaskInfo {
            id: id.clone(),
            url: req.url.clone(),
            title: String::new(),
            status: "running".into(),
            successful: false,
            created_at: chrono::Utc::now().timestamp(),
            save_paths: Vec::new(),
        };
        state.tasks.lock().await.push(task);
        {
            let mut cb = state.callback.lock().await;
            if !req.callback_web_hook.is_empty() {
                cb.insert(id.clone(), req.callback_web_hook.clone());
            }
        }
        let state2 = state.clone();
        tokio::spawn(async move {
            run_task(req, id, state2).await;
        });
        return respond(&mut stream, 200, "application/json", "{}").await;
    }

    if method == "GET" && route == "/get-tasks" || route == "/get-tasks/" {
        let tasks = state.tasks.lock().await.clone();
        let running: Vec<_> = tasks.iter().filter(|t| t.status == "running").collect();
        let finished: Vec<_> = tasks.iter().filter(|t| t.status != "running").collect();
        let payload = json!({"running": running, "finished": finished}).to_string();
        return respond(&mut stream, 200, "application/json", &payload).await;
    }
    if method == "GET" && route == "/get-tasks/running" {
        let tasks = state.tasks.lock().await.clone();
        let list: Vec<_> = tasks
            .into_iter()
            .filter(|t| t.status == "running")
            .collect();
        return respond(
            &mut stream,
            200,
            "application/json",
            &serde_json::to_string(&list)?,
        )
        .await;
    }
    if method == "GET" && route == "/get-tasks/finished" {
        let tasks = state.tasks.lock().await.clone();
        let list: Vec<_> = tasks
            .into_iter()
            .filter(|t| t.status != "running")
            .collect();
        return respond(
            &mut stream,
            200,
            "application/json",
            &serde_json::to_string(&list)?,
        )
        .await;
    }
    if method == "GET" {
        if let Some(id) = route.strip_prefix("/get-tasks/") {
            let tasks = state.tasks.lock().await.clone();
            if let Some(task) = tasks.into_iter().find(|t| t.id == id) {
                return respond(
                    &mut stream,
                    200,
                    "application/json",
                    &serde_json::to_string(&task)?,
                )
                .await;
            }
            return respond(
                &mut stream,
                404,
                "application/json",
                r#"{"error":"not found"}"#,
            )
            .await;
        }
    }
    if method == "GET" && route.starts_with("/remove-finished") {
        if !authorized {
            return respond(
                &mut stream,
                401,
                "application/json",
                r#"{"error":"unauthorized"}"#,
            )
            .await;
        }
        let mut tasks = state.tasks.lock().await;
        let id = route.strip_prefix("/remove-finished/").unwrap_or("");
        if id.is_empty() {
            tasks.retain(|t| t.status == "running");
        } else if id == "failed" {
            tasks.retain(|t| t.status == "running" || t.successful);
        } else {
            tasks.retain(|t| t.id != id);
        }
        return respond(&mut stream, 200, "application/json", "{}").await;
    }

    respond(
        &mut stream,
        404,
        "application/json",
        r#"{"error":"not found"}"#,
    )
    .await
}

fn validate(req: &TaskRequest) -> Result<()> {
    if req.url.trim().is_empty() {
        bail!("url 不能为空");
    }
    for (name, value) in [
        ("filePattern", &req.file_pattern),
        ("multiFilePattern", &req.multi_file_pattern),
        ("workDir", &req.work_dir),
    ] {
        if value.contains("..") {
            bail!("{name} 不允许包含 ..");
        }
        if value.starts_with('/') || value.starts_with('\\') {
            bail!("{name} 不允许绝对路径");
        }
    }
    Ok(())
}

async fn run_task(req: TaskRequest, id: String, state: Arc<State>) {
    let mut cmd = tokio::process::Command::new(std::env::current_exe().unwrap_or_default());
    if !req.cookie.is_empty() {
        cmd.arg("-c").arg(&req.cookie);
    }
    if !req.access_token.is_empty() {
        cmd.arg("-t").arg(&req.access_token);
    }
    if !req.select_page.is_empty() {
        cmd.arg("-p").arg(&req.select_page);
    }
    if !req.file_pattern.is_empty() {
        cmd.arg("-F").arg(&req.file_pattern);
    }
    if !req.multi_file_pattern.is_empty() {
        cmd.arg("-M").arg(&req.multi_file_pattern);
    }
    if !req.work_dir.is_empty() {
        cmd.arg("--work-dir").arg(&req.work_dir);
    }
    if !req.dfn_priority.is_empty() {
        cmd.arg("-q").arg(&req.dfn_priority);
    }
    if !req.encoding_priority.is_empty() {
        cmd.arg("-e").arg(&req.encoding_priority);
    }
    if !req.language.is_empty() {
        cmd.arg("--language").arg(&req.language);
    }
    if !req.area.is_empty() {
        cmd.arg("--area").arg(&req.area);
    }
    if !req.host.is_empty() {
        cmd.arg("--host").arg(&req.host);
    }
    if !req.ep_host.is_empty() {
        cmd.arg("--ep-host").arg(&req.ep_host);
    }
    if !req.tv_host.is_empty() {
        cmd.arg("--tv-host").arg(&req.tv_host);
    }
    if !req.ffmpeg_path.is_empty() {
        cmd.arg("--ffmpeg-path").arg(&req.ffmpeg_path);
    }
    if let Some(n) = req.concurrency {
        cmd.arg("--concurrency").arg(n.to_string());
    }
    if let Some(n) = req.delay_per_page {
        cmd.arg("--delay-per-page").arg(n.to_string());
    }
    for (flag, on) in [
        ("--use-tv-api", req.use_tv_api),
        ("--use-app-api", req.use_app_api),
        ("--use-intl-api", req.use_intl_api),
        ("--only-show-info", req.only_show_info),
        ("--audio-only", req.audio_only),
        ("--video-only", req.video_only),
        ("--skip-mux", req.skip_mux),
        ("--skip-subtitle", req.skip_subtitle),
        ("--skip-cover", req.skip_cover),
        ("--simply-mux", req.simply_mux),
        ("--interactive", req.interactive),
        ("--show-all", req.show_all),
        ("--hide-streams", req.hide_streams),
        ("--save-archives-to-file", req.save_archives_to_file),
    ] {
        if on {
            cmd.arg(flag);
        }
    }
    if req.download_danmaku {
        cmd.arg("-d");
    }
    cmd.arg(&req.url);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    let output = cmd.output().await;
    let (successful, tail) = match output {
        Ok(out) => (
            out.status.success(),
            String::from_utf8_lossy(&out.stderr).to_string(),
        ),
        Err(e) => (false, e.to_string()),
    };
    {
        let mut tasks = state.tasks.lock().await;
        if let Some(t) = tasks.iter_mut().find(|t| t.id == id) {
            t.status = if successful {
                "finished".into()
            } else {
                "failed".into()
            };
            t.successful = successful;
            if !successful {
                t.title = tail.chars().take(200).collect();
            }
        }
    }
    if let Some(hook) = state.callback.lock().await.remove(&id) {
        let task = state
            .tasks
            .lock()
            .await
            .iter()
            .find(|t| t.id == id)
            .cloned();
        if let Some(task) = task {
            let client = reqwest::Client::new();
            let _ = client.post(hook).json(&task).send().await;
        }
    }
}

async fn respond(
    stream: &mut TcpStream,
    status: u16,
    content_type: &str,
    body: &str,
) -> Result<()> {
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        404 => "Not Found",
        413 => "Payload Too Large",
        _ => "Error",
    };
    let payload = format!(
        "HTTP/1.1 {status} {reason}\r\ncontent-type: {content_type}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(payload.as_bytes()).await?;
    stream.shutdown().await?;
    Ok(())
}

fn constant_time_eq(a: &str, b: &str) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.bytes()
        .zip(b.bytes())
        .fold(0u8, |acc, (x, y)| acc | (x ^ y))
        == 0
}

fn generate_token() -> String {
    use rand::Rng;
    const CHARS: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz23456789";
    let mut rng = rand::thread_rng();
    (0..32)
        .map(|_| CHARS[rng.gen_range(0..CHARS.len())] as char)
        .collect()
}
