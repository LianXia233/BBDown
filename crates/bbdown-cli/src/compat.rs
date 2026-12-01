//! Compatibility shims for options that existed in the C# CLI.

use crate::Cli;

pub fn apply(cli: &mut Cli) {
    if cli.use_aria2c && cli.downloader == "auto" {
        cli.downloader = "aria2".into();
    }
    if cli.use_mp4box {
        eprintln!("提示: --use-mp4box 已弃用，本版本统一使用 ffmpeg 混流");
    }
    if !cli.aria2c_args.is_empty() || !cli.aria2c_proxy.is_empty() {
        eprintln!("提示: aria2 通过 JSON-RPC 调用，--aria2c-args/--aria2c-proxy 已忽略");
    }
    if cli.force_http {
        cli.no_force_http = false;
    }
    if cli.skip_ai {
        cli.keep_ai = false;
    }
    if cli.bandwith_ascending {
        cli.video_ascending = true;
        cli.audio_ascending = true;
    }
    for (flag, codec) in [
        (cli.only_hevc, "hevc"),
        (cli.only_avc, "avc"),
        (cli.only_av1, "av1"),
    ] {
        if flag && cli.encoding_priority.is_empty() {
            cli.encoding_priority = codec.to_string();
        }
    }
    if cli.add_dfn_subfix {
        if cli.file_pattern.is_empty() {
            cli.file_pattern = "<videoTitle>[<dfn>]".into();
        }
        if cli.multi_file_pattern.is_empty() {
            cli.multi_file_pattern = "<videoTitle>/[P<pageNumber>]<pageTitle>[<dfn>]".into();
        }
    }
}
