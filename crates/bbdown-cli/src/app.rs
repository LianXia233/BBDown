//! End-to-end pipeline: resolve -> fetch info -> select tracks -> download -> mux.

use std::path::{Path, PathBuf};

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

use crate::Cli;

const BACKUP_HOST: &str = "upos-sz-mirrorcoso1.bilivideo.com";
const SINGLE_DEFAULT: &str = "<videoTitle>";
const MULTI_DEFAULT: &str = "<videoTitle>/[P<pageNumberWithZero>]<pageTitle>";

struct Runtime {
    cli: Cli,
    client: BiliClient,
    cookie: String,
    downloader: Downloader,
    ffmpeg: Option<PathBuf>,
    user_agent: String,
}

pub async fn run(cli: Cli) -> Result<()> {
    if !cli.work_dir.is_empty() {
        let dir = PathBuf::from(&cli.work_dir);
        std::fs::create_dir_all(&dir)
            .with_context(|| format!("创建工作目录失败: {}", dir.display()))?;
        std::env::set_current_dir(&dir)?;
        println!("工作目录: {}", dir.display());
    }

    // `--skip-mux` never *requires* ffmpeg, but FLV segments are still
    // concatenated losslessly when it is available (upstream behaviour).
    let ffmpeg = match util::find_binary(if cli.ffmpeg_path.is_empty() {
        "ffmpeg"
    } else {
        &cli.ffmpeg_path
    }) {
        Some(bin) => Some(bin),
        None if cli.skip_mux => None,
        None => bail!("找不到 ffmpeg，可用 --ffmpeg-path 指定"),
    };

    let backend = match cli.downloader.as_str() {
        "auto" => Backend::Auto,
        "native" => Backend::Native,
        "fluxdown" => Backend::FluxDown,
        "aria2" => Backend::Aria2,
        other => bail!("未知的 --downloader 值: {other} (可选 auto/native/fluxdown/aria2)"),
    };
    let fluxdown = FluxDownOptions {
        base: if cli.fluxdown_url.is_empty() {
            "http://127.0.0.1:17800".to_string()
        } else {
            cli.fluxdown_url.clone()
        },
        token: {
            let token = if !cli.fluxdown_token.is_empty() {
                cli.fluxdown_token.clone()
            } else {
                std::env::var("FLUXDOWN_TOKEN").unwrap_or_default()
            };
            if token.is_empty() {
                None
            } else {
                Some(token)
            }
        },
        bin: if cli.fluxdown_bin.is_empty() {
            None
        } else {
            Some(PathBuf::from(&cli.fluxdown_bin))
        },
        data_dir: if cli.fluxdown_data_dir.is_empty() {
            None
        } else {
            Some(PathBuf::from(&cli.fluxdown_data_dir))
        },
        auto_start: backend == Backend::FluxDown || cli.fluxdown_autostart,
    };
    let aria2 = if backend == Backend::Aria2 || backend == Backend::Auto {
        Some(Aria2Options::aria2(
            cli.aria2_url.clone(),
            if cli.aria2_token.is_empty() {
                None
            } else {
                Some(cli.aria2_token.clone())
            },
        ))
    } else {
        None
    };
    let downloader = Downloader::new(
        DownloadOptions {
            concurrency: cli.concurrency.max(1),
            chunk_size: cli.chunk_size.max(1) * 1024 * 1024,
            retries: 3,
        },
        backend,
        aria2,
        Some(fluxdown),
    )?;

    let cookie = load_credential(&cli.cookie, "BBDown.data");
    let ua = if cli.user_agent.is_empty() {
        api::random_user_agent()
    } else {
        cli.user_agent.clone()
    };
    let mut client = BiliClient::new(cookie.clone(), Some(ua.clone()))?;
    // `-t` wins; otherwise the TV API falls back to the token written by
    // `bbdown logintv`, so a scanned login actually takes effect.
    let tv_file_token = if cli.access_token.is_empty() && cli.use_tv_api {
        load_credential("", "BBDownTV.data")
    } else {
        String::new()
    };
    let access_token = resolve_access_token(&cli.access_token, cli.use_tv_api, &tv_file_token);
    if !access_token.is_empty() {
        client = client.with_token(access_token);
    }
    if !cli.host.is_empty() {
        client.host = cli.host.clone();
    }
    if !cli.ep_host.is_empty() {
        client.ep_host = cli.ep_host.clone();
    }
    if !cli.tv_host.is_empty() {
        client.tv_host = cli.tv_host.clone();
    }
    client.area = cli.area.clone();

    println!("BBDown.rs {} — 哔哩哔哩下载器", env!("CARGO_PKG_VERSION"));
    print!("检测账号登录... ");
    match client.nav().await {
        Ok(true) => println!("已登录"),
        Ok(false) => println!("未登录（解析画质可能受限）"),
        Err(e) => println!("状态检查失败: {e}"),
    }

    let reference = client.resolve(&cli.url).await?;
    let info = client.fetch_info(&reference, cli.use_intl_api).await?;

    println!("\n视频标题: {}", info.title);
    if !info.desc.is_empty() {
        let brief: String = info.desc.chars().take(120).collect();
        println!("简介: {brief}");
    }
    if info.pub_time != 0 {
        println!(
            "发布时间: {}",
            util::format_timestamp(info.pub_time, "%Y-%m-%d %H:%M:%S")
        );
    }
    if let Some(page) = info.pages.first() {
        let bvid = page.bvid();
        if !bvid.is_empty() {
            println!("视频地址: https://www.bilibili.com/video/{bvid}/");
        }
        if let Some(mid) = &page.owner_mid {
            if !mid.is_empty() {
                println!("UP主页: https://space.bilibili.com/{mid}");
            }
        }
    }

    print_pages(&info, cli.show_all);
    print_backend(&downloader).await;

    let selected = select_pages(&cli, &info);
    println!(
        "共计 {} 个分P, 已选择: {}",
        info.pages.len(),
        selected
            .as_ref()
            .map(|s| s.join(","))
            .unwrap_or_else(|| "ALL".into())
    );

    let mut pages = info.pages.clone();
    if let Some(sel) = &selected {
        pages.retain(|p| sel.iter().any(|s| s == &p.index.to_string()));
        if pages.is_empty() {
            bail!("选择的分P不存在");
        }
    }

    let pattern = if pages.len() > 1 || (info.is_bangumi && !info.is_bangumi_end) {
        if cli.multi_file_pattern.is_empty() {
            MULTI_DEFAULT.to_string()
        } else {
            cli.multi_file_pattern.clone()
        }
    } else if cli.file_pattern.is_empty() {
        SINGLE_DEFAULT.to_string()
    } else {
        cli.file_pattern.clone()
    };

    let total_pages = info.pages.len();
    let cookie = client.cookie_header().await;
    let runtime = Runtime {
        cli: cli.clone(),
        client,
        cookie,
        downloader,
        ffmpeg,
        user_agent: ua,
    };

    let last_page = pages.last().cloned();
    for page in pages {
        if runtime.cli.save_archives && archive_contains(&page.aid) {
            println!("aid: {} 已下载过, 跳过", page.aid);
            continue;
        }
        println!(
            "\n开始处理 P{}: {} ({} / {})",
            page.index, page.title, page.index, total_pages
        );
        let res = process_page(&runtime, &info, &page, &pattern, &reference).await;
        match res {
            Ok(()) => {
                if runtime.cli.save_archives {
                    archive_append(&page.aid);
                }
            }
            Err(e) => {
                eprintln!("P{} 处理失败: {e:#}", page.index);
                return Err(e);
            }
        }
        if runtime.cli.delay_per_page > 0 {
            tokio::time::sleep(std::time::Duration::from_secs(runtime.cli.delay_per_page)).await;
        }
    }

    if let Some(last) = last_page {
        let dir = PathBuf::from(&last.aid);
        std::fs::remove_file(dir.join(format!("{}.jpg", last.aid))).ok();
        cleanup_dir(&dir);
    }

    runtime.downloader.shutdown().await;
    println!("\n任务完成");
    Ok(())
}

async fn print_backend(downloader: &Downloader) {
    let b = downloader.resolve_backend().await;
    let name = match b {
        Backend::Native => "内置原生引擎",
        Backend::FluxDown => "FluxDown",
        Backend::Aria2 => "aria2",
        Backend::Auto => "自动",
    };
    println!("下载后端: {name}");
}

fn print_pages(info: &VInfo, show_all: bool) {
    for p in &info.pages {
        if !show_all && p.index > 5 && p.index != info.pages.len() as i32 {
            if p.index == 6 {
                println!("......");
            }
            continue;
        }
        println!(
            "P{}: [{}] [{}] [{}]",
            p.index,
            p.cid,
            p.title,
            util::format_duration(p.dur as i64, false)
        );
    }
}

fn select_pages(cli: &Cli, info: &VInfo) -> Option<Vec<String>> {
    let raw = cli.select_page.trim().trim_matches(',').to_uppercase();
    if raw.is_empty() {
        if let Some(idx) = &info.index {
            println!("自动选择你输入的集数: P{idx}");
            return Some(vec![idx.clone()]);
        }
        if let Some(p) = bbdown_core::id::query_value(&cli.url, "p") {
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
                eprintln!("分P范围解析失败: {part}, 已忽略");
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
) -> Result<()> {
    let aid = &page.aid;
    let work_dir = PathBuf::from(aid);

    let opts = PlayOptions {
        use_tv: rt.cli.use_tv_api,
        use_app: rt.cli.use_app_api,
        use_intl: rt.cli.use_intl_api,
        qn: "0".into(),
        encoding: rt
            .cli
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

    if !rt.cli.hide_streams {
        print_tracks(&tracks);
    }
    // Info-only runs stop here: no cover, subtitle or media transfers.
    if rt.cli.only_show_info {
        for v in &tracks.videos {
            if !v.base_url.is_empty() {
                println!("{}", v.base_url);
            }
        }
        for a in &tracks.audios {
            println!("{}", a.base_url);
        }
        return Ok(());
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
        let (v_index, a_index) = if rt.cli.interactive {
            pick_tracks_interactively(&tracks)
        } else {
            (0, 0)
        };
        let mut video = tracks.videos.get(v_index).cloned();
        let mut audio = tracks.audios.get(a_index).cloned();
        if rt.cli.audio_only {
            video = None;
        }
        if rt.cli.video_only {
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
    let final_path = if rt.cli.audio_only {
        let mut p = PathBuf::from(&save_path);
        p.set_extension("m4a");
        p.to_string_lossy().to_string()
    } else {
        save_path.clone()
    };

    let cover_path = work_dir.join(format!("{aid}.jpg"));
    if !rt.cli.skip_cover && !rt.cli.sub_only && !rt.cli.danmaku_only && !cover_path.exists() {
        if let Err(e) = fetch_cover(rt, info, page, &cover_path).await {
            tracing::warn!("封面下载失败: {e}");
        }
    }

    let mut subs: Vec<Subtitle> = Vec::new();
    if !rt.cli.skip_subtitle && !rt.cli.danmaku_only && !rt.cli.cover_only {
        subs = rt.client.fetch_subtitles(aid, &page.cid).await;
        if !rt.cli.keep_ai {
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

    if rt.cli.sub_only {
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
        for s in &subs {
            let from = work_dir.join(format!("{aid}.{}.{}.srt", page.cid, s.lan));
            if from.exists() {
                let to = format!("{base}.{}.srt", s.lan);
                util::ensure_dir(Path::new(&to))?;
                std::fs::copy(&from, &to).ok();
                std::fs::remove_file(&from).ok();
                println!("字幕: {to}");
            }
        }
        cleanup_dir(&work_dir);
        return Ok(());
    }

    if rt.cli.cover_only {
        let dest = PathBuf::from(&final_path).with_extension("jpg");
        copy_cover(&cover_path, &dest).await?;
        println!("封面: {}", dest.display());
        cleanup_dir(&work_dir);
        return Ok(());
    }

    if rt.cli.download_danmaku || rt.cli.danmaku_only {
        download_danmaku(rt, page, &final_path).await?;
        if rt.cli.danmaku_only {
            cleanup_dir(&work_dir);
            return Ok(());
        }
    }

    // FLV mode (legacy durl).
    if !tracks.clips.is_empty() && !tracks.dfns.is_empty() {
        return process_flv(rt, info, page, &tracks, &subs, &cover_path, &save_path).await;
    }

    if !rt.cli.skip_mux
        && Path::new(&final_path).exists()
        && std::fs::metadata(&final_path)?.len() > 0
    {
        println!("{final_path} 已存在, 跳过");
        cleanup_dir(&work_dir);
        return Ok(());
    }

    let video_path = work_dir.join(format!("{aid}.P{}.{}.mp4", page.index, page.cid));
    let audio_path = work_dir.join(format!("{aid}.P{}.{}.m4a", page.index, page.cid));

    if let Some(v) = &video {
        let url = rewrite_url(rt, &v.base_url);
        println!("开始下载视频: [{}] [{}] [{}]", v.dfn, v.res, v.codecs);
        let req = cdn_request(rt, url, &video_path)?;
        rt.downloader
            .fetch(&req, &format!("P{} 视频", page.index))
            .await?;
    }
    if let Some(a) = &audio {
        let url = rewrite_url(rt, &a.base_url);
        println!("开始下载音频: [{}]", a.codecs);
        let req = cdn_request(rt, url, &audio_path)?;
        rt.downloader
            .fetch(&req, &format!("P{} 音频", page.index))
            .await?;
    }

    let mut extras: Vec<ExtraAudio> = Vec::new();
    if let Some(bg) = tracks.background_audios.first() {
        if !bg.base_url.is_empty() && !rt.cli.video_only {
            let path = work_dir.join(format!("{aid}.P{}.background.m4a", page.index));
            println!("开始下载背景配音: [{}]", bg.codecs);
            let req = cdn_request(rt, rewrite_url(rt, &bg.base_url), &path)?;
            rt.downloader
                .fetch(&req, &format!("P{} 背景配音", page.index))
                .await?;
            extras.push(ExtraAudio {
                path,
                title: "背景音频".into(),
                person: String::new(),
            });
        }
    }
    for (i, role) in tracks.role_audios.iter().enumerate() {
        if let Some(a) = role.audios.first() {
            if a.base_url.is_empty() || rt.cli.video_only {
                continue;
            }
            let path = work_dir.join(format!("{aid}.P{}.role{i}.m4a", page.index));
            println!("开始下载配音: [{}]", role.title);
            let req = cdn_request(rt, rewrite_url(rt, &a.base_url), &path)?;
            rt.downloader
                .fetch(&req, &format!("P{} 配音", page.index))
                .await?;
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

    println!("下载完成, 开始混流...");
    if rt.cli.skip_mux {
        // Keep the raw video/audio tracks where they are; only drop sidecars.
        std::fs::remove_file(&cover_path).ok();
        for s in &subs {
            std::fs::remove_file(work_dir.join(format!("{aid}.{}.{}.srt", page.cid, s.lan))).ok();
        }
        println!("已跳过混流, 原始文件保留于: {}", work_dir.display());
        return Ok(());
    }

    let mut points = rt.client.fetch_points(aid, &page.cid).await;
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
        simply: rt.cli.simply_mux,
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
        audio_only: rt.cli.audio_only,
        video_only: rt.cli.video_only,
        hevc: video.as_ref().map(|v| v.codecs == "HEVC").unwrap_or(false),
    };

    bbdown_mux::mux(&request).await?;
    println!("混流完成: {final_path}");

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
    Ok(())
}

async fn process_flv(
    rt: &Runtime,
    info: &VInfo,
    page: &Page,
    tracks: &ParsedTracks,
    subs: &[Subtitle],
    cover_path: &Path,
    save_path: &str,
) -> Result<()> {
    let aid = &page.aid;
    let work_dir = PathBuf::from(aid);
    if !rt.cli.skip_mux && Path::new(save_path).exists() && std::fs::metadata(save_path)?.len() > 0
    {
        println!("{save_path} 已存在, 跳过");
        cleanup_dir(&work_dir);
        return Ok(());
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
        println!("下载分段 {}/{}", i + 1, tracks.clips.len());
        let req = cdn_request(rt, rewrite_url(rt, url), &path)?;
        rt.downloader
            .fetch(&req, &format!("P{} 分段{}", page.index, i + 1))
            .await?;
        segments.push(path);
    }

    // With `--skip-mux` no metadata/cover/subtitle pass happens. Segments are
    // still concatenated losslessly when ffmpeg exists; otherwise they are kept
    // as-is instead of failing after the whole download.
    let Some(ffmpeg) = rt.ffmpeg.clone() else {
        if rt.cli.skip_mux {
            println!(
                "已保留 {} 个原始分段（未找到 ffmpeg，跳过拼接）: {}",
                segments.len(),
                work_dir.display()
            );
            return Ok(());
        }
        bail!("ffmpeg 不可用");
    };
    let ts = work_dir.join(format!("{aid}.P{}.{}.ts", page.index, page.cid));
    println!("合并分段...");
    bbdown_mux::concat_segments(&ffmpeg, &segments, &ts).await?;
    for s in &segments {
        std::fs::remove_file(s).ok();
    }
    if rt.cli.skip_mux {
        println!("已保留原始分段拼接: {}", ts.display());
        return Ok(());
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
        simply: rt.cli.simply_mux,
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
        out: PathBuf::from(&save_path),
        meta,
        audio_only: rt.cli.audio_only,
        video_only: rt.cli.video_only,
        hevc: tracks
            .videos
            .first()
            .map(|v| v.codecs == "HEVC")
            .unwrap_or(false),
    };
    bbdown_mux::mux(&request).await?;
    std::fs::remove_file(&ts).ok();
    println!("混流完成: {save_path}");
    cleanup_dir(&work_dir);
    Ok(())
}

fn sort_tracks(rt: &Runtime, tracks: &mut ParsedTracks) {
    let dfn = parse_priority(&rt.cli.dfn_priority);
    let enc = parse_priority(&rt.cli.encoding_priority);
    api::sort_videos(&mut tracks.videos, &dfn, &enc, rt.cli.video_ascending);
    api::sort_audio(&mut tracks.audios, &enc, rt.cli.audio_ascending);
    let mut bg = tracks.background_audios.clone();
    api::sort_audio(&mut bg, &enc, rt.cli.audio_ascending);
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

fn print_tracks(tracks: &ParsedTracks) {
    if !tracks.videos.is_empty() {
        println!("共计 {} 条视频流:", tracks.videos.len());
        for (i, v) in tracks.videos.iter().enumerate() {
            println!(
                "  {i}. [{}] [{}] [{}] [{}] [{} kbps] [~{}]",
                v.dfn,
                v.res,
                v.codecs,
                v.fps,
                v.bandwidth,
                util::format_file_size(estimate_size(v.dur, v.bandwidth, v.size))
            );
        }
    }
    if !tracks.audios.is_empty() {
        println!("共计 {} 条音频流:", tracks.audios.len());
        for (i, a) in tracks.audios.iter().enumerate() {
            println!("  {i}. [{}] [{} kbps]", a.codecs, a.bandwidth);
        }
    }
}

fn pick_tracks_interactively(tracks: &ParsedTracks) -> (usize, usize) {
    let mut v = 0usize;
    let mut a = 0usize;
    if !tracks.videos.is_empty() {
        println!("请选择视频流序号 (默认 0): ");
        if let Some(n) = read_index(tracks.videos.len()) {
            v = n;
        }
    }
    if !tracks.audios.is_empty() {
        println!("请选择音频流序号 (默认 0): ");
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
    if rt.cli.use_tv_api {
        "TV".into()
    } else if rt.cli.use_app_api {
        "APP".into()
    } else if rt.cli.use_intl_api {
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

fn cdn_request(rt: &Runtime, url: String, dest: &Path) -> Result<FetchRequest> {
    let mut req = FetchRequest::new(url.clone(), dest.to_path_buf());
    req.force_http = !rt.cli.no_force_http;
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

fn rewrite_url(rt: &Runtime, url: &str) -> String {
    let upos = &rt.cli.upos_host;
    if !upos.is_empty() {
        let re = Regex::new(r"://[^/]+/").expect("static regex");
        return re.replace(url, format!("://{upos}/")).to_string();
    }
    if !rt.cli.allow_pcdn {
        let re = Regex::new(r"://[^/]+:\d+/").expect("static regex");
        if re.is_match(url) {
            println!("检测到 PCDN 源, 替换为 {BACKUP_HOST}");
            return re.replace(url, format!("://{BACKUP_HOST}/")).to_string();
        }
    }
    if !rt.cli.no_force_replace_host && !rt.client.area.is_empty() && url.contains("akamaized.net")
    {
        let re = Regex::new(r"://[^/]+/").expect("static regex");
        return re.replace(url, format!("://{BACKUP_HOST}/")).to_string();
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
    println!("正在下载弹幕...");
    let xml = rt.client.danmaku_xml(&page.cid).await?;
    let xml_path = PathBuf::from(save_path).with_extension("xml");
    let ass_path = PathBuf::from(save_path).with_extension("ass");
    std::fs::write(&xml_path, &xml).ok();
    let items = danmaku::parse_xml(&xml).unwrap_or_default();
    if items.is_empty() {
        println!("当前视频没有弹幕");
        std::fs::remove_file(&xml_path).ok();
        return Ok(());
    }
    danmaku::save_ass(&items, &ass_path)?;
    println!("弹幕已保存: {}", ass_path.display());
    Ok(())
}

fn cleanup_dir(dir: &Path) {
    if dir.exists() && std::fs::read_dir(dir).map(|d| d.count()).unwrap_or(1) == 0 {
        std::fs::remove_dir(dir).ok();
    }
}

fn data_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from("."))
}

fn load_credential(explicit: &str, file: &str) -> String {
    if !explicit.is_empty() {
        return explicit.to_string();
    }
    let path = data_dir().join(file);
    std::fs::read_to_string(path)
        .map(|s| s.trim().trim_start_matches("access_token=").to_string())
        .unwrap_or_default()
}

/// Decide which access token the client should carry. An explicit `-t` always
/// wins. `bbdown logintv` persists `BBDownTV.data`; that token is only picked up
/// for TV requests (`-T`), mirroring how the web cookie file only feeds WEB.
fn resolve_access_token(explicit: &str, use_tv: bool, tv_file_token: &str) -> String {
    if !explicit.trim().is_empty() {
        return explicit.trim().to_string();
    }
    if use_tv {
        return tv_file_token.trim().to_string();
    }
    String::new()
}

fn archive_path() -> PathBuf {
    data_dir().join("BBDown.archives")
}

fn archive_contains(aid: &str) -> bool {
    std::fs::read_to_string(archive_path())
        .map(|s| s.split('|').any(|x| x == aid))
        .unwrap_or(false)
}

fn archive_append(aid: &str) {
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(archive_path())
    {
        let _ = write!(f, "{aid}|");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[test]
    fn access_token_resolution() {
        assert_eq!(
            resolve_access_token("explicit", true, "from-file"),
            "explicit",
            "explicit -t beats the TV file"
        );
        assert_eq!(resolve_access_token("", true, "from-file"), "from-file");
        assert_eq!(resolve_access_token("", false, "from-file"), "");
        assert_eq!(resolve_access_token("   ", true, "from-file"), "from-file");
        assert_eq!(resolve_access_token("", true, ""), "");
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
        let mut cli = Cli::try_parse_from(["bbdown", "url"]).unwrap();
        assert!(select_pages(&cli, &info).is_none());
        cli.select_page = "ALL".into();
        assert!(select_pages(&cli, &info).is_none());
        cli.select_page = "3-5,LAST".into();
        let sel = select_pages(&cli, &info).unwrap();
        assert_eq!(sel, vec!["3", "4", "5", "10"]);
        cli.select_page = "1,3".into();
        let sel = select_pages(&cli, &info).unwrap();
        assert_eq!(sel, vec!["1", "3"]);
        // Reverse ranges expand ascending; items survive trimming.
        cli.select_page = " 7-5 , 2 ".into();
        let sel = select_pages(&cli, &info).unwrap();
        assert_eq!(sel, vec!["5", "6", "7", "2"]);
        // A malformed range is skipped rather than widening to every page.
        cli.select_page = "x-y".into();
        assert!(select_pages(&cli, &info).is_none());
        cli.select_page = "x-y,4".into();
        let sel = select_pages(&cli, &info).unwrap();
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
}
