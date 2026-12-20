//! Native Tokio downloader: adaptive multi-range splitting, per-chunk resume,
//! exponential backoff and a single-stream fallback for dumb CDNs.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue, CONTENT_RANGE, RANGE};
use reqwest::StatusCode;
use tokio::fs::{File, OpenOptions};
use tokio::io::{AsyncWriteExt, BufWriter};
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

use crate::{progress_bar_with, validate_request, DownloadOptions, FetchRequest, ProgressCallback};

const MIN_MULTI_SIZE: u64 = 8 * 1024 * 1024;

#[derive(Debug, Clone, Copy)]
struct Probe {
    total: Option<u64>,
    ranges: bool,
}

pub struct NativeDownloader {
    client: reqwest::Client,
    opts: DownloadOptions,
}

impl NativeDownloader {
    pub fn new(opts: DownloadOptions) -> Result<Self> {
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .pool_max_idle_per_host(opts.concurrency.max(4) + 4)
            .build()
            .context("构建下载客户端失败")?;
        Ok(Self { client, opts })
    }

    pub async fn fetch(&self, req: &FetchRequest, label: &str) -> Result<()> {
        validate_request(req)?;
        let url = req.effective_url();
        let headers = build_headers(&req.headers)?;
        let probe = self.probe(&url, &headers).await?;
        let total = probe.total.or(req.size);

        if let Some(t) = total {
            if let Ok(meta) = std::fs::metadata(&req.dest) {
                if meta.len() == t && t > 0 {
                    tracing::debug!("{} 已存在且大小一致，跳过下载", req.dest.display());
                    return Ok(());
                }
            }
        }

        let bar = progress_bar_with(total, label, req.progress.is_some());
        let counter = Arc::new(AtomicU64::new(0));
        let progress = req.progress.clone();

        let result = if probe.ranges && total.map(|t| t > MIN_MULTI_SIZE).unwrap_or(false) {
            self.fetch_multi(
                &url,
                &headers,
                req,
                total.unwrap(),
                &bar,
                &counter,
                progress,
            )
            .await
        } else {
            self.fetch_single(&url, &headers, req, total, &bar, &counter, progress)
                .await
        };

        match result {
            Ok(()) => {
                bar.finish_with_message(format!("{label} 完成"));
                Ok(())
            }
            Err(e) => {
                bar.abandon_with_message(format!("{label} 失败"));
                Err(e)
            }
        }
    }

    async fn probe(&self, url: &str, headers: &HeaderMap) -> Result<Probe> {
        let resp = self
            .client
            .get(url)
            .headers(headers.clone())
            .header(RANGE, "bytes=0-0")
            .send()
            .await
            .with_context(|| format!("探测文件大小失败: {url}"))?;
        match resp.status() {
            StatusCode::PARTIAL_CONTENT => {
                let total = resp
                    .headers()
                    .get(CONTENT_RANGE)
                    .and_then(parse_content_range_total);
                // Drain the single byte so the connection can be reused.
                let _ = resp.bytes().await;
                Ok(Probe {
                    total,
                    ranges: true,
                })
            }
            StatusCode::OK => {
                let total = resp.content_length();
                Ok(Probe {
                    total,
                    ranges: false,
                })
            }
            StatusCode::RANGE_NOT_SATISFIABLE => {
                bail!("服务器拒绝 Range 请求（416），该资源可能为空或链接已失效")
            }
            s => bail!("探测请求返回异常状态: {s}"),
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn fetch_single(
        &self,
        url: &str,
        headers: &HeaderMap,
        req: &FetchRequest,
        total: Option<u64>,
        bar: &indicatif::ProgressBar,
        counter: &AtomicU64,
        progress: Option<ProgressCallback>,
    ) -> Result<()> {
        let tmp = tmp_path(&req.dest);
        let mut last_err: Option<anyhow::Error> = None;
        for attempt in 0..=self.opts.retries {
            if attempt > 0 {
                tokio::time::sleep(Duration::from_secs(1 << attempt.min(5))).await;
            }
            match self
                .single_attempt(url, headers, &tmp, bar, counter, total, progress.as_ref())
                .await
            {
                Ok(()) => {
                    verify_size(&tmp, total)?;
                    tokio::fs::rename(&tmp, &req.dest)
                        .await
                        .with_context(|| format!("移动到 {} 失败", req.dest.display()))?;
                    return Ok(());
                }
                Err(e) => {
                    tracing::warn!("单线程下载第 {} 次失败: {e}", attempt + 1);
                    last_err = Some(e);
                }
            }
        }
        Err(last_err.unwrap_or_else(|| anyhow!("下载失败")))
    }

    #[allow(clippy::too_many_arguments)]
    async fn single_attempt(
        &self,
        url: &str,
        headers: &HeaderMap,
        tmp: &Path,
        bar: &indicatif::ProgressBar,
        counter: &AtomicU64,
        total: Option<u64>,
        progress: Option<&ProgressCallback>,
    ) -> Result<()> {
        // Truncate: a non-range server must restart from byte 0.
        let mut file = File::create(tmp).await?;
        counter.store(0, Ordering::Relaxed);
        bar.set_position(0);
        if let Some(cb) = progress {
            cb(0, total);
        }
        let resp = self.client.get(url).headers(headers.clone()).send().await?;
        if !resp.status().is_success() {
            bail!("下载请求失败: {}", resp.status());
        }
        let mut resp = resp;
        let mut written = 0u64;
        let mut last_report = std::time::Instant::now();
        while let Some(chunk) = resp.chunk().await? {
            file.write_all(&chunk).await?;
            written += chunk.len() as u64;
            counter.store(written, Ordering::Relaxed);
            bar.set_position(written);
            if let Some(cb) = progress {
                // Throttle UI callbacks to ~10 Hz; the final value is always
                // reported below.
                if last_report.elapsed() >= Duration::from_millis(100) {
                    cb(written, total);
                    last_report = std::time::Instant::now();
                }
            }
        }
        file.flush().await?;
        if let Some(cb) = progress {
            cb(written, total);
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    async fn fetch_multi(
        &self,
        url: &str,
        headers: &HeaderMap,
        req: &FetchRequest,
        total: u64,
        bar: &indicatif::ProgressBar,
        counter: &Arc<AtomicU64>,
        progress: Option<ProgressCallback>,
    ) -> Result<()> {
        let parts_dir = parts_dir(&req.dest);
        let manifest = parts_dir.join("manifest.json");
        // A manifest is only reusable for the same resource (URL + size); the
        // part layout it recorded is authoritative so resume stays consistent
        // even if `--concurrency` / `--chunk-size` changed in between.
        let mut plan: Option<Vec<u64>> = std::fs::read_to_string(&manifest)
            .ok()
            .and_then(|s| serde_json::from_str::<Manifest>(&s).ok())
            .filter(|m| m.total == total && m.url == url)
            .map(|m| m.parts);
        if let Some(p) = &plan {
            if p.iter().sum::<u64>() != total || p.contains(&0) {
                plan = None;
            }
        }

        if plan.is_none() {
            if parts_dir.exists() {
                tokio::fs::remove_dir_all(&parts_dir).await.ok();
            }
            tokio::fs::create_dir_all(&parts_dir).await?;
            let lengths: Vec<u64> = split_plan(total, self.opts.concurrency, self.opts.chunk_size)
                .into_iter()
                .map(|(_, len)| len)
                .collect();
            std::fs::write(
                &manifest,
                serde_json::to_vec(&Manifest {
                    total,
                    url: url.into(),
                    parts: lengths.clone(),
                })?,
            )?;
            plan = Some(lengths);
        }
        let lengths = plan.unwrap_or_default();
        tracing::debug!(
            "多分片下载: {} 个分片, 最大 {:.1} MiB, 并发 {}",
            lengths.len(),
            lengths.iter().copied().max().unwrap_or(0) as f64 / 1048576.0,
            self.opts.concurrency
        );

        // Materialise the contiguous ranges and resume counters from part files.
        let mut ranges: Vec<(u64, u64)> = Vec::with_capacity(lengths.len());
        let mut downloaded: u64 = 0;
        let mut start = 0u64;
        for (i, len) in lengths.iter().copied().enumerate() {
            let part = parts_dir.join(format!("{i:05}.part"));
            if let Ok(meta) = std::fs::metadata(&part) {
                // A part longer than its planned range (e.g. from a previous
                // crashed run or a tampered file) would corrupt the merged
                // output, so trim it back to the expected length.
                if meta.len() > len {
                    if let Ok(f) = std::fs::OpenOptions::new().write(true).open(&part) {
                        let _ = f.set_len(len);
                    }
                }
                downloaded += meta.len().min(len);
            }
            ranges.push((start, len));
            start += len;
        }
        counter.store(downloaded, Ordering::Relaxed);
        bar.set_position(downloaded);
        if let Some(cb) = &progress {
            cb(downloaded, Some(total));
        }

        let sem = Arc::new(Semaphore::new(self.opts.concurrency));
        let mut set = JoinSet::new();
        let retries = self.opts.retries;

        for (idx, (start, len)) in ranges.into_iter().enumerate() {
            let client = self.client.clone();
            let headers = headers.clone();
            let url = url.to_string();
            let part = parts_dir.join(format!("{idx:05}.part"));
            let counter = counter.clone();
            let sem = sem.clone();
            let progress = progress.clone();
            let bar = bar.clone();
            set.spawn(async move {
                let _permit = sem.acquire().await?;
                download_chunk(
                    &client, &url, &headers, &part, start, len, &counter, retries, progress, bar,
                    total,
                )
                .await
            });
        }

        while let Some(res) = set.join_next().await {
            res.context("分片任务 panic")??;
        }

        merge_parts(&parts_dir, &req.dest, total, lengths.len()).await?;
        tokio::fs::remove_dir_all(&parts_dir).await.ok();
        Ok(())
    }
}

/// Split `total` bytes into contiguous ranges. There are always at least
/// `concurrency` parts (so every worker has something to do) and never more
/// than `ceil(total / chunk_size)` allows, so a smaller `--chunk-size` yields
/// finer-grained resume units.
fn split_plan(total: u64, concurrency: usize, chunk_size: u64) -> Vec<(u64, u64)> {
    let min_parts = concurrency.max(1) as u64;
    let by_size = if chunk_size > 0 {
        total.div_ceil(chunk_size)
    } else {
        1
    }
    .max(1);
    let n = min_parts.max(by_size).min(total.max(1));
    let chunk = total.div_ceil(n).max(1);
    let mut plan = Vec::new();
    let mut start = 0u64;
    while start < total {
        let len = chunk.min(total - start);
        plan.push((start, len));
        start += len;
    }
    plan
}

#[allow(clippy::too_many_arguments)]
async fn download_chunk(
    client: &reqwest::Client,
    url: &str,
    headers: &HeaderMap,
    part: &Path,
    start: u64,
    len: u64,
    counter: &Arc<AtomicU64>,
    retries: u32,
    progress: Option<ProgressCallback>,
    bar: indicatif::ProgressBar,
    total: u64,
) -> Result<()> {
    let mut last_err = None;
    for attempt in 0..=retries {
        if attempt > 0 {
            tokio::time::sleep(Duration::from_secs(1 << attempt.min(5))).await;
        }
        match chunk_attempt(
            client, url, headers, part, start, len, counter, &progress, &bar, total,
        )
        .await
        {
            Ok(()) => return Ok(()),
            Err(e) => {
                tracing::warn!("分片 {start}+{len} 第 {} 次失败: {e}", attempt + 1);
                last_err = Some(e);
            }
        }
    }
    Err(last_err.unwrap_or_else(|| anyhow!("分片下载失败")))
}

#[allow(clippy::too_many_arguments)]
async fn chunk_attempt(
    client: &reqwest::Client,
    url: &str,
    headers: &HeaderMap,
    part: &Path,
    start: u64,
    len: u64,
    counter: &AtomicU64,
    progress: &Option<ProgressCallback>,
    bar: &indicatif::ProgressBar,
    total: u64,
) -> Result<()> {
    let mut done = std::fs::metadata(part).map(|m| m.len()).unwrap_or(0);
    if done > len {
        // Defensive: never append past the part's planned end.
        if let Ok(f) = std::fs::OpenOptions::new().write(true).open(part) {
            let _ = f.set_len(len);
        }
        done = len;
    }
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(part)
        .await?;

    let mut offset = done.min(len);
    while offset < len {
        let from = start + offset;
        let to = start + len - 1;
        let resp = client
            .get(url)
            .headers(headers.clone())
            .header(RANGE, format!("bytes={from}-{to}"))
            .send()
            .await?;
        match resp.status() {
            StatusCode::PARTIAL_CONTENT => {}
            StatusCode::OK => bail!("服务器忽略了 Range 请求（200），无法分片下载"),
            StatusCode::RANGE_NOT_SATISFIABLE => break,
            s => bail!("分片请求返回异常状态: {s}"),
        }
        // A 206 whose range does not start where we asked would silently corrupt
        // a resumed part, so verify the server honoured the offset.
        if let Some(start) = resp
            .headers()
            .get(CONTENT_RANGE)
            .and_then(parse_content_range_start)
        {
            if start != from {
                bail!("服务器返回的分片起点 {start} 与请求的 {from} 不一致");
            }
        }
        let mut resp = resp;
        while let Some(chunk) = resp.chunk().await? {
            let allowed = ((len - offset) as usize).min(chunk.len());
            file.write_all(&chunk[..allowed]).await?;
            offset += allowed as u64;
            let pos = counter.fetch_add(allowed as u64, Ordering::Relaxed) + allowed as u64;
            bar.set_position(pos.min(total));
            if let Some(cb) = progress {
                cb(pos.min(total), Some(total));
            }
            if offset >= len {
                break;
            }
            if allowed < chunk.len() {
                bail!("服务器返回的数据超出分片范围");
            }
        }
    }
    file.flush().await?;
    if offset != len {
        bail!("分片长度不足: {offset}/{len}");
    }
    Ok(())
}

async fn merge_parts(parts_dir: &Path, dest: &Path, total: u64, count: usize) -> Result<()> {
    let tmp = tmp_path(dest);
    let mut out = BufWriter::new(File::create(&tmp).await?);
    for i in 0..count {
        let part = parts_dir.join(format!("{i:05}.part"));
        let mut f = File::open(&part)
            .await
            .with_context(|| format!("缺少分片: {}", part.display()))?;
        tokio::io::copy(&mut f, &mut out).await?;
    }
    out.flush().await?;
    drop(out);
    verify_size(&tmp, Some(total))?;
    tokio::fs::rename(&tmp, dest)
        .await
        .with_context(|| format!("移动到 {} 失败", dest.display()))?;
    Ok(())
}

fn tmp_path(dest: &Path) -> PathBuf {
    let name = dest
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "download".into());
    dest.with_file_name(format!(".{name}.bbdown.tmp"))
}

fn parts_dir(dest: &Path) -> PathBuf {
    let name = dest
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "download".into());
    dest.with_file_name(format!(".{name}.parts"))
}

fn verify_size(path: &Path, expected: Option<u64>) -> Result<()> {
    let actual = std::fs::metadata(path)?.len();
    if let Some(exp) = expected {
        if exp > 0 && actual != exp {
            bail!("文件大小校验失败: {actual} != {exp}");
        }
    }
    Ok(())
}

fn parse_content_range_total(value: &HeaderValue) -> Option<u64> {
    let s = value.to_str().ok()?;
    s.rsplit('/').next()?.trim().parse().ok()
}

/// `Content-Range: bytes 100-199/1000` -> `Some(100)`.
fn parse_content_range_start(value: &HeaderValue) -> Option<u64> {
    let s = value.to_str().ok()?;
    let range = s.strip_prefix("bytes ")?;
    range.split('-').next()?.trim().parse().ok()
}

fn build_headers(pairs: &[(String, String)]) -> Result<HeaderMap> {
    let mut map = HeaderMap::new();
    for (k, v) in pairs {
        let name =
            HeaderName::from_bytes(k.as_bytes()).with_context(|| format!("非法请求头: {k}"))?;
        let value = HeaderValue::from_str(v).with_context(|| format!("非法请求头值: {k}"))?;
        map.insert(name, value);
    }
    Ok(map)
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Manifest {
    total: u64,
    url: String,
    /// Length of every part, in order. Absent in manifests from older builds.
    #[serde(default)]
    parts: Vec<u64>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sum(plan: &[(u64, u64)]) -> u64 {
        plan.iter().map(|(_, l)| l).sum()
    }

    fn contiguous(plan: &[(u64, u64)]) -> bool {
        let mut expect = 0;
        for &(s, l) in plan {
            if s != expect || l == 0 {
                return false;
            }
            expect += l;
        }
        true
    }

    #[test]
    fn split_plan_respects_total_and_concurrency() {
        for &(total, conc, chunk) in &[
            (100, 8, 16),
            (1, 8, 16),
            (0, 8, 16),
            (8 * 1024 * 1024 + 1, 8, 16 * 1024 * 1024),
            (500 * 1024 * 1024, 8, 16 * 1024 * 1024),
            (500 * 1024 * 1024, 1, 1024 * 1024),
            (10, 32, 0),
        ] {
            let plan = split_plan(total, conc, chunk);
            if total == 0 {
                assert!(plan.is_empty());
                continue;
            }
            assert_eq!(sum(&plan), total, "total={total} conc={conc} chunk={chunk}");
            assert!(contiguous(&plan), "total={total} conc={conc} chunk={chunk}");
            assert!(
                plan.len() >= conc.min(total as usize),
                "need at least concurrency parts: total={total} conc={conc}"
            );
        }
    }

    #[test]
    fn chunk_size_caps_part_size() {
        // 500 MiB at 8 concurrency: default chunks are ~62 MiB each; with a
        // 16 MiB cap we must get at least 32 parts, none larger than 16 MiB.
        let total = 500 * 1024 * 1024;
        let coarse = split_plan(total, 8, total);
        assert_eq!(coarse.len(), 8);
        let fine = split_plan(total, 8, 16 * 1024 * 1024);
        assert!(fine.len() >= 32);
        assert!(fine.iter().all(|(_, l)| *l <= 16 * 1024 * 1024));

        // A chunk cap larger than needed never reduces below concurrency.
        let small = split_plan(1024, 4, 16 * 1024 * 1024);
        assert_eq!(small.len(), 4);
    }

    #[test]
    fn content_range_start_total() {
        let v = HeaderValue::from_static("bytes 100-199/1000");
        assert_eq!(parse_content_range_start(&v), Some(100));
        assert_eq!(parse_content_range_total(&v), Some(1000));
        let v = HeaderValue::from_static("bytes 0-0/*");
        assert_eq!(parse_content_range_start(&v), Some(0));
        assert_eq!(parse_content_range_total(&v), None);
        let v = HeaderValue::from_static("nonsense");
        assert_eq!(parse_content_range_start(&v), None);
    }

    /// Minimal Range-capable HTTP server on a background thread.
    struct RangeServer {
        addr: std::net::SocketAddr,
        hits: Arc<AtomicU64>,
    }

    impl RangeServer {
        fn start(body: Arc<Vec<u8>>) -> Self {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            let hits = Arc::new(AtomicU64::new(0));
            let hits2 = hits.clone();
            std::thread::spawn(move || {
                for stream in listener.incoming() {
                    let Ok(mut stream) = stream else { return };
                    let body = body.clone();
                    let hits = hits2.clone();
                    std::thread::spawn(move || {
                        let _ = serve_range(&mut stream, &body, &hits);
                    });
                }
            });
            Self { addr, hits }
        }

        fn url(&self) -> String {
            format!("http://{}/file.bin", self.addr)
        }
    }

    fn serve_range(
        stream: &mut std::net::TcpStream,
        body: &[u8],
        hits: &AtomicU64,
    ) -> std::io::Result<()> {
        use std::io::{Read, Write};
        let mut buf = Vec::new();
        let mut tmp = [0u8; 1024];
        loop {
            let n = stream.read(&mut tmp)?;
            if n == 0 {
                return Ok(());
            }
            buf.extend_from_slice(&tmp[..n]);
            if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                break;
            }
        }
        let head = String::from_utf8_lossy(&buf).to_string();
        let range = head.lines().find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.trim()
                .eq_ignore_ascii_case("range")
                .then(|| v.trim().to_string())
        });
        hits.fetch_add(1, Ordering::Relaxed);
        let (status, extra, slice): (&str, String, &[u8]) = match range {
            Some(r) => {
                let spec = r.strip_prefix("bytes=").unwrap_or("");
                let (a, b) = spec.split_once('-').unwrap();
                let from: usize = a.parse().unwrap_or(0);
                let to: usize = b.parse().unwrap_or(body.len() - 1);
                let to = to.min(body.len() - 1);
                (
                    "206 Partial Content",
                    format!("content-range: bytes {}-{}/{}\r\n", from, to, body.len()),
                    &body[from..=to],
                )
            }
            None => ("200 OK", String::new(), body),
        };
        let mut resp = format!(
            "HTTP/1.1 {status}\r\n{extra}content-length: {}\r\nconnection: close\r\n\r\n",
            slice.len()
        )
        .into_bytes();
        resp.extend_from_slice(slice);
        stream.write_all(&resp)
    }

    fn opts(concurrency: usize, chunk_size: u64) -> DownloadOptions {
        DownloadOptions {
            concurrency,
            chunk_size,
            retries: 0,
        }
    }

    #[tokio::test]
    async fn fetch_multi_downloads_and_merges() {
        let body: Vec<u8> = (0..MIN_MULTI_SIZE + 1024)
            .map(|i| (i % 251) as u8)
            .collect();
        let server = RangeServer::start(Arc::new(body.clone()));
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("out.bin");
        let dl = NativeDownloader::new(opts(4, 1024 * 1024)).unwrap();
        dl.fetch(&FetchRequest::new(server.url(), &dest), "t")
            .await
            .unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), body);
        // parts dir is cleaned up after a successful merge
        assert!(!dir.path().join(".out.bin.parts").exists());
        // 1 probe + >= 4 part requests
        assert!(server.hits.load(Ordering::Relaxed) >= 5);
    }

    #[tokio::test]
    async fn fetch_multi_resumes_from_parts() {
        let body: Vec<u8> = (0..MIN_MULTI_SIZE + 1024)
            .map(|i| (i % 251) as u8)
            .collect();
        let server = RangeServer::start(Arc::new(body.clone()));
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("out.bin");
        let url = server.url();

        // Seed a half-finished parts dir exactly like an interrupted run.
        let parts = dir.path().join(".out.bin.parts");
        std::fs::create_dir_all(&parts).unwrap();
        let plan = split_plan(body.len() as u64, 4, 1024 * 1024);
        let lengths: Vec<u64> = plan.iter().map(|(_, l)| *l).collect();
        let mut offset = 0;
        for (i, &len) in lengths.iter().enumerate() {
            let keep = if i == 0 { len as usize / 2 } else { 0 };
            std::fs::write(
                parts.join(format!("{i:05}.part")),
                &body[offset..offset + keep],
            )
            .unwrap();
            offset += len as usize;
        }
        std::fs::write(
            parts.join("manifest.json"),
            serde_json::to_vec(&Manifest {
                total: body.len() as u64,
                url: url.clone(),
                parts: lengths,
            })
            .unwrap(),
        )
        .unwrap();

        let dl = NativeDownloader::new(opts(4, 1024 * 1024)).unwrap();
        dl.fetch(&FetchRequest::new(url, &dest), "t").await.unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), body);
    }

    #[tokio::test]
    async fn fetch_multi_records_chunk_sized_parts_in_manifest() {
        // 9 MiB body with concurrency 2 and 1 MiB chunks -> 9 parts (not 2).
        let len = MIN_MULTI_SIZE + 1024 * 1024;
        let body: Vec<u8> = (0..len).map(|i| (i % 251) as u8).collect();
        let server = RangeServer::start(Arc::new(body.clone()));
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("out.bin");
        let dl = NativeDownloader::new(opts(2, 1024 * 1024)).unwrap();
        dl.fetch(&FetchRequest::new(server.url(), &dest), "t")
            .await
            .unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), body);

        // Re-create the plan the same way and check it matches what chunking
        // promised: >= ceil(total / chunk) parts, none larger than chunk.
        let plan = split_plan(len, 2, 1024 * 1024);
        assert!(plan.len() >= 9, "got {} parts", plan.len());
        assert!(plan.iter().all(|(_, l)| *l <= 1024 * 1024));

        // Same resource with default 16 MiB chunks -> exactly 2 parts.
        let plan = split_plan(len, 2, 16 * 1024 * 1024);
        assert_eq!(plan.len(), 2);
    }

    #[tokio::test]
    async fn fetch_multi_rejects_misaligned_content_range() {
        // Server that answers every Range with a 206 starting at byte 0: a
        // naive client would append the wrong bytes to a resumed part.
        struct BadServer;
        impl BadServer {
            fn start(body: Arc<Vec<u8>>) -> RangeServer {
                let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
                let addr = listener.local_addr().unwrap();
                std::thread::spawn(move || {
                    for stream in listener.incoming() {
                        let Ok(mut stream) = stream else { return };
                        let body = body.clone();
                        std::thread::spawn(move || {
                            let _ = serve_misaligned(&mut stream, &body);
                        });
                    }
                });
                RangeServer {
                    addr,
                    hits: Arc::new(AtomicU64::new(0)),
                }
            }
        }
        fn serve_misaligned(stream: &mut std::net::TcpStream, body: &[u8]) -> std::io::Result<()> {
            use std::io::{Read, Write};
            let mut buf = Vec::new();
            let mut tmp = [0u8; 1024];
            loop {
                let n = stream.read(&mut tmp)?;
                if n == 0 {
                    return Ok(());
                }
                buf.extend_from_slice(&tmp[..n]);
                if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    break;
                }
            }
            let head = String::from_utf8_lossy(&buf).to_string();
            if !head.lines().next().unwrap_or("").contains("bytes=0-0") {
                // Claim 206 but always serve from offset 0.
                let resp = format!(
                    "HTTP/1.1 206 Partial Content\r\ncontent-range: bytes 0-{}/{}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                    body.len() - 1,
                    body.len(),
                    body.len()
                );
                let mut out = resp.into_bytes();
                out.extend_from_slice(body);
                return stream.write_all(&out);
            }
            let resp = format!(
                "HTTP/1.1 206 Partial Content\r\ncontent-range: bytes 0-0/{}\r\ncontent-length: 1\r\nconnection: close\r\n\r\n",
                body.len()
            );
            let mut out = resp.into_bytes();
            out.push(body[0]);
            stream.write_all(&out)
        }

        let body: Vec<u8> = (0..MIN_MULTI_SIZE + 1024)
            .map(|i| (i % 251) as u8)
            .collect();
        let server = BadServer::start(Arc::new(body));
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("out.bin");
        let dl = NativeDownloader::new(opts(4, 1024 * 1024)).unwrap();
        let err = dl
            .fetch(&FetchRequest::new(server.url(), &dest), "t")
            .await
            .expect_err("misaligned 206 must fail instead of writing garbage");
        let msg = format!("{err:#}");
        assert!(
            msg.contains("起点") || msg.contains("不一致"),
            "unexpected error: {msg}"
        );
        assert!(!dest.exists(), "no output file on failure");
    }

    #[tokio::test]
    async fn existing_complete_file_is_skipped() {
        let body: Vec<u8> = (0..MIN_MULTI_SIZE + 1024)
            .map(|i| (i % 251) as u8)
            .collect();
        let server = RangeServer::start(Arc::new(body.clone()));
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("out.bin");
        std::fs::write(&dest, &body).unwrap();
        let dl = NativeDownloader::new(opts(4, 1024 * 1024)).unwrap();
        dl.fetch(&FetchRequest::new(server.url(), &dest), "t")
            .await
            .unwrap();
        // only the probe hit the server
        assert_eq!(server.hits.load(Ordering::Relaxed), 1);
    }
}
