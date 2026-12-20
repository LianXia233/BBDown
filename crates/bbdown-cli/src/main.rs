//! `bbdown` — Rust/Tokio rewrite of BBDown (WEB + TV playurl, DASH/FLV).

mod app;
mod compat;
mod login;
mod serve;

use std::path::PathBuf;

use clap::Parser;

/// BBDown.rs — a fast Bilibili downloader built on Tokio.
#[derive(Parser, Debug, Clone)]
#[command(
    name = "bbdown",
    version,
    about = "BBDown.rs: 哔哩哔哩下载器 (Rust + Tokio)",
    disable_help_subcommand = true
)]
pub struct Cli {
    /// 视频地址或 av/bv/BV/ep/ss/md/cheese/ep
    pub url: String,

    /// 选择分P: 8 / 1,2 / 3-5 / ALL / LAST / 3,5,LATEST
    #[arg(
        short = 'p',
        long = "select-page",
        short_alias = 'P',
        default_value = ""
    )]
    pub select_page: String,

    /// 单P文件名模板
    #[arg(short = 'F', long = "file-pattern", default_value = "")]
    pub file_pattern: String,

    /// 多P文件名模板
    #[arg(short = 'M', long = "multi-file-pattern", default_value = "")]
    pub multi_file_pattern: String,

    /// 清晰度优先级, 逗号分隔 (如 "8K 超高清,1080P 高码率")
    #[arg(short = 'q', long = "dfn-priority", default_value = "")]
    pub dfn_priority: String,

    /// 编码优先级, 逗号分隔 (如 "hevc,av1,avc,flac,eac3,m4a")
    #[arg(short = 'e', long = "encoding-priority", default_value = "")]
    pub encoding_priority: String,

    /// 仅解析, 不下载
    #[arg(long = "only-show-info", short = 'i')]
    pub only_show_info: bool,

    /// 不打印可用流列表
    #[arg(long = "hide-streams")]
    pub hide_streams: bool,

    /// 展示全部分P标题
    #[arg(long = "show-all")]
    pub show_all: bool,

    /// 交互式选择轨道
    #[arg(long = "interactive")]
    pub interactive: bool,

    /// 仅下载音频
    #[arg(long = "audio-only", conflicts_with = "video_only")]
    pub audio_only: bool,

    /// 仅下载视频
    #[arg(long = "video-only")]
    pub video_only: bool,

    /// 跳过混流
    #[arg(long = "skip-mux")]
    pub skip_mux: bool,

    /// 跳过字幕
    #[arg(long = "skip-subtitle")]
    pub skip_subtitle: bool,

    /// 跳过封面
    #[arg(long = "skip-cover")]
    pub skip_cover: bool,

    /// 仅下载字幕
    #[arg(long = "sub-only")]
    pub sub_only: bool,

    /// 仅下载弹幕
    #[arg(long = "danmaku-only")]
    pub danmaku_only: bool,

    /// 仅下载封面
    #[arg(long = "cover-only")]
    pub cover_only: bool,

    /// 下载弹幕 (xml + ass)
    #[arg(long = "download-danmaku", short = 'd')]
    pub download_danmaku: bool,

    /// 保留 AI 生成字幕 (默认跳过)
    #[arg(long = "keep-ai")]
    pub keep_ai: bool,

    /// 精简混流 (不写入标题/简介等元数据)
    #[arg(long = "simply-mux")]
    pub simply_mux: bool,

    /// Cookie 字符串
    #[arg(short = 'c', long = "cookie", default_value = "")]
    pub cookie: String,

    /// TV/APP 接口 access_token
    #[arg(long = "access-token", short = 't', default_value = "")]
    pub access_token: String,

    /// 指定 User-Agent
    #[arg(short = 'u', long = "user-agent", default_value = "")]
    pub user_agent: String,

    /// 工作目录
    #[arg(long = "work-dir", default_value = "")]
    pub work_dir: String,

    /// ffmpeg 路径
    #[arg(long = "ffmpeg-path", default_value = "")]
    pub ffmpeg_path: String,

    /// 分P之间间隔(秒)
    #[arg(long = "delay-per-page", default_value_t = 0)]
    pub delay_per_page: u64,

    /// 记录已下载的 aid, 下次自动跳过
    #[arg(long = "save-archives-to-file")]
    pub save_archives: bool,

    /// 使用 TV 端接口解析 (可获取更高画质)
    #[arg(long = "use-tv-api", short = 'T')]
    pub use_tv_api: bool,

    /// 使用 APP 端 gRPC 接口解析 (需要 access_token)
    #[arg(long = "use-app-api", short = 'A')]
    pub use_app_api: bool,

    /// 使用国际版(东南亚)接口解析
    #[arg(long = "use-intl-api", short = 'I')]
    pub use_intl_api: bool,

    /// 不把 https 替换为 http
    #[arg(long = "no-force-http")]
    pub no_force_http: bool,

    /// 允许使用 PCDN 域名
    #[arg(long = "allow-pcdn")]
    pub allow_pcdn: bool,

    /// 自定义 upos 下载域名
    #[arg(long = "upos-host", default_value = "")]
    pub upos_host: String,

    /// 关闭强制替换下载域名
    #[arg(long = "no-force-replace-host")]
    pub no_force_replace_host: bool,

    /// 下载后端: auto / native / fluxdown / aria2
    #[arg(long = "downloader", default_value = "auto")]
    pub downloader: String,

    /// FluxDown 管理 API 地址 (默认 http://127.0.0.1:17800，可带旧版 /jsonrpc 后缀)
    #[arg(long = "fluxdown-url", default_value = "")]
    pub fluxdown_url: String,

    /// FluxDown 访问密钥 (也可用 FLUXDOWN_TOKEN 环境变量)
    #[arg(long = "fluxdown-token", default_value = "")]
    pub fluxdown_token: String,

    /// 内置 FluxDown 无头/CLI 版本可执行文件 (fluxdown-agent)
    #[arg(long = "fluxdown-bin", default_value = "")]
    pub fluxdown_bin: String,

    /// 内置 FluxDown 的数据目录 (默认 ~/.cache/bbdown/fluxdown)
    #[arg(long = "fluxdown-data-dir", default_value = "")]
    pub fluxdown_data_dir: String,

    /// 即使使用 auto 后端，也在 FluxDown 不可达时自动拉起内置实例
    #[arg(long = "fluxdown-autostart")]
    pub fluxdown_autostart: bool,

    /// 强制内置 FluxDown 以独立实例运行：自动分配回环端口、独立数据目录与临时令牌，
    /// 不复用也不会干扰用户单独运行的 FluxDown
    #[arg(long = "fluxdown-isolated")]
    pub fluxdown_isolated: bool,

    /// aria2 RPC 地址
    #[arg(long = "aria2-url", default_value = "http://127.0.0.1:6800/jsonrpc")]
    pub aria2_url: String,

    /// aria2 RPC secret
    #[arg(long = "aria2-token", default_value = "")]
    pub aria2_token: String,

    /// 并发分片数
    #[arg(long = "concurrency", default_value_t = 8)]
    pub concurrency: usize,

    /// 分片大小 (MiB)
    #[arg(long = "chunk-size", default_value_t = 16)]
    pub chunk_size: u64,

    /// 混流音频语言代码 (如 chi / jpn)
    #[arg(long = "language", default_value = "")]
    pub language: String,

    /// API host (默认 api.bilibili.com)
    #[arg(long = "host", default_value = "")]
    pub host: String,

    /// 番剧 API host
    #[arg(long = "ep-host", default_value = "")]
    pub ep_host: String,

    /// TV API host
    #[arg(long = "tv-host", default_value = "")]
    pub tv_host: String,

    /// BiliPlus area (hk/tw/th)
    #[arg(long = "area", default_value = "")]
    pub area: String,

    /// 已弃用：统一使用 ffmpeg，忽略该开关
    #[arg(long = "use-mp4box")]
    pub use_mp4box: bool,

    /// 已弃用：等价于 --downloader aria2
    #[arg(long = "use-aria2c", short = 'a')]
    pub use_aria2c: bool,

    /// 已弃用：aria2 通过 JSON-RPC 运行，额外命令行参数被忽略
    #[arg(long = "aria2c-args", default_value = "")]
    pub aria2c_args: String,

    /// 已弃用：aria2 RPC 地址请用 --aria2-url
    #[arg(long = "aria2c-path", default_value = "")]
    pub aria2c_path: String,

    /// 已弃用：统一使用 ffmpeg 混流
    #[arg(long = "mp4box-path", default_value = "")]
    pub mp4box_path: String,

    /// 已弃用：aria2 RPC 不支持命令行代理，请配置 aria2 自身
    #[arg(long = "aria2c-proxy", default_value = "")]
    pub aria2c_proxy: String,

    /// 兼容旧参数：等同于默认的多分片下载
    #[arg(long = "multi-thread", num_args = 0..=1, default_missing_value = "true")]
    pub multi_thread: Option<String>,

    /// 强制 https 改成 http（与 --no-force-http 相反）
    #[arg(long = "force-http")]
    pub force_http: bool,

    /// 兼容旧参数：目前固定输出 xml 与 ass
    #[arg(long = "download-danmaku-formats", default_value = "")]
    pub download_danmaku_formats: String,

    /// 兼容旧参数：跳过 AI 字幕（默认行为）
    #[arg(long = "skip-ai")]
    pub skip_ai: bool,

    /// 兼容旧参数：视频码率升序
    #[arg(long = "video-ascending")]
    pub video_ascending: bool,

    /// 兼容旧参数：音频码率升序
    #[arg(long = "audio-ascending")]
    pub audio_ascending: bool,

    /// 兼容旧参数：码率升序
    #[arg(long = "bandwith-ascending")]
    pub bandwith_ascending: bool,

    /// 兼容旧参数：只保留 HEVC
    #[arg(long = "only-hevc")]
    pub only_hevc: bool,

    /// 兼容旧参数：只保留 AVC
    #[arg(long = "only-avc")]
    pub only_avc: bool,

    /// 兼容旧参数：只保留 AV1
    #[arg(long = "only-av1")]
    pub only_av1: bool,

    /// 兼容旧参数：文件名追加清晰度
    #[arg(long = "add-dfn-subfix")]
    pub add_dfn_subfix: bool,

    /// 兼容旧参数：分P序号不补零（当前默认即不补零）
    #[arg(long = "no-padding-page-num")]
    pub no_padding_page_num: bool,

    /// 调试日志
    #[arg(long = "debug", short = 'D')]
    pub debug: bool,

    /// 读取指定的配置文件
    #[arg(long = "config-file", default_value = "")]
    pub config_file: String,
}

/// Merge `BBDown.config` into argv, letting CLI arguments win.
fn expand_config(mut argv: Vec<String>) -> Vec<String> {
    let explicit = argv
        .iter()
        .position(|a| a == "--config-file")
        .and_then(|i| argv.get(i + 1).cloned())
        .filter(|p| !p.is_empty())
        .map(PathBuf::from);

    let candidates: Option<PathBuf> = explicit.or_else(|| {
        let cwd = std::env::current_dir()
            .ok()
            .map(|d| d.join("BBDown.config"));
        match cwd.filter(|p| p.exists()) {
            Some(p) => Some(p),
            None => std::env::current_exe()
                .ok()
                .and_then(|p| p.parent().map(|d| d.join("BBDown.config"))),
        }
    });

    let Some(path) = candidates else {
        return argv;
    };
    let Ok(text) = std::fs::read_to_string(&path) else {
        return argv;
    };

    let mut extra: Vec<(String, Vec<String>)> = Vec::new();
    for line in text.lines() {
        let t = line.trim();
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        let (flag, value) = match t.split_once(' ') {
            Some((f, v)) => (f.trim().to_string(), vec![v.trim().to_string()]),
            None => (t.to_string(), Vec::new()),
        };
        if !flag.starts_with('-') {
            continue;
        }
        let already = argv.iter().any(|a| {
            a == &flag
                || a.starts_with(&format!("{flag}="))
                || (flag.starts_with("--") && a == &flag[2..])
        });
        if !already {
            extra.push((flag, value));
        }
    }

    let mut merged: Vec<String> = vec![argv.remove(0)];
    for (flag, value) in extra {
        merged.push(flag);
        merged.extend(value);
    }
    merged.extend(argv);
    merged
}

async fn run() -> anyhow::Result<()> {
    let argv: Vec<String> = std::env::args().collect();
    if let Some(cmd) = argv.get(1).filter(|a| login::is_login_command(a)) {
        tracing_subscriber::fmt()
            .with_target(false)
            .compact()
            .init();
        return login::run(cmd).await;
    }
    if argv.get(1).map(String::as_str) == Some("serve") {
        tracing_subscriber::fmt()
            .with_target(false)
            .compact()
            .init();
        let mut listen = "127.0.0.1:23333".to_string();
        let mut i = 2;
        while i < argv.len() {
            if argv[i] == "--listen" || argv[i] == "-l" {
                if let Some(v) = argv.get(i + 1) {
                    listen = v.clone();
                }
                i += 2;
            } else {
                i += 1;
            }
        }
        return serve::run(&listen).await;
    }
    let mut cli = Cli::parse_from(expand_config(argv));
    compat::apply(&mut cli);

    let level = if cli.debug { "debug" } else { "info" };
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new(level)),
        )
        .with_target(false)
        .compact()
        .init();

    app::run(cli).await
}

#[tokio::main]
async fn main() {
    if let Err(e) = run().await {
        eprintln!("\n错误: {e:#}");
        std::process::exit(1);
    }
}
