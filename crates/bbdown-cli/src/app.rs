//! CLI front-end for the shared `bbdown-engine` pipeline.
//!
//! All download logic lives in `bbdown-engine`; this module only maps parsed
//! CLI flags onto [`JobConfig`] and prints the engine's log events.

use std::sync::Arc;

use anyhow::{bail, Result};
use bbdown_engine::{Event, JobConfig};

use crate::Cli;

pub async fn run(cli: Cli) -> Result<()> {
    let cfg = to_job_config(&cli);
    let outcome = bbdown_engine::run_job(
        cfg,
        Arc::new(|event| {
            if let Event::Log(line) = event {
                println!("{line}");
            }
        }),
    )
    .await?;
    if !outcome.success {
        bail!("{} 个分P处理失败", outcome.failed);
    }
    Ok(())
}

pub fn to_job_config(cli: &Cli) -> JobConfig {
    JobConfig {
        url: cli.url.clone(),
        select_page: cli.select_page.clone(),
        file_pattern: cli.file_pattern.clone(),
        multi_file_pattern: cli.multi_file_pattern.clone(),
        dfn_priority: cli.dfn_priority.clone(),
        encoding_priority: cli.encoding_priority.clone(),
        only_show_info: cli.only_show_info,
        hide_streams: cli.hide_streams,
        show_all: cli.show_all,
        interactive: cli.interactive,
        audio_only: cli.audio_only,
        video_only: cli.video_only,
        skip_mux: cli.skip_mux,
        skip_subtitle: cli.skip_subtitle,
        skip_cover: cli.skip_cover,
        sub_only: cli.sub_only,
        danmaku_only: cli.danmaku_only,
        cover_only: cli.cover_only,
        download_danmaku: cli.download_danmaku,
        keep_ai: cli.keep_ai,
        simply_mux: cli.simply_mux,
        cookie: cli.cookie.clone(),
        access_token: cli.access_token.clone(),
        user_agent: cli.user_agent.clone(),
        work_dir: cli.work_dir.clone(),
        ffmpeg_path: cli.ffmpeg_path.clone(),
        delay_per_page: cli.delay_per_page,
        save_archives: cli.save_archives,
        use_tv_api: cli.use_tv_api,
        use_app_api: cli.use_app_api,
        use_intl_api: cli.use_intl_api,
        no_force_http: cli.no_force_http,
        allow_pcdn: cli.allow_pcdn,
        upos_host: cli.upos_host.clone(),
        no_force_replace_host: cli.no_force_replace_host,
        downloader: cli.downloader.clone(),
        fluxdown_url: cli.fluxdown_url.clone(),
        fluxdown_token: cli.fluxdown_token.clone(),
        fluxdown_bin: cli.fluxdown_bin.clone(),
        fluxdown_data_dir: cli.fluxdown_data_dir.clone(),
        fluxdown_autostart: cli.fluxdown_autostart,
        fluxdown_isolated: cli.fluxdown_isolated,
        aria2_url: cli.aria2_url.clone(),
        aria2_token: cli.aria2_token.clone(),
        concurrency: cli.concurrency,
        chunk_size: cli.chunk_size,
        language: cli.language.clone(),
        host: cli.host.clone(),
        ep_host: cli.ep_host.clone(),
        tv_host: cli.tv_host.clone(),
        area: cli.area.clone(),
        video_ascending: cli.video_ascending,
        audio_ascending: cli.audio_ascending,
        data_dir: String::new(),
        report_progress: false,
    }
}
