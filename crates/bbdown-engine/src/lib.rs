//! UI-agnostic job pipeline shared by the CLI (`bbdown`) and the GPUI desktop
//! app (`bbdown-gui`).
//!
//! The pipeline reports structured [`Event`]s through a callback instead of
//! printing to stdout, so both a terminal progress UI and a graphical task
//! queue can drive the exact same download code.

use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use regex::Regex;

use bbdown_core::api::{self, BiliClient, PlayOptions, Ref};
use bbdown_core::model::*;
use bbdown_core::util;
use bbdown_core::{danmaku, subtitle};
use bbdown_download::{
    Aria2Options, Backend, DownloadOptions, Downloader, FetchRequest, FluxDownOptions,
};
use bbdown_mux::{Chapter, ExtraAudio, Meta, MuxRequest, SubFile};

const BACKUP_HOST: &str = "upos-sz-mirrorcoso1.bilivideo.com";
const SINGLE_DEFAULT: &str = "<videoTitle>";
const MULTI_DEFAULT: &str = "<videoTitle>/[P<pageNumberWithZero>]<pageTitle>";

static RE_HOST: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"://[^/]+/").unwrap());
static RE_PORT_HOST: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"://[^/]+:\d+/").unwrap());

/// Everything a job needs. Mirrors the CLI flags so `Cli` maps onto it 1:1.
#[derive(Debug, Clone)]
pub struct JobConfig {
    pub url: String,
    pub select_page: String,
    pub file_pattern: String,
    pub multi_file_pattern: String,
    pub dfn_priority: String,
    pub encoding_priority: String,
    pub only_show_info: bool,
    pub hide_streams: bool,
    pub show_all: bool,
    pub interactive: bool,
    pub audio_only: bool,
    pub video_only: bool,
    pub skip_mux: bool,
    pub skip_subtitle: bool,
    pub skip_cover: bool,
    pub sub_only: bool,
    pub danmaku_only: bool,
    pub cover_only: bool,
    pub download_danmaku: bool,
    pub keep_ai: bool,
    pub simply_mux: bool,
    pub cookie: String,
    pub access_token: String,
    pub user_agent: String,
    pub work_dir: String,
    pub ffmpeg_path: String,
    pub delay_per_page: u64,
    pub save_archives: bool,
    pub use_tv_api: bool,
    pub use_app_api: bool,
    pub use_intl_api: bool,
    pub no_force_http: bool,
    pub allow_pcdn: bool,
    pub upos_host: String,
    pub no_force_replace_host: bool,
    /// `auto` / `native` / `fluxdown` / `aria2`
    pub downloader: String,
    pub fluxdown_url: String,
    pub fluxdown_token: String,
    pub fluxdown_bin: String,
    pub fluxdown_data_dir: String,
    pub fluxdown_autostart: bool,
    /// Force the built-in FluxDown engine to run as a private instance.
    pub fluxdown_isolated: bool,
    pub aria2_url: String,
    pub aria2_token: String,
    pub concurrency: usize,
    /// Chunk cap in MiB.
    pub chunk_size: u64,
    pub language: String,
    pub host: String,
    pub ep_host: String,
    pub tv_host: String,
    pub area: String,
    pub video_ascending: bool,
    pub audio_ascending: bool,
    /// Directory for credentials (`BBDown.data`, `BBDownTV.data`) and
    /// `BBDown.archives`. Empty = directory of the current executable.
    pub data_dir: String,
    /// Emit fine-grained `Event::Progress` updates (the GUI does; the CLI
    /// keeps its native terminal progress bars instead).
    pub report_progress: bool,
}

impl Default for JobConfig {
    fn default() -> Self {
        Self {
            url: String::new(),
            select_page: String::new(),
            file_pattern: String::new(),
            multi_file_pattern: String::new(),
            dfn_priority: String::new(),
            encoding_priority: String::new(),
            only_show_info: false,
            hide_streams: false,
            show_all: false,
            interactive: false,
            audio_only: false,
            video_only: false,
            skip_mux: false,
            skip_subtitle: false,
            skip_cover: false,
            sub_only: false,
            danmaku_only: false,
            cover_only: false,
            download_danmaku: false,
            keep_ai: false,
            simply_mux: false,
            cookie: String::new(),
            access_token: String::new(),
            user_agent: String::new(),
            work_dir: String::new(),
            ffmpeg_path: String::new(),
            delay_per_page: 0,
            save_archives: false,
            use_tv_api: false,
            use_app_api: false,
            use_intl_api: false,
            no_force_http: false,
            allow_pcdn: false,
            upos_host: String::new(),
            no_force_replace_host: false,
            downloader: "auto".into(),
            fluxdown_url: String::new(),
            fluxdown_token: String::new(),
            fluxdown_bin: String::new(),
            fluxdown_data_dir: String::new(),
            fluxdown_autostart: false,
            fluxdown_isolated: false,
            aria2_url: "http://127.0.0.1:6800/jsonrpc".into(),
            aria2_token: String::new(),
            concurrency: 8,
            chunk_size: 16,
            language: String::new(),
            host: String::new(),
            ep_host: String::new(),
            tv_host: String::new(),
            area: String::new(),
            video_ascending: false,
            audio_ascending: false,
            data_dir: String::new(),
            report_progress: false,
        }
    }
}

/// Structured progress events for a UI.
#[derive(Debug, Clone)]
pub enum Event {
    /// Human-readable status line.
    Log(String),
    /// Resolved metadata for the input.
    Info(InfoSummary),
    /// Which download backend was selected.
    Backend(String),
    /// A page started processing.
    PageStart {
        page: i32,
        title: String,
        index: usize,
        total: usize,
    },
    /// Transfer progress of one stream.
    Progress {
        page: i32,
        label: String,
        done: u64,
        total: Option<u64>,
    },
    /// A page finished successfully.
    PageDone { page: i32, path: Option<String> },
    /// A page failed; the pipeline continues with the remaining pages.
    PageError { page: i32, error: String },
    /// The whole job finished.
    Finished {
        success: bool,
        done: usize,
        failed: usize,
        total: usize,
    },
}

pub type EventSink = Arc<dyn Fn(Event) + Send + Sync>;

#[derive(Debug, Clone, Default)]
pub struct InfoSummary {
    pub title: String,
    pub desc: String,
    pub pic: String,
    pub pub_time: i64,
    pub owner_name: String,
    pub owner_mid: String,
    pub is_bangumi: bool,
    pub pages: Vec<PageSummary>,
    pub selected: String,
}

#[derive(Debug, Clone, Default)]
pub struct PageSummary {
    pub index: i32,
    pub title: String,
    pub dur: i32,
    pub cid: String,
}

impl InfoSummary {
    fn from_info(info: &VInfo, selected: &str) -> Self {
        let first = info.pages.first();
        Self {
            title: info.title.clone(),
            desc: info.desc.clone(),
            pic: info.pic.clone(),
            pub_time: info.pub_time,
            owner_name: first.and_then(|p| p.owner_name.clone()).unwrap_or_default(),
            owner_mid: first.and_then(|p| p.owner_mid.clone()).unwrap_or_default(),
            is_bangumi: info.is_bangumi,
            pages: info
                .pages
                .iter()
                .map(|p| PageSummary {
                    index: p.index,
                    title: p.title.clone(),
                    dur: p.dur,
                    cid: p.cid.clone(),
                })
                .collect(),
            selected: selected.to_string(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct JobOutcome {
    pub success: bool,
    pub done: usize,
    pub failed: usize,
    pub total: usize,
}

/// Metadata resolved without downloading anything (used by the GUI preview).
#[derive(Debug, Clone)]
pub struct Preview {
    pub info: VInfo,
    pub logged_in: bool,
    pub summary: InfoSummary,
}

#[derive(Clone)]
struct Emitter(EventSink);

impl Emitter {
    fn new(sink: EventSink) -> Self {
        Self(sink)
    }
    fn send(&self, e: Event) {
        (self.0)(e);
    }
    fn log(&self, msg: impl Into<String>) {
        (self.0)(Event::Log(msg.into()));
    }
}

struct Runtime {
    cfg: JobConfig,
    root: PathBuf,
    data_dir: PathBuf,
    client: BiliClient,
    cookie: String,
    downloader: Downloader,
    ffmpeg: Option<PathBuf>,
    user_agent: String,
    em: Emitter,
}

fn setup_root(cfg: &JobConfig, em: &Emitter) -> Result<PathBuf> {
    if cfg.work_dir.trim().is_empty() {
        return std::env::current_dir().context("获取当前目录失败");
    }
    let dir = PathBuf::from(&cfg.work_dir);
    std::fs::create_dir_all(&dir)
        .with_context(|| format!("创建工作目录失败: {}", dir.display()))?;
    let dir = std::fs::canonicalize(&dir).unwrap_or(dir);
    em.log(format!("工作目录: {}", dir.display()));
    Ok(dir)
}

fn default_data_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from("."))
}

fn resolve_data_dir(cfg: &JobConfig) -> PathBuf {
    if cfg.data_dir.trim().is_empty() {
        default_data_dir()
    } else {
        PathBuf::from(cfg.data_dir.trim())
    }
}

fn load_credential(explicit: &str, file: &str, data_dir: &Path) -> String {
    if !explicit.is_empty() {
        return explicit.to_string();
    }
    let path = data_dir.join(file);
    std::fs::read_to_string(path)
        .map(|s| s.trim().trim_start_matches("access_token=").to_string())
        .unwrap_or_default()
}

fn build_client(cfg: &JobConfig) -> Result<(BiliClient, String)> {
    let data_dir = resolve_data_dir(cfg);
    let cookie = load_credential(&cfg.cookie, "BBDown.data", &data_dir);
    let ua = if cfg.user_agent.is_empty() {
        api::random_user_agent()
    } else {
        cfg.user_agent.clone()
    };
    let mut client = BiliClient::new(cookie.clone(), Some(ua.clone()))?;
    let tv_file_token = if cfg.access_token.is_empty() && cfg.use_tv_api {
        load_credential("", "BBDownTV.data", &data_dir)
    } else {
        String::new()
    };
    let access_token = resolve_access_token(&cfg.access_token, cfg.use_tv_api, &tv_file_token);
    if !access_token.is_empty() {
        client = client.with_token(access_token);
    }
    if !cfg.host.is_empty() {
        client.host = cfg.host.clone();
    }
    if !cfg.ep_host.is_empty() {
        client.ep_host = cfg.ep_host.clone();
    }
    if !cfg.tv_host.is_empty() {
        client.tv_host = cfg.tv_host.clone();
    }
    client.area = cfg.area.clone();
    Ok((client, ua))
}

/// Resolve metadata for the GUI's preview pane.
pub async fn preview(cfg: &JobConfig) -> Result<Preview> {
    let (client, _) = build_client(cfg)?;
    let logged_in = client.nav().await.unwrap_or(false);
    let reference = client.resolve(&cfg.url).await?;
    let info = client.fetch_info(&reference, cfg.use_intl_api).await?;
    let selected = select_pages(cfg, &info)
        .map(|s| s.join(","))
        .unwrap_or_else(|| "ALL".into());
    let summary = InfoSummary::from_info(&info, &selected);
    Ok(Preview {
        info,
        logged_in,
        summary,
    })
}

pub async fn run_job(cfg: JobConfig, events: EventSink) -> Result<JobOutcome> {
    let em = Emitter::new(events);
    let root = setup_root(&cfg, &em)?;

    // `--skip-mux` never *requires* ffmpeg, but FLV segments are still
    // concatenated losslessly when it is available (upstream behaviour).
    let ffmpeg = match util::find_binary(if cfg.ffmpeg_path.is_empty() {
        "ffmpeg"
    } else {
        &cfg.ffmpeg_path
    }) {
        Some(bin) => Some(bin),
        None if cfg.skip_mux => None,
        None => bail!("找不到 ffmpeg，可用 --ffmpeg-path 指定"),
    };

    let backend = match cfg.downloader.as_str() {
        "auto" => Backend::Auto,
        "native" => Backend::Native,
        "fluxdown" => Backend::FluxDown,
        "aria2" => Backend::Aria2,
        other => bail!("未知的 --downloader 值: {other} (可选 auto/native/fluxdown/aria2)"),
    };
    // Without an explicit endpoint/token the built-in engine should be a
    // private instance rather than attaching to a user's standalone FluxDown.
    let isolated = cfg.fluxdown_isolated
        || (cfg.fluxdown_url.trim().is_empty() && cfg.fluxdown_token.trim().is_empty());
    let fluxdown = FluxDownOptions {
        base: if cfg.fluxdown_url.is_empty() {
            "http://127.0.0.1:17800".to_string()
        } else {
            cfg.fluxdown_url.clone()
        },
        token: {
            let token = if !cfg.fluxdown_token.is_empty() {
                cfg.fluxdown_token.clone()
            } else {
                std::env::var("FLUXDOWN_TOKEN").unwrap_or_default()
            };
            if token.is_empty() {
                None
            } else {
                Some(token)
            }
        },
        bin: if cfg.fluxdown_bin.is_empty() {
            None
        } else {
            Some(PathBuf::from(&cfg.fluxdown_bin))
        },
        data_dir: if cfg.fluxdown_data_dir.is_empty() {
            None
        } else {
            Some(PathBuf::from(&cfg.fluxdown_data_dir))
        },
        auto_start: backend == Backend::FluxDown || cfg.fluxdown_autostart,
        isolated,
    };
    let aria2 = if backend == Backend::Aria2 || backend == Backend::Auto {
        Some(Aria2Options::aria2(
            cfg.aria2_url.clone(),
            if cfg.aria2_token.is_empty() {
                None
            } else {
                Some(cfg.aria2_token.clone())
            },
        ))
    } else {
        None
    };
    let downloader = Downloader::new(
        DownloadOptions {
            concurrency: cfg.concurrency.max(1),
            chunk_size: cfg.chunk_size.max(1) * 1024 * 1024,
            retries: 3,
        },
        backend,
        aria2,
        Some(fluxdown),
    )?;

    let data_dir = resolve_data_dir(&cfg);
    let (client, ua) = build_client(&cfg)?;
    let cookie = client.cookie_header().await;

    em.log(format!(
        "BBDown.rs {} — 哔哩哔哩下载器",
        env!("CARGO_PKG_VERSION")
    ));
    em.log(format!(
        "检测账号登录... {}",
        match client.nav().await {
            Ok(true) => "已登录",
            Ok(false) => "未登录（解析画质可能受限）",
            Err(_) => "状态检查失败",
        }
    ));

    let result = run_inner(
        cfg,
        root,
        data_dir,
        ffmpeg,
        downloader,
        client,
        cookie,
        ua,
        em.clone(),
    )
    .await;

    // Always stop the embedded FluxDown engine, even on errors.
    if let Err(e) = &result {
        em.log(format!("任务失败: {e:#}"));
    }
    result
}

#[allow(clippy::too_many_arguments)]
async fn run_inner(
    cfg: JobConfig,
    root: PathBuf,
    data_dir: PathBuf,
    ffmpeg: Option<PathBuf>,
    downloader: Downloader,
    client: BiliClient,
    cookie: String,
    user_agent: String,
    em: Emitter,
) -> Result<JobOutcome> {
    let reference = client.resolve(&cfg.url).await?;
    let info = client.fetch_info(&reference, cfg.use_intl_api).await?;

    em.log(format!("视频标题: {}", info.title));
    if !info.desc.is_empty() {
        let brief: String = info.desc.chars().take(120).collect();
        em.log(format!("简介: {brief}"));
    }
    if info.pub_time != 0 {
        em.log(format!(
            "发布时间: {}",
            util::format_timestamp(info.pub_time, "%Y-%m-%d %H:%M:%S")
        ));
    }
    if let Some(page) = info.pages.first() {
        let bvid = page.bvid();
        if !bvid.is_empty() {
            em.log(format!("视频地址: https://www.bilibili.com/video/{bvid}/"));
        }
        if let Some(mid) = &page.owner_mid {
            if !mid.is_empty() {
                em.log(format!("UP主页: https://space.bilibili.com/{mid}"));
            }
        }
    }

    let selected = select_pages(&cfg, &info);
    em.send(Event::Info(InfoSummary::from_info(
        &info,
        &selected
            .as_ref()
            .map(|s| s.join(","))
            .unwrap_or_else(|| "ALL".into()),
    )));
    print_pages(&info, cfg.show_all, &em);

    let backend_name = match downloader.resolve_backend().await {
        Backend::Native => "内置原生引擎",
        Backend::FluxDown => "FluxDown",
        Backend::Aria2 => "aria2",
        Backend::Auto => "自动",
    };
    em.log(format!("下载后端: {backend_name}"));
    em.send(Event::Backend(backend_name.to_string()));

    em.log(format!(
        "共计 {} 个分P, 已选择: {}",
        info.pages.len(),
        selected
            .as_ref()
            .map(|s| s.join(","))
            .unwrap_or_else(|| "ALL".into())
    ));

    let mut pages = info.pages.clone();
    if let Some(sel) = &selected {
        pages.retain(|p| sel.iter().any(|s| s == &p.index.to_string()));
        if pages.is_empty() {
            bail!("选择的分P不存在");
        }
    }

    let pattern = if pages.len() > 1 || (info.is_bangumi && !info.is_bangumi_end) {
        if cfg.multi_file_pattern.is_empty() {
            MULTI_DEFAULT.to_string()
        } else {
            cfg.multi_file_pattern.clone()
        }
    } else if cfg.file_pattern.is_empty() {
        SINGLE_DEFAULT.to_string()
    } else {
        cfg.file_pattern.clone()
    };

    let total_pages = info.pages.len();
    let runtime = Runtime {
        cfg: cfg.clone(),
        root,
        data_dir,
        client,
        cookie,
        downloader,
        ffmpeg,
        user_agent,
        em: em.clone(),
    };

    let total = pages.len();
    let mut done = 0usize;
    let mut failed = 0usize;
    let mut last_aid: Option<String> = None;
    let page_infos: Vec<(i32, String)> = pages.iter().map(|p| (p.index, p.title.clone())).collect();

    for (pos, page) in pages.into_iter().enumerate() {
        if runtime.cfg.save_archives && archive_contains(&runtime.data_dir, &page.aid) {
            em.log(format!("aid: {} 已下载过, 跳过", page.aid));
            continue;
        }
        em.log(format!(
            "\n开始处理 P{}: {} ({} / {})",
            page.index, page.title, page.index, total_pages
        ));
        em.send(Event::PageStart {
            page: page.index,
            title: page.title.clone(),
            index: pos + 1,
            total,
        });
        last_aid = Some(page.aid.clone());
        match process_page(&runtime, &info, &page, &pattern, &reference).await {
            Ok(path) => {
                done += 1;
                if runtime.cfg.save_archives {
                    archive_append(&runtime.data_dir, &page.aid);
                }
                em.send(Event::PageDone {
                    page: page.index,
                    path,
                });
            }
            Err(e) => {
                failed += 1;
                let msg = format!("{e:#}");
                em.log(format!("P{} 处理失败: {msg}", page.index));
                em.send(Event::PageError {
                    page: page.index,
                    error: msg,
                });
            }
        }
        if runtime.cfg.delay_per_page > 0 && pos + 1 < total {
            tokio::time::sleep(Duration::from_secs(runtime.cfg.delay_per_page)).await;
        }
    }

    if let Some(aid) = last_aid {
        let dir = runtime.root.join(&aid);
        std::fs::remove_file(dir.join(format!("{aid}.jpg"))).ok();
        cleanup_dir(&dir);
    }

    runtime.downloader.shutdown().await;

    let success = failed == 0;
    if success {
        em.log("\n任务完成");
    } else {
        em.log(format!(
            "\n任务结束: {done} 个分P成功, {failed} 个失败{}",
            if page_infos.is_empty() {
                String::new()
            } else {
                String::from("（详见上方错误信息）")
            }
        ));
    }
    em.send(Event::Finished {
        success,
        done,
        failed,
        total,
    });
    Ok(JobOutcome {
        success,
        done,
        failed,
        total,
    })
}

fn print_pages(info: &VInfo, show_all: bool, em: &Emitter) {
    let mut lines = Vec::new();
    for p in &info.pages {
        if !show_all && p.index > 5 && p.index != info.pages.len() as i32 {
            if p.index == 6 {
                lines.push("......".to_string());
            }
            continue;
        }
        lines.push(format!(
            "P{}: [{}] [{}] [{}]",
            p.index,
            p.cid,
            p.title,
            util::format_duration(p.dur as i64, false)
        ));
    }
    if !lines.is_empty() {
        em.log(lines.join("\n"));
    }
}

fn select_pages(cfg: &JobConfig, info: &VInfo) -> Option<Vec<String>> {
    let raw = cfg.select_page.trim().trim_matches(',').to_uppercase();
    if raw.is_empty() {
        if let Some(idx) = &info.index {
            return Some(vec![idx.clone()]);
        }
        if let Some(p) = bbdown_core::id::query_value(&cfg.url, "p") {
            return Some(vec![p]);
        }
        return None;
    }
    if raw == "ALL" {
        return None;
    }
    let last = info.pages.len();
    let normalized = raw
        .replace("LATEST", &last.to_string())
        .replace("LAST", &last.to_string())
        .replace("NEW", &last.to_string());
    let mut out = Vec::new();
    // Each comma-separated item is either `N` or a range `A-B`, so mixed input
    // like `3-5,LAST` expands instead of silently falling back to everything.
    for part in normalized.split(',') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        if let Some((a, b)) = part.split_once('-') {
            let (Ok(start), Ok(end)) = (a.trim().parse::<i32>(), b.trim().parse::<i32>()) else {
                continue;
            };
            let (lo, hi) = if start <= end {
                (start, end)
            } else {
                (end, start)
            };
            for i in lo..=hi {
                out.push(i.to_string());
            }
        } else {
            out.push(part.to_string());
        }
    }
    if out.is_empty() {
        return None;
    }
    Some(out)
}

async fn process_page(
    rt: &Runtime,
    info: &VInfo,
    page: &Page,
    pattern: &str,
    reference: &Ref,
) -> Result<Option<String>> {
    let aid = &page.aid;
    let work_dir = rt.root.join(aid);

    let opts = PlayOptions {
        use_tv: rt.cfg.use_tv_api,
        use_app: rt.cfg.use_app_api,
        use_intl: rt.cfg.use_intl_api,
        qn: "0".into(),
        encoding: rt
            .cfg
            .encoding_priority
            .split(',')
            .next()
            .unwrap_or("")
            .trim()
            .to_uppercase(),
    };
    let play = rt.client.fetch_playurl(reference, page, &opts).await?;
    let mut tracks = api::parse_tracks(&play);

    sort_tracks(rt, &mut tracks);

    if !rt.cfg.hide_streams {
        print_tracks(&tracks, &rt.em);
    }
    // Info-only runs stop here: no cover, subtitle or media transfers.
    if rt.cfg.only_show_info {
        for v in &tracks.videos {
            if !v.base_url.is_empty() {
                rt.em.log(v.base_url.clone());
            }
        }
        for a in &tracks.audios {
            if !a.base_url.is_empty() {
                rt.em.log(a.base_url.clone());
            }
        }
        return Ok(None);
    }

    if tracks.videos.is_empty() && tracks.dfns.is_empty() {
        bail!("没有解析到可用的视频流");
    }
    std::fs::create_dir_all(&work_dir).ok();

    // Resolve the output path before any sidecar work so `--cover-only` and
    // friends land next to the media file they belong to.
    let (video, audio) = if !tracks.clips.is_empty() && !tracks.dfns.is_empty() {
        (tracks.videos.first().cloned(), None)
    } else {
        let (v_index, a_index) = if rt.cfg.interactive && !rt.cfg.report_progress {
            pick_tracks_interactively(&tracks, &rt.em)
        } else {
            (0, 0)
        };
        let mut video = tracks.videos.get(v_index).cloned();
        let mut audio = tracks.audios.get(a_index).cloned();
        if rt.cfg.audio_only {
            video = None;
        }
        if rt.cfg.video_only {
            audio = None;
        }
        if video.is_none() && audio.is_none() {
            bail!("没有符合要求的流");
        }
        (video, audio)
    };
    let save_path = render_path(
        pattern,
        &info.title,
        page,
        info.pages.len(),
        video.as_ref(),
        audio.as_ref(),
        api_type(rt),
        info.pub_time,
    );
    let save_path = absolutize(&rt.root, &save_path);

    let final_path = if rt.cfg.audio_only {
        let mut p = PathBuf::from(&save_path);
        p.set_extension("m4a");
        p.to_string_lossy().to_string()
    } else {
        save_path.clone()
    };

    let cover_path = work_dir.join(format!("{aid}.jpg"));
    if !rt.cfg.skip_cover && !rt.cfg.sub_only && !rt.cfg.danmaku_only && !cover_path.exists() {
        if let Err(e) = fetch_cover(rt, info, page, &cover_path).await {
            tracing::warn!("封面下载失败: {e}");
        }
    }

    // One `x/player/wbi/v2` request supplies both subtitles and chapters.
    let mut subs: Vec<Subtitle> = Vec::new();
    let want_subs = !rt.cfg.skip_subtitle
        && !rt.cfg.danmaku_only
        && !rt.cfg.cover_only
        && !rt.cfg.only_show_info;
    let mut points: Vec<ViewPoint> = Vec::new();
    let want_points =
        !rt.cfg.skip_mux && !rt.cfg.danmaku_only && !rt.cfg.cover_only && !rt.cfg.sub_only;
    if want_subs || want_points {
        let extras = rt.client.fetch_player_extras(aid, &page.cid).await;
        points = extras.points;
        subs = extras.subtitles;
    }
    if want_subs {
        if !rt.cfg.keep_ai {
            subs.retain(|s| !subtitle::is_ai(&s.lan));
        }
        for s in &subs {
            let path = work_dir.join(format!("{aid}.{}.{}.srt", page.cid, s.lan));
            match rt.client.get_text(&s.url).await {
                Ok(body) => {
                    if let Ok(srt) = subtitle::json_to_srt(&body) {
                        std::fs::write(&path, srt).ok();
                    }
                }
                Err(e) => tracing::warn!("字幕 {} 下载失败: {e}", s.lan),
            }
        }
    }

    if rt.cfg.sub_only {
        // Upstream names subtitle-only output without stream details.
        let base = render_path(
            pattern,
            &info.title,
            page,
            info.pages.len(),
            None,
            None,
            api_type(rt),
            info.pub_time,
        );
        let base = absolutize(&rt.root, &base);
        let mut first: Option<String> = None;
        for s in &subs {
            let from = work_dir.join(format!("{aid}.{}.{}.srt", page.cid, s.lan));
            if from.exists() {
                let to = format!("{base}.{}.srt", s.lan);
                util::ensure_dir(Path::new(&to))?;
                std::fs::copy(&from, &to).ok();
                std::fs::remove_file(&from).ok();
                rt.em.log(format!("字幕: {to}"));
                if first.is_none() {
                    first = Some(to);
                }
            }
        }
        cleanup_dir(&work_dir);
        return Ok(first);
    }

    if rt.cfg.cover_only {
        let dest = PathBuf::from(&final_path).with_extension("jpg");
        copy_cover(&cover_path, &dest).await?;
        rt.em.log(format!("封面: {}", dest.display()));
        cleanup_dir(&work_dir);
        return Ok(Some(dest.to_string_lossy().to_string()));
    }

    if rt.cfg.download_danmaku || rt.cfg.danmaku_only {
        download_danmaku(rt, page, &final_path).await?;
        if rt.cfg.danmaku_only {
            cleanup_dir(&work_dir);
            return Ok(Some(final_path));
        }
    }

    // FLV mode (legacy durl).
    if !tracks.clips.is_empty() && !tracks.dfns.is_empty() {
        return process_flv(rt, info, page, &tracks, &subs, &cover_path, &save_path).await;
    }

    if !rt.cfg.skip_mux
        && Path::new(&final_path).exists()
        && std::fs::metadata(&final_path)?.len() > 0
    {
        rt.em.log(format!("{final_path} 已存在, 跳过"));
        cleanup_dir(&work_dir);
        return Ok(Some(final_path));
    }

    let video_path = work_dir.join(format!("{aid}.P{}.{}.mp4", page.index, page.cid));
    let audio_path = work_dir.join(format!("{aid}.P{}.{}.m4a", page.index, page.cid));

    if let Some(v) = &video {
        download_track(
            rt,
            &v.base_url,
            &v.backup_urls,
            page,
            "视频",
            &video_path,
            &format!("[{}] [{}] [{}]", v.dfn, v.res, v.codecs),
        )
        .await?;
    }
    if let Some(a) = &audio {
        download_track(
            rt,
            &a.base_url,
            &a.backup_urls,
            page,
            "音频",
            &audio_path,
            &format!("[{}]", a.codecs),
        )
        .await?;
    }

    let mut extras: Vec<ExtraAudio> = Vec::new();
    if let Some(bg) = tracks.background_audios.first() {
        if !bg.base_url.is_empty() && !rt.cfg.video_only {
            let path = work_dir.join(format!("{aid}.P{}.background.m4a", page.index));
            rt.em.log(format!("开始下载背景配音: [{}]", bg.codecs));
            let req = cdn_request(rt, rewrite_url(rt, &bg.base_url), &path)?;
            let label = format!("P{} 背景配音", page.index);
            let req = with_progress(req, rt, page.index, &label);
            rt.downloader.fetch(&req, &label).await?;
            extras.push(ExtraAudio {
                path,
                title: "背景音频".into(),
                person: String::new(),
            });
        }
    }
    for (i, role) in tracks.role_audios.iter().enumerate() {
        if let Some(a) = role.audios.first() {
            if a.base_url.is_empty() || rt.cfg.video_only {
                continue;
            }
            let path = work_dir.join(format!("{aid}.P{}.role{i}.m4a", page.index));
            rt.em.log(format!("开始下载配音: [{}]", role.title));
            let req = cdn_request(rt, rewrite_url(rt, &a.base_url), &path)?;
            let label = format!("P{} 配音", page.index);
            let req = with_progress(req, rt, page.index, &label);
            rt.downloader.fetch(&req, &label).await?;
            extras.push(ExtraAudio {
                path,
                title: if role.title.is_empty() {
                    format!("配音{i}")
                } else {
                    role.title.clone()
                },
                person: role.person_name.clone(),
            });
        }
    }

    rt.em.log("下载完成, 开始混流...");
    if rt.cfg.skip_mux {
        // Keep the raw video/audio tracks where they are; only drop sidecars.
        std::fs::remove_file(&cover_path).ok();
        for s in &subs {
            std::fs::remove_file(work_dir.join(format!("{aid}.{}.{}.srt", page.cid, s.lan))).ok();
        }
        rt.em.log(format!(
            "已跳过混流, 原始文件保留于: {}",
            work_dir.display()
        ));
        return Ok(Some(work_dir.to_string_lossy().to_string()));
    }

    if points.is_empty() {
        points = tracks.extra_points.clone();
    }

    let sub_files: Vec<SubFile> = subs
        .iter()
        .map(|s| {
            let (code, name) = subtitle::lang_info(&s.lan);
            SubFile {
                path: work_dir.join(format!("{aid}.{}.{}.srt", page.cid, s.lan)),
                lang: code,
                title: name,
            }
        })
        .filter(|s| s.path.exists())
        .collect();

    let bvid = page.bvid();
    let multi = info.pages.len() > 1 || (info.is_bangumi && !info.is_bangumi_end);
    let meta = Meta {
        title: info.title.clone(),
        desc: info.desc.clone(),
        album: if multi {
            page.title.clone()
        } else {
            String::new()
        },
        artist: page.owner_name.clone().unwrap_or_default(),
        comment: format!("https://www.bilibili.com/video/{bvid}/"),
        creation_time: util::chrono_from_unix(info.pub_time)
            .map(|dt| dt.format("%Y-%m-%dT%H:%M:%S.000000Z").to_string()),
        simply: rt.cfg.simply_mux,
    };

    let request = MuxRequest {
        ffmpeg: rt.ffmpeg.clone().context("ffmpeg 不可用")?,
        video: video.as_ref().map(|_| video_path.clone()),
        audio: audio.as_ref().map(|_| audio_path.clone()),
        extras,
        cover: if cover_path.exists() {
            Some(cover_path.clone())
        } else {
            None
        },
        subs: sub_files,
        chapters: points
            .iter()
            .map(|p| Chapter {
                title: p.title.clone(),
                start_ms: p.start as i64 * 1000,
                end_ms: p.end as i64 * 1000,
            })
            .collect(),
        out: PathBuf::from(&final_path),
        meta,
        audio_only: rt.cfg.audio_only,
        video_only: rt.cfg.video_only,
        hevc: video.as_ref().map(|v| v.codecs == "HEVC").unwrap_or(false),
    };

    bbdown_mux::mux(&request).await?;
    rt.em.log(format!("混流完成: {final_path}"));

    if video.is_some() {
        std::fs::remove_file(&video_path).ok();
    }
    if audio.is_some() {
        std::fs::remove_file(&audio_path).ok();
    }
    std::fs::remove_file(PathBuf::from(&final_path).with_extension("chapters.txt")).ok();
    for s in &subs {
        std::fs::remove_file(work_dir.join(format!("{aid}.{}.{}.srt", page.cid, s.lan))).ok();
    }
    cleanup_dir(&work_dir);
    Ok(Some(final_path))
}

/// Download one DASH track with CDN fallback: try the selected base URL, then
/// the API-provided backup URLs if the primary host fails.
#[allow(clippy::too_many_arguments)]
async fn download_track(
    rt: &Runtime,
    base_url: &str,
    backup_urls: &[String],
    page: &Page,
    kind: &str,
    dest: &Path,
    detail: &str,
) -> Result<()> {
    let mut candidates = vec![base_url.to_string()];
    candidates.extend(backup_urls.iter().cloned());
    let mut last_err: Option<anyhow::Error> = None;
    let label = format!("P{} {kind}", page.index);
    for (i, url) in candidates.iter().filter(|u| !u.is_empty()).enumerate() {
        rt.em.log(format!("开始下载{kind}: {detail}"));
        if i > 0 {
            rt.em
                .log(format!("主源失败，切换备用源 #{i}: {}", host_of(url)));
        }
        let req = cdn_request(rt, rewrite_url(rt, url), dest)?;
        let req = with_progress(req, rt, page.index, &label);
        match rt.downloader.fetch(&req, &label).await {
            Ok(()) => return Ok(()),
            Err(e) => {
                tracing::warn!("{kind} 源 #{i} 下载失败: {e}");
                last_err = Some(e);
            }
        }
    }
    Err(last_err.unwrap_or_else(|| anyhow::anyhow!("没有可用的下载地址")))
}

fn host_of(url: &str) -> String {
    url::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_string))
        .unwrap_or_else(|| "未知主机".into())
}

async fn process_flv(
    rt: &Runtime,
    info: &VInfo,
    page: &Page,
    tracks: &ParsedTracks,
    subs: &[Subtitle],
    cover_path: &Path,
    save_path: &str,
) -> Result<Option<String>> {
    let aid = &page.aid;
    let work_dir = rt.root.join(aid);
    if !rt.cfg.skip_mux && Path::new(save_path).exists() && std::fs::metadata(save_path)?.len() > 0
    {
        rt.em.log(format!("{save_path} 已存在, 跳过"));
        cleanup_dir(&work_dir);
        return Ok(Some(save_path.to_string()));
    }

    let pad = tracks.clips.len().to_string().len();
    let mut segments = Vec::new();
    for (i, url) in tracks.clips.iter().enumerate() {
        let path = work_dir.join(format!(
            "{aid}.P{}.{}.{:0width$}.mp4",
            page.index,
            page.cid,
            i,
            width = pad
        ));
        rt.em
            .log(format!("下载分段 {}/{}", i + 1, tracks.clips.len()));
        let req = cdn_request(rt, rewrite_url(rt, url), &path)?;
        let label = format!("P{} 分段{}", page.index, i + 1);
        let req = with_progress(req, rt, page.index, &label);
        rt.downloader.fetch(&req, &label).await?;
        segments.push(path);
    }

    // With `--skip-mux` no metadata/cover/subtitle pass happens. Segments are
    // still concatenated losslessly when ffmpeg exists; otherwise they are kept
    // as-is instead of failing after the whole download.
    let Some(ffmpeg) = rt.ffmpeg.clone() else {
        if rt.cfg.skip_mux {
            rt.em.log(format!(
                "已保留 {} 个原始分段（未找到 ffmpeg，跳过拼接）: {}",
                segments.len(),
                work_dir.display()
            ));
            return Ok(Some(work_dir.to_string_lossy().to_string()));
        }
        bail!("ffmpeg 不可用");
    };
    let ts = work_dir.join(format!("{aid}.P{}.{}.ts", page.index, page.cid));
    rt.em.log("合并分段...");
    bbdown_mux::concat_segments(&ffmpeg, &segments, &ts).await?;
    for s in &segments {
        std::fs::remove_file(s).ok();
    }
    if rt.cfg.skip_mux {
        rt.em.log(format!("已保留原始分段拼接: {}", ts.display()));
        return Ok(Some(ts.to_string_lossy().to_string()));
    }

    let sub_files: Vec<SubFile> = subs
        .iter()
        .map(|s| {
            let (code, name) = subtitle::lang_info(&s.lan);
            SubFile {
                path: work_dir.join(format!("{aid}.{}.{}.srt", page.cid, s.lan)),
                lang: code,
                title: name,
            }
        })
        .filter(|s| s.path.exists())
        .collect();

    let meta = Meta {
        title: info.title.clone(),
        desc: info.desc.clone(),
        album: if info.pages.len() > 1 {
            page.title.clone()
        } else {
            String::new()
        },
        artist: page.owner_name.clone().unwrap_or_default(),
        comment: format!("https://www.bilibili.com/video/{}/", page.bvid()),
        creation_time: util::chrono_from_unix(info.pub_time)
            .map(|dt| dt.format("%Y-%m-%dT%H:%M:%S.000000Z").to_string()),
        simply: rt.cfg.simply_mux,
    };

    let request = MuxRequest {
        ffmpeg,
        video: Some(ts.clone()),
        audio: None,
        extras: vec![],
        cover: if cover_path.exists() {
            Some(cover_path.to_path_buf())
        } else {
            None
        },
        subs: sub_files,
        chapters: vec![],
        out: PathBuf::from(save_path),
        meta,
        audio_only: rt.cfg.audio_only,
        video_only: rt.cfg.video_only,
        hevc: tracks
            .videos
            .first()
            .map(|v| v.codecs == "HEVC")
            .unwrap_or(false),
    };
    bbdown_mux::mux(&request).await?;
    std::fs::remove_file(&ts).ok();
    rt.em.log(format!("混流完成: {save_path}"));
    cleanup_dir(&work_dir);
    Ok(Some(save_path.to_string()))
}

fn sort_tracks(rt: &Runtime, tracks: &mut ParsedTracks) {
    let dfn = parse_priority(&rt.cfg.dfn_priority);
    let enc = parse_priority(&rt.cfg.encoding_priority);
    api::sort_videos(&mut tracks.videos, &dfn, &enc, rt.cfg.video_ascending);
    api::sort_audio(&mut tracks.audios, &enc, rt.cfg.audio_ascending);
    let mut bg = tracks.background_audios.clone();
    api::sort_audio(&mut bg, &enc, rt.cfg.audio_ascending);
    tracks.background_audios = bg;
}

fn parse_priority(raw: &str) -> Vec<(String, i32)> {
    raw.replace('，', ",")
        .split(',')
        .map(|s| s.trim().replace('-', "").to_uppercase())
        .filter(|s| !s.is_empty())
        .enumerate()
        .map(|(i, s)| (s, i as i32))
        .collect()
}

fn estimate_size(dur: i32, bandwidth: i64, size: f64) -> f64 {
    if size > 0.0 {
        size
    } else {
        dur as f64 * bandwidth as f64 * 1024.0 / 8.0
    }
}

fn print_tracks(tracks: &ParsedTracks, em: &Emitter) {
    let mut lines = Vec::new();
    if !tracks.videos.is_empty() {
        lines.push(format!("共计 {} 条视频流:", tracks.videos.len()));
        for (i, v) in tracks.videos.iter().enumerate() {
            lines.push(format!(
                "  {i}. [{}] [{}] [{}] [{}] [{} kbps] [~{}]",
                v.dfn,
                v.res,
                v.codecs,
                v.fps,
                v.bandwidth,
                util::format_file_size(estimate_size(v.dur, v.bandwidth, v.size))
            ));
        }
    }
    if !tracks.audios.is_empty() {
        lines.push(format!("共计 {} 条音频流:", tracks.audios.len()));
        for (i, a) in tracks.audios.iter().enumerate() {
            lines.push(format!("  {i}. [{}] [{} kbps]", a.codecs, a.bandwidth));
        }
    }
    if !lines.is_empty() {
        em.log(lines.join("\n"));
    }
}

fn pick_tracks_interactively(tracks: &ParsedTracks, em: &Emitter) -> (usize, usize) {
    let mut v = 0usize;
    let mut a = 0usize;
    if !tracks.videos.is_empty() {
        em.log("请选择视频流序号 (默认 0): ");
        if let Some(n) = read_index(tracks.videos.len()) {
            v = n;
        }
    }
    if !tracks.audios.is_empty() {
        em.log("请选择音频流序号 (默认 0): ");
        if let Some(n) = read_index(tracks.audios.len()) {
            a = n;
        }
    }
    (v, a)
}

fn read_index(len: usize) -> Option<usize> {
    use std::io::BufRead;
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line).ok()?;
    let n: usize = line.trim().parse().ok()?;
    if n < len {
        Some(n)
    } else {
        None
    }
}

fn api_type(rt: &Runtime) -> String {
    if rt.cfg.use_tv_api {
        "TV".into()
    } else if rt.cfg.use_app_api {
        "APP".into()
    } else if rt.cfg.use_intl_api {
        "INTL".into()
    } else {
        "WEB".into()
    }
}

#[allow(clippy::too_many_arguments)]
fn render_path(
    pattern: &str,
    title: &str,
    page: &Page,
    pages_count: usize,
    video: Option<&VideoTrack>,
    audio: Option<&AudioTrack>,
    api_type: String,
    pub_time: i64,
) -> String {
    let width = pages_count.to_string().len();
    let v_title = util::clean_title(title);
    let p_title = util::clean_title(&page.title);
    let values = vec![
        ("videoTitle", v_title),
        ("pageNumber", page.index.to_string()),
        ("pageNumberWithZero", format!("{:0width$}", page.index)),
        ("pageTitle", p_title),
        ("bvid", page.bvid()),
        ("aid", page.aid.clone()),
        ("cid", page.cid.clone()),
        ("dfn", video.map(|v| v.dfn.clone()).unwrap_or_default()),
        ("res", video.map(|v| v.res.clone()).unwrap_or_default()),
        ("fps", video.map(|v| v.fps.clone()).unwrap_or_default()),
        (
            "videoCodecs",
            video.map(|v| v.codecs.clone()).unwrap_or_default(),
        ),
        (
            "videoBandwidth",
            video.map(|v| v.bandwidth.to_string()).unwrap_or_default(),
        ),
        (
            "audioCodecs",
            audio.map(|a| a.codecs.clone()).unwrap_or_default(),
        ),
        (
            "audioBandwidth",
            audio.map(|a| a.bandwidth.to_string()).unwrap_or_default(),
        ),
        (
            "ownerName",
            page.owner_name
                .clone()
                .map(|n| util::clean_title(&n))
                .unwrap_or_default(),
        ),
        ("ownerMid", page.owner_mid.clone().unwrap_or_default()),
        (
            "publishDate",
            util::format_timestamp(pub_time, "yyyy-MM-dd_HH-mm-ss"),
        ),
        (
            "videoDate",
            util::format_timestamp(page.pub_time, "yyyy-MM-dd_HH-mm-ss"),
        ),
        ("apiType", api_type),
    ];
    let owned: Vec<(&str, String)> = values;
    let rendered = util::render_template(pattern, &owned);
    util::ensure_extension(rendered, ".mp4")
}

fn absolutize(root: &Path, path: &str) -> String {
    let p = Path::new(path);
    if p.is_absolute() {
        path.to_string()
    } else {
        root.join(p).to_string_lossy().to_string()
    }
}

fn cdn_request(rt: &Runtime, url: String, dest: &Path) -> Result<FetchRequest> {
    let mut req = FetchRequest::new(url.clone(), dest.to_path_buf());
    req.force_http = !rt.cfg.no_force_http;
    req.headers
        .push(("User-Agent".into(), rt.user_agent.clone()));
    if !url.contains("platform=android") {
        req.headers
            .push(("Referer".into(), "https://www.bilibili.com".into()));
    }
    let cookie = rt.cookie.clone();
    if !cookie.is_empty() {
        req.headers.push(("Cookie".into(), cookie));
    }
    Ok(req)
}

/// Attach a throttled progress callback so the GUI can render byte progress
/// without being flooded by per-chunk callbacks.
fn with_progress(mut req: FetchRequest, rt: &Runtime, page: i32, label: &str) -> FetchRequest {
    if !rt.cfg.report_progress {
        return req;
    }
    let em = rt.em.clone();
    let label = label.to_string();
    let last = std::sync::Mutex::new(Instant::now() - Duration::from_secs(1));
    req.progress = Some(Arc::new(move |done, total| {
        let emit = {
            let mut l = last.lock().unwrap_or_else(|e| e.into_inner());
            let finished = total.map(|t| t > 0 && done >= t).unwrap_or(false);
            if l.elapsed() >= Duration::from_millis(100) || finished {
                *l = Instant::now();
                true
            } else {
                false
            }
        };
        if emit {
            em.send(Event::Progress {
                page,
                label: label.clone(),
                done,
                total,
            });
        }
    }));
    req
}

fn rewrite_url(rt: &Runtime, url: &str) -> String {
    let upos = &rt.cfg.upos_host;
    if !upos.is_empty() {
        return RE_HOST.replace(url, format!("://{upos}/")).to_string();
    }
    if !rt.cfg.allow_pcdn && RE_PORT_HOST.is_match(url) {
        rt.em.log(format!("检测到 PCDN 源, 替换为 {BACKUP_HOST}"));
        return RE_PORT_HOST
            .replace(url, format!("://{BACKUP_HOST}/"))
            .to_string();
    }
    if !rt.cfg.no_force_replace_host && !rt.client.area.is_empty() && url.contains("akamaized.net")
    {
        return RE_HOST
            .replace(url, format!("://{BACKUP_HOST}/"))
            .to_string();
    }
    url.to_string()
}

async fn fetch_cover(rt: &Runtime, info: &VInfo, page: &Page, dest: &Path) -> Result<()> {
    let url = if !info.pic.is_empty() {
        &info.pic
    } else if let Some(c) = &page.cover {
        c
    } else {
        return Ok(());
    };
    let mut req = FetchRequest::new(url.clone(), dest);
    req.force_http = false;
    req.headers
        .push(("User-Agent".into(), rt.user_agent.clone()));
    req.headers
        .push(("Referer".into(), "https://www.bilibili.com".into()));
    rt.downloader.fetch(&req, "封面").await
}

async fn copy_cover(from: &Path, to: &Path) -> Result<()> {
    if !from.exists() {
        return Ok(());
    }
    util::ensure_dir(to)?;
    tokio::fs::copy(from, to).await?;
    Ok(())
}

async fn download_danmaku(rt: &Runtime, page: &Page, save_path: &str) -> Result<()> {
    rt.em.log("正在下载弹幕...");
    let xml = rt.client.danmaku_xml(&page.cid).await?;
    let xml_path = PathBuf::from(save_path).with_extension("xml");
    let ass_path = PathBuf::from(save_path).with_extension("ass");
    std::fs::write(&xml_path, &xml).ok();
    let items = danmaku::parse_xml(&xml).unwrap_or_default();
    if items.is_empty() {
        rt.em.log("当前视频没有弹幕");
        std::fs::remove_file(&xml_path).ok();
        return Ok(());
    }
    danmaku::save_ass(&items, &ass_path)?;
    rt.em.log(format!("弹幕已保存: {}", ass_path.display()));
    Ok(())
}

fn cleanup_dir(dir: &Path) {
    if dir.exists() && std::fs::read_dir(dir).map(|d| d.count()).unwrap_or(1) == 0 {
        std::fs::remove_dir(dir).ok();
    }
}

/// Decide which access token the client should carry. An explicit `-t` always
/// wins. `bbdown logintv` persists `BBDownTV.data`; that token is only picked up
/// for TV requests (`-T`), mirroring how the web cookie file only feeds WEB.
pub fn resolve_access_token(explicit: &str, use_tv: bool, tv_file_token: &str) -> String {
    if !explicit.trim().is_empty() {
        return explicit.trim().to_string();
    }
    if use_tv {
        return tv_file_token.trim().to_string();
    }
    String::new()
}

fn archive_path(data_dir: &Path) -> PathBuf {
    data_dir.join("BBDown.archives")
}

fn archive_contains(data_dir: &Path, aid: &str) -> bool {
    std::fs::read_to_string(archive_path(data_dir))
        .map(|s| s.split('|').any(|x| x == aid))
        .unwrap_or(false)
}

fn archive_append(data_dir: &Path, aid: &str) {
    use std::io::Write;
    let _ = std::fs::create_dir_all(data_dir);
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(archive_path(data_dir))
    {
        let _ = write!(f, "{aid}|");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn access_token_resolution() {
        assert_eq!(
            resolve_access_token("explicit", true, "from-file"),
            "explicit"
        );
        assert_eq!(resolve_access_token("", true, "from-file"), "from-file");
        assert_eq!(resolve_access_token("", false, "from-file"), "");
        assert_eq!(resolve_access_token("   ", true, "from-file"), "from-file");
    }

    #[test]
    fn page_selection() {
        let info = VInfo {
            pages: (1..=10)
                .map(|i| Page {
                    index: i,
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        };
        let mut cfg = JobConfig::default();
        assert!(select_pages(&cfg, &info).is_none());
        cfg.select_page = "ALL".into();
        assert!(select_pages(&cfg, &info).is_none());
        cfg.select_page = "3-5,LAST".into();
        let sel = select_pages(&cfg, &info).unwrap();
        assert_eq!(sel, vec!["3", "4", "5", "10"]);
        cfg.select_page = "x-y,4".into();
        let sel = select_pages(&cfg, &info).unwrap();
        assert_eq!(sel, vec!["4"]);
    }

    #[test]
    fn priority_parsing() {
        assert_eq!(
            parse_priority("hevc, av1,AVC"),
            vec![("HEVC".into(), 0), ("AV1".into(), 1), ("AVC".into(), 2)]
        );
        assert_eq!(
            parse_priority("8K 超高清，1080P 高码率"),
            vec![
                ("8K 超高清".to_string(), 0),
                ("1080P 高码率".to_string(), 1)
            ]
        );
        assert!(parse_priority("").is_empty());
    }

    #[test]
    fn absolutize_keeps_absolute_paths() {
        let root = Path::new("/tmp/out");
        assert_eq!(absolutize(root, "a/b.mp4"), "/tmp/out/a/b.mp4");
        assert_eq!(absolutize(root, "/abs/x.mp4"), "/abs/x.mp4");
    }
}
