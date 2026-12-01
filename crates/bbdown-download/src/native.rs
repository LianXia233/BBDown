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

use crate::{progress_bar, validate_request, DownloadOptions, FetchRequest};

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

        let bar = progress_bar(total, label);
        let counter = Arc::new(AtomicU64::new(0));

        let result = if probe.ranges && total.map(|t| t > MIN_MULTI_SIZE).unwrap_or(false) {
            self.fetch_multi(&url, &headers, req, total.unwrap(), &bar, &counter)
                .await
        } else {
            self.fetch_single(&url, &headers, req, total, &bar, &counter)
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

    async fn fetch_single(
        &self,
        url: &str,
        headers: &HeaderMap,
        req: &FetchRequest,
        total: Option<u64>,
        bar: &indicatif::ProgressBar,
        counter: &AtomicU64,
    ) -> Result<()> {
        let tmp = tmp_path(&req.dest);
        let mut last_err: Option<anyhow::Error> = None;
        for attempt in 0..=self.opts.retries {
            if attempt > 0 {
                tokio::time::sleep(Duration::from_secs(1 << attempt.min(5))).await;
            }
            match self.single_attempt(url, headers, &tmp, bar, counter).await {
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

    async fn single_attempt(
        &self,
        url: &str,
        headers: &HeaderMap,
        tmp: &Path,
        bar: &indicatif::ProgressBar,
        counter: &AtomicU64,
    ) -> Result<()> {
        // Truncate: a non-range server must restart from byte 0.
        let mut file = File::create(tmp).await?;
        counter.store(0, Ordering::Relaxed);
        let resp = self.client.get(url).headers(headers.clone()).send().await?;
        if !resp.status().is_success() {
            bail!("下载请求失败: {}", resp.status());
        }
        let mut resp = resp;
        let mut written = 0u64;
        while let Some(chunk) = resp.chunk().await? {
            file.write_all(&chunk).await?;
            written += chunk.len() as u64;
            counter.store(written, Ordering::Relaxed);
            bar.set_position(written);
        }
        file.flush().await?;
        Ok(())
    }

    async fn fetch_multi(
        &self,
        url: &str,
        headers: &HeaderMap,
        req: &FetchRequest,
        total: u64,
        bar: &indicatif::ProgressBar,
        counter: &Arc<AtomicU64>,
    ) -> Result<()> {
        let parts_dir = parts_dir(&req.dest);
        let manifest = parts_dir.join("manifest.json");
        let manifest_ok = std::fs::read_to_string(&manifest)
            .ok()
            .and_then(|s| serde_json::from_str::<Manifest>(&s).ok())
            .map(|m| m.total == total)
            .unwrap_or(false);

        if !manifest_ok {
            if parts_dir.exists() {
                tokio::fs::remove_dir_all(&parts_dir).await.ok();
            }
            tokio::fs::create_dir_all(&parts_dir).await?;
            std::fs::write(
                &manifest,
                serde_json::to_vec(&Manifest {
                    total,
                    url: url.into(),
                })?,
            )?;
        }

        // Resume counters from existing part files.
        let mut downloaded: u64 = 0;
        for i in 0..self.opts.concurrency {
            if let Ok(meta) = std::fs::metadata(parts_dir.join(format!("{i:05}.part"))) {
                downloaded += meta.len();
            }
        }
        counter.store(downloaded, Ordering::Relaxed);
        bar.set_position(downloaded);

        let plan = split_plan(total, self.opts.concurrency);
        let sem = Arc::new(Semaphore::new(self.opts.concurrency));
        let mut set = JoinSet::new();
        let retries = self.opts.retries;

        for (idx, (start, len)) in plan.iter().copied().enumerate() {
            let client = self.client.clone();
            let headers = headers.clone();
            let url = url.to_string();
            let part = parts_dir.join(format!("{idx:05}.part"));
            let counter = counter.clone();
            let sem = sem.clone();
            set.spawn(async move {
                let _permit = sem.acquire().await?;
                download_chunk(
                    &client, &url, &headers, &part, start, len, &counter, retries,
                )
                .await
            });
        }

        while let Some(res) = set.join_next().await {
            res.context("分片任务 panic")??;
        }

        merge_parts(&parts_dir, &req.dest, total, plan.len()).await?;
        tokio::fs::remove_dir_all(&parts_dir).await.ok();
        Ok(())
    }
}

fn split_plan(total: u64, concurrency: usize) -> Vec<(u64, u64)> {
    let n = concurrency.max(1) as u64;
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
) -> Result<()> {
    let mut last_err = None;
    for attempt in 0..=retries {
        if attempt > 0 {
            tokio::time::sleep(Duration::from_secs(1 << attempt.min(5))).await;
        }
        match chunk_attempt(client, url, headers, part, start, len, counter).await {
            Ok(()) => return Ok(()),
            Err(e) => {
                tracing::warn!("分片 {start}+{len} 第 {} 次失败: {e}", attempt + 1);
                last_err = Some(e);
            }
        }
    }
    Err(last_err.unwrap_or_else(|| anyhow!("分片下载失败")))
}

async fn chunk_attempt(
    client: &reqwest::Client,
    url: &str,
    headers: &HeaderMap,
    part: &Path,
    start: u64,
    len: u64,
    counter: &AtomicU64,
) -> Result<()> {
    let done = std::fs::metadata(part).map(|m| m.len()).unwrap_or(0);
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
        let mut resp = resp;
        while let Some(chunk) = resp.chunk().await? {
            let allowed = ((len - offset) as usize).min(chunk.len());
            file.write_all(&chunk[..allowed]).await?;
            offset += allowed as u64;
            let prev = counter.fetch_add(allowed as u64, Ordering::Relaxed);
            let _ = prev;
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
}
