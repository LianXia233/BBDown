//! ffmpeg wrapper: muxing audio/video/subtitles/cover/chapters, FLV concatenation.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use tokio::process::Command;

#[derive(Debug, Clone)]
pub struct Chapter {
    pub title: String,
    pub start_ms: i64,
    pub end_ms: i64,
}

#[derive(Debug, Clone)]
pub struct ExtraAudio {
    pub path: PathBuf,
    pub title: String,
    pub person: String,
}

#[derive(Debug, Clone)]
pub struct SubFile {
    pub path: PathBuf,
    pub lang: String,
    pub title: String,
}

#[derive(Debug, Clone, Default)]
pub struct Meta {
    pub title: String,
    pub desc: String,
    pub album: String,
    pub artist: String,
    pub comment: String,
    pub creation_time: Option<String>,
    /// Skip descriptive metadata (upstream `--simply-mux`).
    pub simply: bool,
}

#[derive(Debug, Clone)]
pub struct MuxRequest {
    pub ffmpeg: PathBuf,
    pub video: Option<PathBuf>,
    pub audio: Option<PathBuf>,
    pub extras: Vec<ExtraAudio>,
    pub cover: Option<PathBuf>,
    pub subs: Vec<SubFile>,
    pub chapters: Vec<Chapter>,
    pub out: PathBuf,
    pub meta: Meta,
    pub audio_only: bool,
    pub video_only: bool,
    /// Needed for `hvc1` tagging on macOS.
    pub hevc: bool,
}

pub async fn mux(req: &MuxRequest) -> Result<()> {
    let mut video = req.video.clone().filter(|p| p.exists());
    let mut audio = req.audio.clone().filter(|p| p.exists());
    if req.audio_only {
        video = None;
    }
    if req.video_only {
        audio = None;
    }

    if video.is_none() && audio.is_none() && req.extras.is_empty() {
        bail!("没有可混流的输入文件");
    }
    if let Some(parent) = req.out.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).ok();
        }
    }

    let mut args: Vec<OsString> = vec!["-loglevel".into(), "warning".into(), "-y".into()];

    let mut inputs: Vec<PathBuf> = Vec::new();
    if let Some(v) = &video {
        inputs.push(v.clone());
    }
    if let Some(a) = &audio {
        inputs.push(a.clone());
    }
    for e in &req.extras {
        if e.path.exists() {
            inputs.push(e.path.clone());
        }
    }
    let cover_idx = if let Some(c) = req.cover.as_ref().filter(|p| p.exists()) {
        inputs.push(c.clone());
        Some(inputs.len() - 1)
    } else {
        None
    };
    let sub_start = inputs.len();
    for s in &req.subs {
        if s.path.exists()
            && std::fs::metadata(&s.path)
                .map(|m| m.len() > 0)
                .unwrap_or(false)
        {
            inputs.push(s.path.clone());
        }
    }
    let sub_count = inputs.len() - sub_start;

    let chapters_idx = if !req.chapters.is_empty() {
        let meta_path = req.out.with_extension("chapters.txt");
        std::fs::write(&meta_path, chapters_text(&req.chapters))?;
        inputs.push(meta_path);
        Some(inputs.len() - 1)
    } else {
        None
    };

    for input in &inputs {
        args.push("-i".into());
        args.push(input.as_os_str().to_owned());
    }
    for i in 0..inputs.len() {
        args.push("-map".into());
        args.push(i.to_string().into());
    }
    if let Some(idx) = chapters_idx {
        args.push("-map_chapters".into());
        args.push(idx.to_string().into());
    }

    // Cover art is the last mapped video stream.
    if cover_idx.is_some() && !req.audio_only {
        args.push("-disposition:v:1".into());
        args.push("attached_pic".into());
    } else if cover_idx.is_some() {
        args.push("-disposition:v:0".into());
        args.push("attached_pic".into());
    }

    // Extra audio stream titles.
    let base_audio_streams = if audio.is_some() { 1 } else { 0 };
    for (i, e) in req.extras.iter().enumerate() {
        if !e.path.exists() {
            continue;
        }
        if !e.title.is_empty() {
            args.push(format!("-metadata:s:a:{}", base_audio_streams + i).into());
            args.push(format!("title={}", e.title).into());
        }
        if !e.person.is_empty() {
            args.push(format!("-metadata:s:a:{}", base_audio_streams + i).into());
            args.push(format!("artist={}", e.person).into());
        }
    }
    for (i, s) in req.subs.iter().enumerate() {
        if i >= sub_count {
            break;
        }
        args.push(format!("-metadata:s:s:{i}").into());
        args.push(format!("language={}", s.lang).into());
        if !s.title.is_empty() {
            args.push(format!("-metadata:s:s:{i}").into());
            args.push(format!("title={}", s.title).into());
        }
    }

    if !req.meta.simply {
        let m = &req.meta;
        let title = if m.album.is_empty() {
            &m.title
        } else {
            &m.album
        };
        push_meta(&mut args, "title", title);
        push_meta(&mut args, "comment", &m.comment);
        push_meta(&mut args, "description", &m.desc);
        push_meta(&mut args, "artist", &m.artist);
        if !m.album.is_empty() {
            push_meta(&mut args, "album", &m.title);
        }
        if let Some(t) = &m.creation_time {
            push_meta(&mut args, "creation_time", t);
        }
    }

    args.push("-c:v".into());
    args.push("copy".into());
    args.push("-c:a".into());
    args.push("copy".into());
    if sub_count > 0 {
        args.push("-c:s".into());
        args.push("mov_text".into());
    }
    if req.audio_only {
        args.push("-vn".into());
    }
    if req.hevc && cfg!(target_os = "macos") {
        args.push("-tag:v:0".into());
        args.push("hvc1".into());
    }
    args.push("-movflags".into());
    args.push("faststart".into());
    args.push("-strict".into());
    args.push("-2".into());
    args.push("-f".into());
    args.push("mp4".into());
    args.push(req.out.as_os_str().to_owned());

    run_ffmpeg(&req.ffmpeg, &args).await?;

    let size = std::fs::metadata(&req.out).map(|m| m.len()).unwrap_or(0);
    if size == 0 {
        bail!("混流输出为空: {}", req.out.display());
    }
    Ok(())
}

fn push_meta(args: &mut Vec<OsString>, key: &str, value: &str) {
    if value.is_empty() {
        return;
    }
    args.push("-metadata".into());
    args.push(format!("{key}={value}").into());
}

fn chapters_text(chapters: &[Chapter]) -> String {
    let mut out = String::from(";FFMETADATA1\n");
    for c in chapters {
        out.push_str("[CHAPTER]\nTIMEBASE=1/1000\n");
        out.push_str(&format!("START={}\nEND={}\n", c.start_ms, c.end_ms));
        out.push_str(&format!(
            "title={}\n\n",
            c.title.replace('\n', " ").replace('=', "\\=")
        ));
    }
    out
}

/// Concatenate FLV / HLS segments into a single MPEG-TS file via ffmpeg.
pub async fn concat_segments(ffmpeg: &Path, segments: &[PathBuf], ts_out: &Path) -> Result<()> {
    if segments.is_empty() {
        bail!("没有可合并的分段");
    }
    if segments.len() == 1 {
        tokio::fs::copy(&segments[0], ts_out).await?;
        return Ok(());
    }
    let list = ts_out.with_extension("list.txt");
    let mut content = String::new();
    for s in segments {
        let escaped = s.to_string_lossy().replace('\'', "'\\''");
        content.push_str(&format!("file '{escaped}'\n"));
    }
    std::fs::write(&list, content)?;

    let args: Vec<OsString> = vec![
        "-loglevel".into(),
        "warning".into(),
        "-y".into(),
        "-f".into(),
        "concat".into(),
        "-safe".into(),
        "0".into(),
        "-i".into(),
        list.as_os_str().to_owned(),
        "-c".into(),
        "copy".into(),
        "-f".into(),
        "mpegts".into(),
        ts_out.as_os_str().to_owned(),
    ];
    let result = run_ffmpeg(ffmpeg, &args).await;
    std::fs::remove_file(&list).ok();
    result
}

async fn run_ffmpeg(exe: &Path, args: &[OsString]) -> Result<()> {
    tracing::debug!("ffmpeg {:?}", args);
    let output = Command::new(exe)
        .args(args)
        .output()
        .await
        .with_context(|| format!("无法运行 ffmpeg: {}", exe.display()))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let tail: String = stderr
            .chars()
            .rev()
            .take(2000)
            .collect::<String>()
            .chars()
            .rev()
            .collect();
        bail!("ffmpeg 退出码 {:?}: {tail}", output.status.code());
    }
    Ok(())
}

/// Detect Dolby Vision capable ffmpeg (libavutil >= 57.17 or newer).
pub async fn supports_dovi(exe: &Path) -> bool {
    let Ok(out) = Command::new(exe).arg("-version").output().await else {
        return false;
    };
    let text = String::from_utf8_lossy(&out.stdout);
    let Some(line) = text.lines().find(|l| l.contains("libavutil")) else {
        return false;
    };
    let nums: Vec<i64> = line
        .split(|c: char| !c.is_ascii_digit())
        .filter(|s| !s.is_empty())
        .filter_map(|s| s.parse().ok())
        .collect();
    match nums.as_slice() {
        [major, minor, ..] => *major > 57 || (*major == 57 && *minor >= 17),
        _ => false,
    }
}
