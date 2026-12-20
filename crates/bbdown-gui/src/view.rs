//! GPUI desktop view for BBDown (Windows).
//!
//! One window, white frosted-glass (light acrylic) theme, three areas:
//! configuration & queue on the left, live log stream on the right. All heavy work runs on a shared Tokio
//! runtime and reports back through an unbounded channel.

use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use gpui::prelude::*;
use gpui::{
    actions, div, img, px, rgb, rgba, size, AnyElement, App, Bounds, Context, Div, ElementId,
    Focusable, FontWeight, ObjectFit, Render, SharedString, Stateful, TitlebarOptions, Window,
    WindowBackgroundAppearance, WindowBounds, WindowOptions,
};
use gpui_platform::application;

use bbdown_core::qr_login::QrPoll;
use bbdown_core::util::format_file_size;
use bbdown_engine::{Event, InfoSummary, JobConfig, JobOutcome, Preview};

use crate::config::{
    self, config_dir, GuiConfig, API_PRESETS, BACKEND_PRESETS, ENCODING_PRESETS, QUALITY_PRESETS,
};
use crate::text_input::TextInput;

// ---- White frosted-glass theme (light acrylic) ----
// Surfaces use RGBA hex (0xRRGGBBAA). The window itself is rendered with
// `WindowBackgroundAppearance::Blurred` (DWM acrylic), and these translucent
// white layers sit on top to give a soft frosted-glass look.
/// Translucent white scrim over the blurred desktop behind the window.
const GLASS_BG: u32 = 0xf6f8fcb0;
const HEADER_BG: u32 = 0xffffff5c;
const PANEL: u32 = 0xffffffa6;
const CARD: u32 = 0xffffffc4;
const INPUT_BG: u32 = 0xf4f6fbcc;
const BORDER: u32 = 0x0f172a22;
const TEXT: u32 = 0x18202c;
const MUTED: u32 = 0x5c6779;
const FAINT: u32 = 0x8b95a8;
const LOG_TEXT: u32 = 0x2a3442;
const ACCENT: u32 = 0x2563eb;
const ACCENT_HOVER: u32 = 0x3b82f6;
const ACCENT_SOFT: u32 = 0x2563eb26;
const ACCENT_SOFT_FG: u32 = 0x1d4ed8;
const SUCCESS: u32 = 0x059669;
const DANGER: u32 = 0xdc2626;
const SECONDARY_BG: u32 = 0x0f172a12;
const SECONDARY_HOVER: u32 = 0x0f172a20;
const TRACK_BG: u32 = 0x0f172a1a;

const MAX_LOG_LINES: usize = 400;
const LOG_SHOWN: usize = 220;

actions!(bbdown_gui, []);

pub fn run() {
    application().run(|cx: &mut App| {
        cx.bind_keys([
            gpui::KeyBinding::new("backspace", crate::text_input::Backspace, Some("TextInput")),
            gpui::KeyBinding::new("delete", crate::text_input::Delete, Some("TextInput")),
            gpui::KeyBinding::new("left", crate::text_input::Left, Some("TextInput")),
            gpui::KeyBinding::new("right", crate::text_input::Right, Some("TextInput")),
            gpui::KeyBinding::new(
                "shift-left",
                crate::text_input::SelectLeft,
                Some("TextInput"),
            ),
            gpui::KeyBinding::new(
                "shift-right",
                crate::text_input::SelectRight,
                Some("TextInput"),
            ),
            gpui::KeyBinding::new("ctrl-a", crate::text_input::SelectAll, Some("TextInput")),
            gpui::KeyBinding::new("home", crate::text_input::Home, Some("TextInput")),
            gpui::KeyBinding::new("end", crate::text_input::End, Some("TextInput")),
            gpui::KeyBinding::new(
                "ctrl-shift-p",
                crate::text_input::ShowCharacterPalette,
                Some("TextInput"),
            ),
            gpui::KeyBinding::new("ctrl-v", crate::text_input::Paste, Some("TextInput")),
            gpui::KeyBinding::new("ctrl-c", crate::text_input::Copy, Some("TextInput")),
            gpui::KeyBinding::new("ctrl-x", crate::text_input::Cut, Some("TextInput")),
        ]);

        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();

        let bounds = Bounds::centered(None, size(px(1180.), px(800.)), cx);
        let opened = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("BBDown".into()),
                    ..Default::default()
                }),
                // DWM acrylic backdrop on Windows: our translucent white
                // surfaces sit on top of the blurred content behind.
                window_background: WindowBackgroundAppearance::Blurred,
                ..Default::default()
            },
            |window, cx| {
                let cfg = GuiConfig::load();
                let view = cx.new(|cx| AppView::new(cfg, cx));
                let focus = view.read(cx).url_input.focus_handle(cx);
                window.focus(&focus, cx);
                apply_light_titlebar(window);
                view
            },
        );
        opened.detach_and_log_err(cx);
        cx.activate(true);
    });
}

impl Render for AppView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let engine_badge = format!("引擎：{}", self.cfg.backend_label());
        let header = div()
            .flex()
            .items_center()
            .justify_between()
            .flex_shrink_0()
            .h(px(54.))
            .px(px(18.))
            .bg(rgba(HEADER_BG))
            .border_b_1()
            .border_color(rgba(BORDER))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .text_size(px(19.))
                            .font_weight(FontWeight::BOLD)
                            .text_color(rgb(ACCENT))
                            .child("BBDown"),
                    )
                    .child(text_dim("Bilibili 下载器 · GPUI 桌面端", 12.)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .px(px(10.))
                            .py(px(5.))
                            .rounded_full()
                            .bg(rgba(ACCENT_SOFT))
                            .text_color(rgb(ACCENT_SOFT_FG))
                            .text_size(px(12.))
                            .child(engine_badge),
                    )
                    .child(text_dim(
                        if self.running.is_some() {
                            "● 运行中"
                        } else {
                            "空闲"
                        },
                        12.,
                    )),
            );

        let left = self.render_left(cx);
        let right = self.render_right();

        div()
            .size_full()
            .bg(rgba(GLASS_BG))
            .text_color(rgb(TEXT))
            .font_family("Microsoft YaHei UI")
            .flex()
            .flex_col()
            .child(header)
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .gap_4()
                    .p_4()
                    .child(left)
                    .child(right),
            )
    }
}

/// Force a light, white-tinted native title bar so it matches the light
/// frosted-glass content even when Windows is set to dark mode.
///
/// - `DWMWA_USE_IMMERSIVE_DARK_MODE = 0` works on Windows 10 1809+ / 11.
/// - `DWMWA_CAPTION_COLOR` / `DWMWA_TEXT_COLOR` apply on Windows 11 22000+;
///   older builds simply ignore them.
fn apply_light_titlebar(window: &Window) {
    use raw_window_handle::RawWindowHandle;
    use windows_sys::Win32::Graphics::Dwm::{
        DwmSetWindowAttribute, DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE,
    };

    let Ok(handle) = raw_window_handle::HasWindowHandle::window_handle(window) else {
        return;
    };
    let RawWindowHandle::Win32(win32) = handle.as_raw() else {
        return;
    };
    let hwnd = win32.hwnd.get() as *mut core::ffi::c_void;
    // COLORREF is 0x00BBGGRR.
    let light_mode: u32 = 0;
    let caption: u32 = 0x00faf7f4; // near-white glass tint (R=f4, G=f7, B=fa)
    let text: u32 = 0x002c2018; // dark slate (R=18, G=20, B=2c)
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE as u32,
            &light_mode as *const _ as *const _,
            std::mem::size_of::<u32>() as u32,
        );
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_CAPTION_COLOR as u32,
            &caption as *const _ as *const _,
            std::mem::size_of::<u32>() as u32,
        );
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_TEXT_COLOR as u32,
            &text as *const _ as *const _,
            std::mem::size_of::<u32>() as u32,
        );
    }
}

fn runtime() -> &'static tokio::runtime::Runtime {
    static RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(4)
            .enable_all()
            .thread_name("bbdown-gui-worker")
            .build()
            .expect("failed to start tokio runtime")
    })
}

enum BgMsg {
    Preview {
        seq: u64,
        result: Result<Preview, String>,
    },
    Event {
        item: u64,
        event: Event,
    },
    JobDone {
        item: u64,
        result: Result<JobOutcome, String>,
    },
    LoginQr {
        seq: u64,
        result: Result<(Vec<Vec<bool>>, String), String>,
    },
    LoginError {
        seq: u64,
        error: String,
    },
    LoginPoll {
        seq: u64,
        state: QrPoll,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Status {
    Waiting,
    Running,
    Done,
    Failed,
}

struct QueueItem {
    id: u64,
    job: JobConfig,
    url: String,
    title: String,
    status: Status,
    message: String,
    progress: f32,
    done: u64,
    total: Option<u64>,
    speed_bps: f64,
    last_sample: Option<(Instant, u64)>,
    pages_done: usize,
    pages_total: usize,
    backend: String,
}

struct PreviewState {
    summary: InfoSummary,
    logged_in: bool,
}

pub struct AppView {
    cfg: GuiConfig,
    url_input: gpui::Entity<TextInput>,
    pages_input: gpui::Entity<TextInput>,
    output_input: gpui::Entity<TextInput>,
    cookie_input: gpui::Entity<TextInput>,
    ffmpeg_input: gpui::Entity<TextInput>,
    // Advanced settings inputs
    flux_bin_input: gpui::Entity<TextInput>,
    flux_data_input: gpui::Entity<TextInput>,
    flux_url_input: gpui::Entity<TextInput>,
    flux_token_input: gpui::Entity<TextInput>,
    aria2_url_input: gpui::Entity<TextInput>,
    aria2_token_input: gpui::Entity<TextInput>,
    area_input: gpui::Entity<TextInput>,
    language_input: gpui::Entity<TextInput>,
    concurrency_input: gpui::Entity<TextInput>,
    chunk_size_input: gpui::Entity<TextInput>,
    delay_input: gpui::Entity<TextInput>,
    file_pattern_input: gpui::Entity<TextInput>,
    multi_pattern_input: gpui::Entity<TextInput>,

    items: Vec<QueueItem>,
    running: Option<u64>,
    next_id: u64,

    parsing: bool,
    parse_error: String,
    // QR login
    login_open: bool,
    login_status: String,
    login_qr: Option<Vec<Vec<bool>>>,
    login_seq: u64,
    preview: Option<PreviewState>,
    preview_seq: u64,

    logs: Vec<String>,

    tx: tokio::sync::mpsc::UnboundedSender<BgMsg>,
    _bg_task: Option<gpui::Task<()>>,
}

impl AppView {
    pub fn new(cfg: GuiConfig, cx: &mut Context<Self>) -> Self {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<BgMsg>();

        let url_input =
            cx.new(|cx| TextInput::new("", "粘贴 B 站视频链接 / BV 号 / ep 号 / 合集空间链接", cx));
        let pages_input = cx.new(|cx| TextInput::new("", "例如 1,3,5-8（留空=全部）", cx));
        let output_input = cx.new(|cx| TextInput::new(cfg.output_dir.clone(), "下载保存目录", cx));
        let cookie_input = cx.new(|cx| {
            TextInput::new(
                cfg.cookie.clone(),
                "可选：B 站 Cookie（用于 1080P+/4K/大会员）",
                cx,
            )
        });
        let ffmpeg_input = cx.new(|cx| {
            TextInput::new(
                cfg.ffmpeg_path.clone(),
                "可选：ffmpeg 可执行文件路径（留空自动查找）",
                cx,
            )
        });

        let flux_bin_input = cx.new(|cx| {
            TextInput::new(
                cfg.fluxdown_bin.clone(),
                "可选：fluxdown-agent 可执行文件路径（留空自动查找）",
                cx,
            )
        });
        let flux_data_input = cx.new(|cx| {
            TextInput::new(
                cfg.fluxdown_data_dir.clone(),
                "可选：FluxDown 私有数据目录（留空自动使用隔离目录）",
                cx,
            )
        });
        let flux_url_input = cx.new(|cx| {
            TextInput::new(
                cfg.fluxdown_url.clone(),
                "外部 FluxDown 地址，如 http://127.0.0.1:8080",
                cx,
            )
        });
        let flux_token_input = cx.new(|cx| {
            TextInput::new(
                cfg.fluxdown_token.clone(),
                "外部 FluxDown 访问令牌（可选）",
                cx,
            )
        });
        let aria2_url_input = cx.new(|cx| {
            TextInput::new(
                cfg.aria2_url.clone(),
                "aria2 RPC 地址，如 http://127.0.0.1:6800/jsonrpc",
                cx,
            )
        });
        let aria2_token_input =
            cx.new(|cx| TextInput::new(cfg.aria2_token.clone(), "aria2 RPC 令牌（可选）", cx));
        let area_input = cx.new(|cx| {
            TextInput::new(
                cfg.area.clone(),
                "地区代码，留空默认 cn（如 cn / hk / tw）",
                cx,
            )
        });
        let language_input =
            cx.new(|cx| TextInput::new(cfg.language.clone(), "语言代码，留空自动（如 zh-CN）", cx));
        let concurrency_input =
            cx.new(|cx| TextInput::new(cfg.concurrency.to_string(), "并发数 1-32", cx));
        let chunk_size_input = cx
            .new(|cx| TextInput::new(cfg.chunk_size_mib.to_string(), "分片大小 MiB（1-1024）", cx));
        let delay_input = cx.new(|cx| {
            TextInput::new(
                cfg.delay_per_page.to_string(),
                "分P间隔毫秒（0 = 不等待）",
                cx,
            )
        });
        let file_pattern_input = cx.new(|cx| {
            TextInput::new(
                cfg.file_pattern.clone(),
                "单P文件名模板，如 {title}_{dfn}",
                cx,
            )
        });
        let multi_pattern_input = cx.new(|cx| {
            TextInput::new(
                cfg.multi_file_pattern.clone(),
                "多P文件名模板，如 {title}/{p}_{title}",
                cx,
            )
        });

        let bg_task = cx.spawn(async move |this, cx| {
            while let Some(msg) = rx.recv().await {
                if this
                    .update(cx, |view, cx| {
                        view.handle_bg(msg, cx);
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        });

        let logs = vec![
            "就绪。内置 FluxDown 以独立实例运行（随机本地端口 + 一次性令牌 + 独立数据目录），不会与你自己运行的 FluxDown 冲突。".to_string(),
        ];

        Self {
            cfg,
            url_input,
            pages_input,
            output_input,
            cookie_input,
            ffmpeg_input,
            flux_bin_input,
            flux_data_input,
            flux_url_input,
            flux_token_input,
            aria2_url_input,
            aria2_token_input,
            area_input,
            language_input,
            concurrency_input,
            chunk_size_input,
            delay_input,
            file_pattern_input,
            multi_pattern_input,
            items: Vec::new(),
            running: None,
            next_id: 1,
            parsing: false,
            parse_error: String::new(),
            login_open: false,
            login_status: String::new(),
            login_qr: None,
            login_seq: 0,
            preview: None,
            preview_seq: 0,
            logs,
            tx,
            _bg_task: Some(bg_task),
        }
    }

    fn push_log(&mut self, line: impl Into<String>) {
        for l in line.into().lines() {
            let trimmed = l.trim_end();
            if trimmed.is_empty() {
                continue;
            }
            self.logs.push(trimmed.to_string());
        }
        if self.logs.len() > MAX_LOG_LINES {
            let overflow = self.logs.len() - MAX_LOG_LINES;
            self.logs.drain(0..overflow);
        }
    }

    /// Pull current input values into `self.cfg` and persist them, then build
    /// an engine job config for `url`.
    fn build_job_config(&mut self, url: &str, cx: &mut Context<Self>) -> JobConfig {
        let output = self.output_input.read(cx).value().trim().to_string();
        let cookie = self.cookie_input.read(cx).value().trim().to_string();
        let ffmpeg = self.ffmpeg_input.read(cx).value().trim().to_string();
        if !output.is_empty() {
            self.cfg.output_dir = output;
        }
        self.cfg.cookie = cookie;
        self.cfg.ffmpeg_path = ffmpeg;

        // Advanced inputs -> cfg
        let flux_bin = self.flux_bin_input.read(cx).value().trim().to_string();
        let flux_data = self.flux_data_input.read(cx).value().trim().to_string();
        let flux_url = self.flux_url_input.read(cx).value().trim().to_string();
        let flux_token = self.flux_token_input.read(cx).value().trim().to_string();
        let aria2_url = self.aria2_url_input.read(cx).value().trim().to_string();
        let aria2_token = self.aria2_token_input.read(cx).value().trim().to_string();
        let area = self.area_input.read(cx).value().trim().to_string();
        let language = self.language_input.read(cx).value().trim().to_string();
        let file_pattern = self.file_pattern_input.read(cx).value().trim().to_string();
        let multi_file_pattern = self.multi_pattern_input.read(cx).value().trim().to_string();

        let concurrency = self
            .concurrency_input
            .read(cx)
            .value()
            .trim()
            .parse::<usize>()
            .unwrap_or(self.cfg.concurrency)
            .clamp(1, 32);
        let chunk_size_mib = self
            .chunk_size_input
            .read(cx)
            .value()
            .trim()
            .parse::<u64>()
            .unwrap_or(self.cfg.chunk_size_mib)
            .clamp(1, 1024);
        let delay_per_page = self
            .delay_input
            .read(cx)
            .value()
            .trim()
            .parse::<u64>()
            .unwrap_or(self.cfg.delay_per_page)
            .min(600);

        self.cfg.fluxdown_bin = flux_bin.clone();
        self.cfg.fluxdown_data_dir = flux_data.clone();
        self.cfg.fluxdown_url = flux_url.clone();
        self.cfg.fluxdown_token = flux_token.clone();
        self.cfg.aria2_url = aria2_url.clone();
        self.cfg.aria2_token = aria2_token.clone();
        self.cfg.area = area.clone();
        self.cfg.language = language.clone();
        self.cfg.file_pattern = file_pattern.clone();
        self.cfg.multi_file_pattern = multi_file_pattern.clone();
        self.cfg.concurrency = concurrency;
        self.cfg.chunk_size_mib = chunk_size_mib;
        self.cfg.delay_per_page = delay_per_page;
        self.cfg.normalize();
        self.cfg.save();

        let use_fluxdown = self.cfg.backend() == "fluxdown";
        let use_aria2 = self.cfg.backend() == "aria2";
        let isolated = use_fluxdown && self.cfg.fluxdown_isolated;

        let data_dir = config_dir();
        let _ = std::fs::create_dir_all(&data_dir);
        JobConfig {
            url: url.to_string(),
            select_page: self.pages_input.read(cx).value().trim().to_string(),
            dfn_priority: QUALITY_PRESETS[self.cfg.quality_idx % QUALITY_PRESETS.len()]
                .1
                .to_string(),
            encoding_priority: ENCODING_PRESETS[self.cfg.encoding_idx % ENCODING_PRESETS.len()]
                .1
                .to_string(),
            audio_only: self.cfg.audio_only,
            video_only: self.cfg.video_only,
            download_danmaku: self.cfg.download_danmaku,
            skip_mux: self.cfg.skip_mux,
            skip_subtitle: self.cfg.skip_subtitle,
            skip_cover: self.cfg.skip_cover,
            simply_mux: self.cfg.simply_mux,
            keep_ai: self.cfg.keep_ai,
            save_archives: self.cfg.save_archives,
            cookie: self.cfg.cookie.clone(),
            ffmpeg_path: self.cfg.ffmpeg_path.clone(),
            work_dir: self.cfg.output_dir.clone(),
            data_dir: data_dir.to_string_lossy().into_owned(),
            report_progress: true,
            concurrency,
            chunk_size: chunk_size_mib,
            file_pattern,
            multi_file_pattern,
            delay_per_page,
            area,
            language,
            use_tv_api: self.cfg.api_idx % API_PRESETS.len() == 1,
            use_app_api: self.cfg.api_idx % API_PRESETS.len() == 2,
            use_intl_api: self.cfg.api_idx % API_PRESETS.len() == 3,
            // Key isolation switches: never attach to a running FluxDown,
            // never reuse its data dir, port or token.
            downloader: self.cfg.backend().to_string(),
            fluxdown_bin: flux_bin,
            fluxdown_data_dir: flux_data,
            fluxdown_isolated: use_fluxdown && self.cfg.fluxdown_isolated,
            fluxdown_autostart: use_fluxdown && self.cfg.fluxdown_autostart,
            fluxdown_url: if use_fluxdown && !isolated {
                flux_url
            } else {
                String::new()
            },
            fluxdown_token: if use_fluxdown && !isolated {
                flux_token
            } else {
                String::new()
            },
            aria2_url: if use_aria2 { aria2_url } else { String::new() },
            aria2_token: if use_aria2 {
                aria2_token
            } else {
                String::new()
            },
            ..JobConfig::default()
        }
    }

    fn on_parse(&mut self, cx: &mut Context<Self>) {
        let url = self.url_input.read(cx).value().trim().to_string();
        if url.is_empty() {
            self.parse_error = "请输入视频链接、BV/av/ep 号或合集空间链接".to_string();
            self.preview = None;
            cx.notify();
            return;
        }
        let job = self.build_job_config(&url, cx);
        self.parsing = true;
        self.parse_error.clear();
        self.preview = None;
        self.preview_seq = self.preview_seq.wrapping_add(1);
        let seq = self.preview_seq;
        let tx = self.tx.clone();
        self.push_log(format!("开始解析: {url}"));
        runtime().spawn(async move {
            let result = bbdown_engine::preview(&job)
                .await
                .map_err(|e| format!("{e:#}"));
            let _ = tx.send(BgMsg::Preview { seq, result });
        });
        cx.notify();
    }

    fn on_add_to_queue(&mut self, cx: &mut Context<Self>) {
        let url = self.url_input.read(cx).value().trim().to_string();
        if url.is_empty() {
            self.parse_error = "请输入视频链接、BV/av/ep 号或合集空间链接".to_string();
            cx.notify();
            return;
        }
        let job = self.build_job_config(&url, cx);

        // Reuse a resolved title when the input still matches what was parsed.
        let title = self
            .preview
            .as_ref()
            .map(|p| p.summary.title.clone())
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| url.clone());

        let id = self.next_id;
        self.next_id += 1;
        let backend = match job.downloader.as_str() {
            "fluxdown" if job.fluxdown_isolated => "FluxDown · 独立实例".to_string(),
            "fluxdown" => "FluxDown · 外部实例".to_string(),
            "aria2" => "aria2 RPC".to_string(),
            _ => "原生下载".to_string(),
        };
        self.items.push(QueueItem {
            id,
            job,
            url: url.clone(),
            title,
            status: Status::Waiting,
            message: String::new(),
            progress: 0.0,
            done: 0,
            total: None,
            speed_bps: 0.0,
            last_sample: None,
            pages_done: 0,
            pages_total: 0,
            backend,
        });
        self.push_log(format!("已加入队列: {url}"));

        self.start_next();
        cx.notify();
    }

    fn start_next(&mut self) {
        if self.running.is_some() {
            return;
        }
        let Some((id, job)) = self
            .items
            .iter()
            .find(|it| it.status == Status::Waiting)
            .map(|it| (it.id, it.job.clone()))
        else {
            return;
        };
        if let Some(it) = self.items.iter_mut().find(|i| i.id == id) {
            it.status = Status::Running;
            it.message = "正在解析…".to_string();
            it.speed_bps = 0.0;
            it.last_sample = None;
        }
        self.running = Some(id);
        let tx = self.tx.clone();
        runtime().spawn(async move {
            let tx_ev = tx.clone();
            let sink: bbdown_engine::EventSink = Arc::new(move |ev: Event| {
                let _ = tx_ev.send(BgMsg::Event {
                    item: id,
                    event: ev,
                });
            });
            let result = bbdown_engine::run_job(job, sink)
                .await
                .map_err(|e| format!("{e:#}"));
            let _ = tx.send(BgMsg::JobDone { item: id, result });
        });
    }

    fn handle_bg(&mut self, msg: BgMsg, cx: &mut Context<Self>) {
        match msg {
            BgMsg::Preview { seq, result } => {
                if seq != self.preview_seq {
                    return;
                }
                self.parsing = false;
                match result {
                    Ok(Preview {
                        summary, logged_in, ..
                    }) => {
                        self.push_log(format!(
                            "解析成功: {}（UP: {}，共 {} 个分P，{}）",
                            summary.title,
                            if summary.owner_name.is_empty() {
                                "-"
                            } else {
                                &summary.owner_name
                            },
                            summary.pages.len(),
                            if logged_in { "已登录" } else { "未登录" }
                        ));
                        self.preview = Some(PreviewState { summary, logged_in });
                    }
                    Err(e) => {
                        self.parse_error = e.clone();
                        self.push_log(format!("解析失败: {e}"));
                    }
                }
            }
            BgMsg::LoginQr { seq, result } => {
                if seq != self.login_seq {
                    return;
                }
                match result {
                    Ok((matrix, _url)) => {
                        self.login_qr = Some(matrix);
                        self.login_status = "请使用 B 站 App 扫码登录".to_string();
                        self.push_log("登录二维码已生成，请使用 B 站 App 扫描");
                    }
                    Err(e) => {
                        self.login_qr = None;
                        self.login_status = format!("获取登录二维码失败: {e}");
                        self.push_log(format!("获取登录二维码失败: {e}"));
                    }
                }
            }
            BgMsg::LoginError { seq, error } => {
                if seq != self.login_seq {
                    return;
                }
                self.login_qr = None;
                self.login_status = format!("扫码登录失败: {error}");
                self.push_log(format!("扫码登录失败: {error}"));
            }
            BgMsg::LoginPoll { seq, state } => {
                if seq != self.login_seq {
                    return;
                }
                match state {
                    QrPoll::Waiting => {}
                    QrPoll::Scanned => {
                        self.login_status = "已扫码，请在手机端确认登录".to_string();
                    }
                    QrPoll::Expired => {
                        self.login_qr = None;
                        self.login_status = "二维码已过期，请点击「刷新二维码」".to_string();
                        self.push_log("登录二维码已过期");
                    }
                    QrPoll::Confirmed { cookie } => {
                        self.login_qr = None;
                        self.login_status = "登录成功，凭据已保存".to_string();
                        let data_dir = config_dir();
                        let _ = std::fs::create_dir_all(&data_dir);
                        if let Err(e) = std::fs::write(data_dir.join("BBDown.data"), &cookie) {
                            self.push_log(format!("写入 BBDown.data 失败: {e}"));
                        }
                        let saved = cookie.clone();
                        self.cookie_input
                            .update(cx, |input, cx| input.set_value(saved, cx));
                        self.cfg.cookie = cookie;
                        self.cfg.save();
                        self.push_log("B 站扫码登录成功，Cookie 已保存到 BBDown.data 并填入输入框");
                    }
                }
            }
            BgMsg::Event { item, event } => self.apply_event(item, event),
            BgMsg::JobDone { item, result } => {
                if let Some(it) = self.items.iter_mut().find(|i| i.id == item) {
                    match &result {
                        Ok(o) if o.success => {
                            it.status = Status::Done;
                            it.progress = 1.0;
                            it.speed_bps = 0.0;
                            it.message = format!("完成 · {}/{} 个分P", o.done, o.total);
                        }
                        Ok(o) => {
                            it.status = Status::Failed;
                            it.speed_bps = 0.0;
                            it.message = format!(
                                "部分失败 · 成功 {} / 共 {}（失败 {}）",
                                o.done, o.total, o.failed
                            );
                        }
                        Err(e) => {
                            it.status = Status::Failed;
                            it.speed_bps = 0.0;
                            it.message = e.clone();
                        }
                    }
                    let (title, msg) = (it.title.clone(), it.message.clone());
                    self.push_log(format!("[{title}] {msg}"));
                }
                if self.running == Some(item) {
                    self.running = None;
                }
                self.start_next();
            }
        }
    }

    fn apply_event(&mut self, id: u64, event: Event) {
        let Some(it) = self.items.iter_mut().find(|i| i.id == id) else {
            return;
        };
        match event {
            Event::Log(line) => {
                // Log lines are pushed separately to avoid holding `it`.
                let prefix = it.title.clone();
                for l in line.lines() {
                    let t = l.trim_end();
                    if !t.is_empty() {
                        self.logs.push(format!("[{prefix}] {t}"));
                    }
                }
                if self.logs.len() > MAX_LOG_LINES {
                    let overflow = self.logs.len() - MAX_LOG_LINES;
                    self.logs.drain(0..overflow);
                }
            }
            Event::Info(summary) => {
                if !summary.title.is_empty() {
                    it.title = summary.title.clone();
                }
                it.pages_total = summary.pages.len();
                self.logs.push(format!("解析完成: {}", summary.title));
            }
            Event::Backend(name) => {
                it.backend = match name.as_str() {
                    "fluxdown" => "FluxDown · 独立实例".to_string(),
                    "native" => "原生下载".to_string(),
                    "aria2" => "aria2".to_string(),
                    other => other.to_string(),
                };
            }
            Event::PageStart {
                page,
                title,
                index,
                total,
            } => {
                it.pages_total = total;
                it.pages_done = index.saturating_sub(1);
                it.done = 0;
                it.total = None;
                it.progress = 0.0;
                it.speed_bps = 0.0;
                it.last_sample = None;
                it.message = if total > 1 {
                    format!("[{index}/{total}] P{page} {title}")
                } else if title.is_empty() {
                    format!("P{page}")
                } else {
                    title.clone()
                };
            }
            Event::Progress {
                page: _,
                label,
                done,
                total,
            } => {
                let now = Instant::now();
                match it.last_sample {
                    Some((t0, d0)) if now.duration_since(t0) >= Duration::from_millis(100) => {
                        let dt = now.duration_since(t0).as_secs_f64().max(0.001);
                        let inst = done.saturating_sub(d0) as f64 / dt;
                        it.speed_bps = if it.speed_bps <= 0.0 {
                            inst
                        } else {
                            it.speed_bps * 0.6 + inst * 0.4
                        };
                        it.last_sample = Some((now, done));
                    }
                    Some(_) => {}
                    None => it.last_sample = Some((now, done)),
                }
                it.done = done;
                it.total = total;
                it.progress = match total {
                    Some(t) if t > 0 => (done as f32 / t as f32).clamp(0.0, 1.0),
                    _ => 0.0,
                };
                it.message = match total {
                    Some(t) => format!(
                        "{} · {} / {}",
                        label,
                        format_file_size(done as f64),
                        format_file_size(t as f64)
                    ),
                    None => format!("{} · {}", label, format_file_size(done as f64)),
                };
            }
            Event::PageDone { page, path } => {
                it.pages_done += 1;
                it.speed_bps = 0.0;
                self.logs.push(match path {
                    Some(p) if !p.is_empty() => format!("P{page} 完成: {p}"),
                    _ => format!("P{page} 完成"),
                });
                if self.logs.len() > MAX_LOG_LINES {
                    let overflow = self.logs.len() - MAX_LOG_LINES;
                    self.logs.drain(0..overflow);
                }
            }
            Event::PageError { page, error } => {
                it.message = format!("P{page} 失败: {error}");
                self.logs.push(format!("P{page} 失败: {error}"));
                if self.logs.len() > MAX_LOG_LINES {
                    let overflow = self.logs.len() - MAX_LOG_LINES;
                    self.logs.drain(0..overflow);
                }
            }
            Event::Finished { .. } => {}
        }
    }

    fn remove_item(&mut self, id: u64, cx: &mut Context<Self>) {
        if self.running == Some(id) {
            return;
        }
        self.items.retain(|i| i.id != id);
        cx.notify();
    }

    fn clear_finished(&mut self, cx: &mut Context<Self>) {
        let running = self.running;
        self.items.retain(|i| {
            i.status == Status::Waiting || i.status == Status::Running || Some(i.id) == running
        });
        cx.notify();
    }

    fn cycle_quality(&mut self, cx: &mut Context<Self>) {
        self.cfg.quality_idx = (self.cfg.quality_idx + 1) % QUALITY_PRESETS.len();
        self.cfg.save();
        cx.notify();
    }

    fn cycle_encoding(&mut self, cx: &mut Context<Self>) {
        self.cfg.encoding_idx = (self.cfg.encoding_idx + 1) % ENCODING_PRESETS.len();
        self.cfg.save();
        cx.notify();
    }

    fn start_login(&mut self, cx: &mut Context<Self>) {
        self.login_seq = self.login_seq.wrapping_add(1);
        let seq = self.login_seq;
        self.login_open = true;
        self.login_qr = None;
        self.login_status = "正在获取登录二维码…".to_string();
        let tx = self.tx.clone();
        self.push_log("正在获取 B 站登录二维码…");
        runtime().spawn(async move {
            use bbdown_core::qr_login;
            match qr_login::web_generate().await {
                Ok(qr) => {
                    match qr_matrix(&qr.url) {
                        Ok(matrix) => {
                            let _ = tx.send(BgMsg::LoginQr {
                                seq,
                                result: Ok((matrix, qr.url.clone())),
                            });
                        }
                        Err(e) => {
                            let _ = tx.send(BgMsg::LoginError { seq, error: e });
                            return;
                        }
                    }
                    loop {
                        tokio::time::sleep(Duration::from_secs(1)).await;
                        match qr_login::web_poll(&qr.qrcode_key).await {
                            Ok(QrPoll::Waiting) => continue,
                            Ok(QrPoll::Scanned) => {
                                let _ = tx.send(BgMsg::LoginPoll {
                                    seq,
                                    state: QrPoll::Scanned,
                                });
                            }
                            Ok(poll @ QrPoll::Confirmed { .. }) | Ok(poll @ QrPoll::Expired) => {
                                let _ = tx.send(BgMsg::LoginPoll { seq, state: poll });
                                break;
                            }
                            Err(e) => {
                                let _ = tx.send(BgMsg::LoginError {
                                    seq,
                                    error: format!("{e:#}"),
                                });
                                break;
                            }
                        }
                    }
                }
                Err(e) => {
                    let _ = tx.send(BgMsg::LoginError {
                        seq,
                        error: format!("{e:#}"),
                    });
                }
            }
        });
        cx.notify();
    }

    fn render_login(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut children: Vec<AnyElement> = Vec::new();
        children.push(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(section_title("B 站扫码登录"))
                .child(
                    action_button(
                        "btn-login-refresh",
                        "刷新二维码",
                        SECONDARY_BG,
                        SECONDARY_HOVER,
                        TEXT,
                    )
                    .h(px(28.))
                    .px(px(10.))
                    .on_click(
                        cx.listener(|this, _: &gpui::ClickEvent, _w, cx| this.start_login(cx)),
                    ),
                )
                .into_any_element(),
        );
        match &self.login_qr {
            Some(matrix) => children.push(render_qr_matrix(matrix)),
            None => children.push(
                div()
                    .w(px(180.))
                    .h(px(180.))
                    .rounded_md()
                    .border_1()
                    .border_color(rgba(BORDER))
                    .bg(rgba(INPUT_BG))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(text_dim("二维码暂不可用", 12.))
                    .into_any_element(),
            ),
        }
        let (color, size) =
            if self.login_status.contains("失败") || self.login_status.contains("过期") {
                (DANGER, 12.5)
            } else if self.login_status.contains("成功") {
                (SUCCESS, 12.5)
            } else {
                (MUTED, 12.5)
            };
        children.push(text_colored(self.login_status.clone(), color, size).into_any_element());
        children.push(
            text_dim(
                "打开 B 站手机 App → 右上角「扫一扫」→ 扫描上方二维码 → 在手机上确认登录。登录成功后凭据会自动填入 Cookie 并保存到 BBDown.data。",
                11.5,
            )
            .into_any_element(),
        );
        panel()
            .flex()
            .flex_col()
            .gap_2()
            .children(children)
            .into_any_element()
    }

    fn cycle_backend(&mut self, cx: &mut Context<Self>) {
        let cur = self.cfg.backend();
        let idx = BACKEND_PRESETS
            .iter()
            .position(|(_, id)| *id == cur)
            .unwrap_or(0);
        let (_, next) = BACKEND_PRESETS[(idx + 1) % BACKEND_PRESETS.len()];
        self.cfg.use_fluxdown = next == "fluxdown";
        self.cfg.use_aria2 = next == "aria2";
        self.cfg.save();
        cx.notify();
    }

    fn cycle_api(&mut self, cx: &mut Context<Self>) {
        self.cfg.api_idx = (self.cfg.api_idx + 1) % API_PRESETS.len();
        self.cfg.save();
        cx.notify();
    }

    fn toggle_field(&mut self, which: Toggle, cx: &mut Context<Self>) {
        match which {
            Toggle::AudioOnly => self.cfg.audio_only = !self.cfg.audio_only,
            Toggle::Danmaku => self.cfg.download_danmaku = !self.cfg.download_danmaku,
            Toggle::SkipMux => self.cfg.skip_mux = !self.cfg.skip_mux,
            Toggle::VideoOnly => self.cfg.video_only = !self.cfg.video_only,
            Toggle::SkipSubtitle => self.cfg.skip_subtitle = !self.cfg.skip_subtitle,
            Toggle::SkipCover => self.cfg.skip_cover = !self.cfg.skip_cover,
            Toggle::SimplyMux => self.cfg.simply_mux = !self.cfg.simply_mux,
            Toggle::KeepAi => self.cfg.keep_ai = !self.cfg.keep_ai,
            Toggle::SaveArchives => self.cfg.save_archives = !self.cfg.save_archives,
            Toggle::FluxIsolated => self.cfg.fluxdown_isolated = !self.cfg.fluxdown_isolated,
            Toggle::FluxAutostart => self.cfg.fluxdown_autostart = !self.cfg.fluxdown_autostart,
            Toggle::AdvancedOpen => self.cfg.advanced_open = !self.cfg.advanced_open,
        }
        self.cfg.save();
        cx.notify();
    }

    fn render_left(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut col: Vec<AnyElement> = Vec::new();

        // ---- URL & parse card ----
        let mut url_card: Vec<AnyElement> = Vec::new();
        url_card.push(section_title("下载链接").into_any_element());
        url_card.push(
            div()
                .flex()
                .gap_2()
                .items_center()
                .child(input_shell().flex_1().child(self.url_input.clone()))
                .child(
                    action_button("btn-parse", "解析", ACCENT, ACCENT_HOVER, 0xffffff).on_click(
                        cx.listener(|this, _: &gpui::ClickEvent, _w, cx| this.on_parse(cx)),
                    ),
                )
                .child(
                    action_button("btn-add", "加入队列", SECONDARY_BG, SECONDARY_HOVER, TEXT)
                        .on_click(cx.listener(|this, _: &gpui::ClickEvent, _w, cx| {
                            this.on_add_to_queue(cx)
                        })),
                )
                .into_any_element(),
        );
        url_card.push(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(text_dim("分P范围", 13.))
                .child(input_shell().flex_1().child(self.pages_input.clone()))
                .into_any_element(),
        );

        // Preset cyclers
        let quality = QUALITY_PRESETS[self.cfg.quality_idx % QUALITY_PRESETS.len()].0;
        let encoding = ENCODING_PRESETS[self.cfg.encoding_idx % ENCODING_PRESETS.len()].0;
        url_card.push(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(text_dim("画质", 13.))
                .child(chip_button(
                    "chip-quality",
                    format!("{quality}  ›"),
                    cx.listener(|this, _: &gpui::ClickEvent, _w, cx| this.cycle_quality(cx)),
                ))
                .child(text_dim("编码", 13.))
                .child(chip_button(
                    "chip-encoding",
                    format!("{encoding}  ›"),
                    cx.listener(|this, _: &gpui::ClickEvent, _w, cx| this.cycle_encoding(cx)),
                ))
                .into_any_element(),
        );

        // Toggles
        url_card.push(
            div()
                .flex()
                .flex_wrap()
                .gap_2()
                .child(toggle_chip(
                    "tg-audio",
                    "仅音频",
                    self.cfg.audio_only,
                    cx.listener(|this, _: &gpui::ClickEvent, _w, cx| {
                        this.toggle_field(Toggle::AudioOnly, cx)
                    }),
                ))
                .child(toggle_chip(
                    "tg-danmaku",
                    "下载弹幕",
                    self.cfg.download_danmaku,
                    cx.listener(|this, _: &gpui::ClickEvent, _w, cx| {
                        this.toggle_field(Toggle::Danmaku, cx)
                    }),
                ))
                .child(toggle_chip(
                    "tg-skipmux",
                    "跳过混流",
                    self.cfg.skip_mux,
                    cx.listener(|this, _: &gpui::ClickEvent, _w, cx| {
                        this.toggle_field(Toggle::SkipMux, cx)
                    }),
                ))
                .into_any_element(),
        );

        // Preview / errors
        if self.parsing {
            url_card.push(text_dim("正在解析视频信息…", 13.).into_any_element());
        } else if !self.parse_error.is_empty() {
            url_card.push(text_colored(self.parse_error.clone(), DANGER, 13.).into_any_element());
        } else if let Some(pv) = &self.preview {
            let s = &pv.summary;
            let mut pv_children: Vec<AnyElement> = Vec::new();
            pv_children.push(
                div()
                    .flex()
                    .gap_3()
                    .child(
                        div()
                            .w(px(132.))
                            .h(px(84.))
                            .rounded_md()
                            .overflow_hidden()
                            .bg(rgba(INPUT_BG))
                            .flex()
                            .items_center()
                            .justify_center()
                            .when(!s.pic.is_empty(), |el| {
                                el.child(
                                    img(s.pic.clone())
                                        .w_full()
                                        .h_full()
                                        .object_fit(ObjectFit::Cover),
                                )
                            })
                            .into_any_element(),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .text_size(px(14.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .truncate()
                                    .child(s.title.clone()),
                            )
                            .child(text_dim(
                                format!(
                                    "UP: {}  ·  共 {} 个分P  ·  {}",
                                    if s.owner_name.is_empty() {
                                        "-"
                                    } else {
                                        &s.owner_name
                                    },
                                    s.pages.len(),
                                    if pv.logged_in {
                                        "已登录"
                                    } else {
                                        "未登录（仅能获取低清晰度）"
                                    }
                                ),
                                12.,
                            ))
                            .into_any_element(),
                    )
                    .into_any_element(),
            );
            if s.pages.len() > 1 {
                let mut page_rows: Vec<AnyElement> = Vec::new();
                for p in s.pages.iter().take(8) {
                    let dur = if p.dur > 0 {
                        format!("  ({}:{:02})", p.dur / 60, p.dur % 60)
                    } else {
                        String::new()
                    };
                    page_rows.push(
                        text_dim(format!("P{}  {}{}", p.index, p.title, dur), 12.)
                            .into_any_element(),
                    );
                }
                if s.pages.len() > 8 {
                    page_rows.push(
                        text_dim(format!("… 还有 {} 个分P", s.pages.len() - 8), 12.)
                            .into_any_element(),
                    );
                }
                pv_children.push(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .mt_1()
                        .pl_2()
                        .border_l_2()
                        .border_color(rgb(ACCENT))
                        .children(page_rows)
                        .into_any_element(),
                );
            }
            url_card.push(
                div()
                    .bg(rgba(INPUT_BG))
                    .border_1()
                    .border_color(rgba(BORDER))
                    .rounded_md()
                    .p_3()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .children(pv_children)
                    .into_any_element(),
            );
        }
        col.push(
            panel()
                .flex()
                .flex_col()
                .gap_3()
                .children(url_card)
                .into_any_element(),
        );

        // ---- Settings card ----
        let settings = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(section_title("设置"))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(text_dim("输出目录", 13.).w(px(64.)))
                    .child(input_shell().flex_1().child(self.output_input.clone()))
                    .child(
                        action_button("btn-open-out", "打开", SECONDARY_BG, SECONDARY_HOVER, TEXT)
                            .h(px(34.))
                            .px(px(10.))
                            .on_click(cx.listener(|this, _: &gpui::ClickEvent, _w, cx| {
                                let dir = this.output_input.read(cx).value().trim().to_string();
                                if !dir.is_empty() {
                                    let _ = std::fs::create_dir_all(&dir);
                                    let _ =
                                        std::process::Command::new("explorer").arg(&dir).spawn();
                                }
                            })),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(text_dim("Cookie", 13.).w(px(64.)))
                    .child(
                        input_shell()
                            .flex_1()
                            .min_w_0()
                            .child(self.cookie_input.clone()),
                    )
                    .child(
                        action_button(
                            "btn-login",
                            "扫码登录",
                            ACCENT_SOFT,
                            0x2563eb33,
                            ACCENT_SOFT_FG,
                        )
                        .h(px(34.))
                        .px(px(10.))
                        .on_click(
                            cx.listener(|this, _: &gpui::ClickEvent, _w, cx| this.start_login(cx)),
                        ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(text_dim("FFmpeg", 13.).w(px(64.)))
                    .child(input_shell().flex_1().child(self.ffmpeg_input.clone())),
            )
            .child(text_dim(
                format!(
                    "配置: {}  ·  下载数据/内嵌 FluxDown 目录: {}",
                    config::config_path().display(),
                    config_dir().display()
                ),
                11.,
            ));
        col.push(
            panel()
                .children(vec![settings.into_any_element()])
                .into_any_element(),
        );

        if self.login_open {
            col.push(self.render_login(cx));
        }

        // ---- Advanced settings card (collapsible) ----
        col.push(self.render_advanced(cx));

        // ---- Queue card ----
        let mut queue_children: Vec<AnyElement> = Vec::new();
        queue_children.push(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(section_title("任务队列"))
                .child(
                    action_button(
                        "btn-clear",
                        "清理已完成",
                        SECONDARY_BG,
                        SECONDARY_HOVER,
                        TEXT,
                    )
                    .h(px(28.))
                    .px(px(10.))
                    .on_click(
                        cx.listener(|this, _: &gpui::ClickEvent, _w, cx| this.clear_finished(cx)),
                    ),
                )
                .into_any_element(),
        );
        if self.items.is_empty() {
            queue_children.push(
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .py(px(26.))
                    .child(text_dim("队列为空：解析或粘贴链接后点击「加入队列」", 13.))
                    .into_any_element(),
            );
        } else {
            for it in &self.items {
                queue_children.push(self.render_item(it, cx));
            }
        }
        col.push(
            panel()
                .flex()
                .flex_col()
                .gap_3()
                .children(queue_children)
                .into_any_element(),
        );

        div()
            .id("left-scroll")
            .w(px(640.))
            .flex_shrink_0()
            .h_full()
            .overflow_y_scroll()
            .pr_1()
            .flex()
            .flex_col()
            .gap_3()
            .children(col)
            .into_any_element()
    }

    fn render_advanced(&self, cx: &mut Context<Self>) -> AnyElement {
        let open = self.cfg.advanced_open;
        let chevron = if open { "▾" } else { "▸" };
        let summary = format!(
            "{} · 并发 {} · {}",
            self.cfg.backend_label(),
            self.cfg.concurrency,
            self.cfg.api_label()
        );
        let header = div()
            .id("adv-toggle")
            .flex()
            .items_center()
            .justify_between()
            .cursor_pointer()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(section_title("高级设置"))
                    .child(text_dim(chevron, 13.)),
            )
            .child(text_dim(summary, 12.))
            .on_click(cx.listener(|this, _: &gpui::ClickEvent, _w, cx| {
                this.toggle_field(Toggle::AdvancedOpen, cx)
            }));

        let mut card: Vec<AnyElement> = vec![header.into_any_element()];
        if !open {
            return panel()
                .flex()
                .flex_col()
                .gap_2()
                .children(card)
                .into_any_element();
        }

        let backend = self.cfg.backend();

        // ---- Downloader section ----
        card.push(adv_title("下载器").into_any_element());
        card.push(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(text_dim("下载后端", 13.).w(px(96.)).flex_shrink_0())
                .child(chip_button(
                    "chip-backend",
                    format!("{}  ›", self.cfg.backend_label()),
                    cx.listener(|this, _: &gpui::ClickEvent, _w, cx| this.cycle_backend(cx)),
                ))
                .into_any_element(),
        );

        if backend == "fluxdown" {
            card.push(field_row("FluxDown 路径", self.flux_bin_input.clone()));
            card.push(field_row("数据目录", self.flux_data_input.clone()));
            card.push(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(toggle_chip(
                        "tg-flux-isolated",
                        "独立实例（隔离运行）",
                        self.cfg.fluxdown_isolated,
                        cx.listener(|this, _: &gpui::ClickEvent, _w, cx| {
                            this.toggle_field(Toggle::FluxIsolated, cx)
                        }),
                    ))
                    .child(toggle_chip(
                        "tg-flux-autostart",
                        "自动拉起服务",
                        self.cfg.fluxdown_autostart,
                        cx.listener(|this, _: &gpui::ClickEvent, _w, cx| {
                            this.toggle_field(Toggle::FluxAutostart, cx)
                        }),
                    ))
                    .into_any_element(),
            );
            if !self.cfg.fluxdown_isolated {
                card.push(field_row("服务地址", self.flux_url_input.clone()));
                card.push(field_row("访问令牌", self.flux_token_input.clone()));
            }
            card.push(text_dim(
                if self.cfg.fluxdown_isolated {
                    "独立实例：随机本地端口 + 一次性令牌 + 私有数据目录，不会挂到或干扰你自己运行的 FluxDown。"
                } else {
                    "外部实例：连接已运行的 FluxDown 服务（使用上面的地址与令牌）。"
                },
                11.5,
            ).into_any_element());
        } else if backend == "aria2" {
            card.push(field_row("aria2 地址", self.aria2_url_input.clone()));
            card.push(field_row("RPC Token", self.aria2_token_input.clone()));
            card.push(
                text_dim(
                    "aria2 模式：通过 JSON-RPC 将任务交给已运行的 aria2（推荐 1.36+）。",
                    11.5,
                )
                .into_any_element(),
            );
        } else {
            card.push(
                text_dim(
                    "原生分片引擎：内置多线程分片下载与合并，不依赖外部下载器。",
                    11.5,
                )
                .into_any_element(),
            );
        }

        // ---- Engine section ----
        card.push(adv_title("下载引擎与流水线").into_any_element());
        card.push(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(text_dim("接口", 13.).w(px(96.)).flex_shrink_0())
                .child(chip_button(
                    "chip-api",
                    format!("{}  ›", self.cfg.api_label()),
                    cx.listener(|this, _: &gpui::ClickEvent, _w, cx| this.cycle_api(cx)),
                ))
                .child(text_dim("地区", 13.))
                .child(
                    input_shell()
                        .w(px(86.))
                        .h(px(30.))
                        .child(self.area_input.clone()),
                )
                .child(text_dim("语言", 13.))
                .child(
                    input_shell()
                        .w(px(100.))
                        .h(px(30.))
                        .child(self.language_input.clone()),
                )
                .into_any_element(),
        );
        card.push(field_row("并发数", self.concurrency_input.clone()));
        card.push(field_row("分片大小", self.chunk_size_input.clone()));
        card.push(field_row("分P间隔", self.delay_input.clone()));
        card.push(field_row("单P模板", self.file_pattern_input.clone()));
        card.push(field_row("多P模板", self.multi_pattern_input.clone()));
        card.push(
            div()
                .flex()
                .flex_wrap()
                .gap_2()
                .child(toggle_chip(
                    "tg-video-only",
                    "仅视频",
                    self.cfg.video_only,
                    cx.listener(|this, _: &gpui::ClickEvent, _w, cx| {
                        this.toggle_field(Toggle::VideoOnly, cx)
                    }),
                ))
                .child(toggle_chip(
                    "tg-skip-subtitle",
                    "跳过字幕",
                    self.cfg.skip_subtitle,
                    cx.listener(|this, _: &gpui::ClickEvent, _w, cx| {
                        this.toggle_field(Toggle::SkipSubtitle, cx)
                    }),
                ))
                .child(toggle_chip(
                    "tg-skip-cover",
                    "跳过封面",
                    self.cfg.skip_cover,
                    cx.listener(|this, _: &gpui::ClickEvent, _w, cx| {
                        this.toggle_field(Toggle::SkipCover, cx)
                    }),
                ))
                .child(toggle_chip(
                    "tg-simply-mux",
                    "简单混流（不转码）",
                    self.cfg.simply_mux,
                    cx.listener(|this, _: &gpui::ClickEvent, _w, cx| {
                        this.toggle_field(Toggle::SimplyMux, cx)
                    }),
                ))
                .child(toggle_chip(
                    "tg-keep-ai",
                    "保留 AI 字幕",
                    self.cfg.keep_ai,
                    cx.listener(|this, _: &gpui::ClickEvent, _w, cx| {
                        this.toggle_field(Toggle::KeepAi, cx)
                    }),
                ))
                .child(toggle_chip(
                    "tg-save-archives",
                    "记录已下载",
                    self.cfg.save_archives,
                    cx.listener(|this, _: &gpui::ClickEvent, _w, cx| {
                        this.toggle_field(Toggle::SaveArchives, cx)
                    }),
                ))
                .into_any_element(),
        );

        panel()
            .flex()
            .flex_col()
            .gap_2()
            .children(card)
            .into_any_element()
    }

    fn render_item(&self, it: &QueueItem, cx: &mut Context<Self>) -> AnyElement {
        let (status_color, status_text) = match it.status {
            Status::Waiting => (MUTED, "等待中"),
            Status::Running => (ACCENT, "进行中"),
            Status::Done => (SUCCESS, "已完成"),
            Status::Failed => (DANGER, "失败"),
        };
        let id = it.id;
        let is_running = self.running == Some(id);

        let mut right_meta: Vec<AnyElement> = Vec::new();
        if it.status == Status::Running {
            if it.speed_bps > 0.5 {
                right_meta.push(
                    text_dim(format!("{}/s", format_file_size(it.speed_bps)), 12.)
                        .into_any_element(),
                );
            }
            if it.total.unwrap_or(0) > 0 {
                right_meta.push(
                    text_dim(
                        format!(
                            "{} / {}",
                            format_file_size(it.done as f64),
                            format_file_size(it.total.unwrap_or(0) as f64)
                        ),
                        12.,
                    )
                    .into_any_element(),
                );
            }
            right_meta
                .push(text_dim(format!("{:.0}%", it.progress * 100.0), 12.).into_any_element());
        }

        let detail = if it.message.is_empty() {
            format!("{status_text} · {}", it.backend)
        } else {
            format!("{} · {}", it.message, it.backend)
        };
        let url_line = if it.title == it.url {
            String::new()
        } else {
            it.url.clone()
        };

        let remove = if is_running {
            div().w(px(28.)).h(px(28.)).into_any_element()
        } else {
            action_button(format!("rm-{id}"), "×", SECONDARY_BG, 0xfecaca, 0x64748b)
                .w(px(28.))
                .h(px(28.))
                .px(px(0.))
                .text_size(px(16.))
                .on_click(
                    cx.listener(move |this, _: &gpui::ClickEvent, _w, cx| this.remove_item(id, cx)),
                )
                .into_any_element()
        };

        div()
            .bg(rgba(CARD))
            .border_1()
            .border_color(rgba(BORDER))
            .rounded_md()
            .p_3()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .w(px(8.))
                            .h(px(8.))
                            .rounded_full()
                            .bg(rgb(status_color))
                            .into_any_element(),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(13.))
                            .font_weight(FontWeight::MEDIUM)
                            .truncate()
                            .child(it.title.clone())
                            .into_any_element(),
                    )
                    .children(right_meta)
                    .child(remove)
                    .into_any_element(),
            )
            .child(
                div()
                    .w_full()
                    .h(px(5.))
                    .bg(rgba(TRACK_BG))
                    .rounded_full()
                    .overflow_hidden()
                    .child(
                        div()
                            .h_full()
                            .w(gpui::relative(it.progress.clamp(0.0, 1.0)))
                            .bg(rgb(status_color))
                            .rounded_full(),
                    )
                    .into_any_element(),
            )
            .when(!url_line.is_empty(), |el| {
                el.child(
                    div()
                        .text_size(px(11.))
                        .text_color(rgb(FAINT))
                        .truncate()
                        .child(url_line),
                )
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(12.))
                            .text_color(rgb(MUTED))
                            .truncate()
                            .child(detail)
                            .into_any_element(),
                    )
                    .child(
                        text_dim(
                            if it.pages_total > 1 {
                                format!(
                                    "分P {}/{}",
                                    it.pages_done.min(it.pages_total),
                                    it.pages_total
                                )
                            } else {
                                String::new()
                            },
                            12.,
                        )
                        .into_any_element(),
                    )
                    .into_any_element(),
            )
            .into_any_element()
    }

    fn render_right(&self) -> AnyElement {
        let mut lines: Vec<SharedString> = Vec::new();
        for l in self.logs.iter().rev().take(LOG_SHOWN) {
            lines.push(l.clone().into());
        }
        let rows: Vec<AnyElement> = lines
            .into_iter()
            .map(|l| {
                div()
                    .text_size(px(12.))
                    .line_height(px(18.))
                    .text_color(rgb(LOG_TEXT))
                    .child(l)
                    .into_any_element()
            })
            .collect();
        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .bg(rgba(PANEL))
            .border_1()
            .border_color(rgba(BORDER))
            .rounded_lg()
            .overflow_hidden()
            .p_3()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(section_title("运行日志"))
                    .child(text_dim(
                        format!("最近 {} 条（最新在上）", self.logs.len().min(LOG_SHOWN)),
                        11.,
                    ))
                    .into_any_element(),
            )
            .child(
                div()
                    .id("log-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .children(rows)
                    .into_any_element(),
            )
            .into_any_element()
    }
}

#[derive(Clone, Copy)]
enum Toggle {
    AudioOnly,
    Danmaku,
    SkipMux,
    VideoOnly,
    SkipSubtitle,
    SkipCover,
    SimplyMux,
    KeepAi,
    SaveArchives,
    FluxIsolated,
    FluxAutostart,
    AdvancedOpen,
}

// ---------- small view helpers ----------

fn panel() -> Div {
    div()
        .bg(rgba(PANEL))
        .border_1()
        .border_color(rgba(BORDER))
        .rounded_lg()
        .p_4()
        .w_full()
}

fn section_title(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(14.))
        .font_weight(FontWeight::BOLD)
        .text_color(rgb(TEXT))
        .child(text.into())
}

fn text_dim(text: impl Into<SharedString>, size: f32) -> Div {
    div()
        .text_size(px(size))
        .line_height(px(size * 1.45))
        .text_color(rgb(MUTED))
        .child(text.into())
}

fn text_colored(text: impl Into<SharedString>, color: u32, size: f32) -> Div {
    div()
        .text_size(px(size))
        .line_height(px(size * 1.45))
        .text_color(rgb(color))
        .child(text.into())
}

fn qr_matrix(text: &str) -> Result<Vec<Vec<bool>>, String> {
    let code = qrcode::QrCode::new(text.as_bytes()).map_err(|e| format!("生成二维码失败: {e}"))?;
    let width = code.width();
    let colors = code.to_colors();
    Ok((0..width)
        .map(|y| {
            (0..width)
                .map(|x| colors[y * width + x] == qrcode::Color::Dark)
                .collect()
        })
        .collect())
}

fn render_qr_matrix(matrix: &[Vec<bool>]) -> AnyElement {
    const QUIET: usize = 2;
    const CELL: f32 = 4.;
    let n = matrix.len();
    let mut rows: Vec<AnyElement> = Vec::with_capacity(n + QUIET * 2);
    for y in 0..n + QUIET * 2 {
        let mut cells: Vec<AnyElement> = Vec::with_capacity(n + QUIET * 2);
        for x in 0..n + QUIET * 2 {
            let dark = y >= QUIET
                && y < n + QUIET
                && x >= QUIET
                && x < n + QUIET
                && matrix[y - QUIET][x - QUIET];
            cells.push(
                div()
                    .w(px(CELL))
                    .h(px(CELL))
                    .flex_shrink_0()
                    .bg(rgb(if dark { 0x000000 } else { 0xffffff }))
                    .into_any_element(),
            );
        }
        rows.push(div().flex().children(cells).into_any_element());
    }
    div()
        .p(px(8.))
        .bg(rgb(0xffffff))
        .rounded_md()
        .border_1()
        .border_color(rgba(BORDER))
        .flex()
        .justify_center()
        .child(div().flex().flex_col().children(rows))
        .into_any_element()
}

fn adv_title(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(12.5))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(ACCENT_SOFT_FG))
        .mt_1()
        .child(text.into())
}

fn field_row(label: &'static str, input: gpui::Entity<TextInput>) -> AnyElement {
    div()
        .flex()
        .items_center()
        .gap_2()
        .child(text_dim(label, 13.).w(px(96.)).flex_shrink_0())
        .child(input_shell().flex_1().min_w_0().child(input))
        .into_any_element()
}

fn input_shell() -> Div {
    div()
        .bg(rgba(INPUT_BG))
        .border_1()
        .border_color(rgba(BORDER))
        .rounded_md()
        .text_color(rgb(TEXT))
        .overflow_hidden()
        .flex()
        .items_center()
}

fn action_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    base: u32,
    hover: u32,
    fg: u32,
) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .h(px(34.))
        .px(px(14.))
        .rounded_md()
        .bg(rgba(base))
        .text_color(rgb(fg))
        .text_size(px(13.))
        .font_weight(FontWeight::MEDIUM)
        .cursor_pointer()
        .hover(move |s| s.bg(rgba(hover)))
        .active(move |s| s.opacity(0.85))
        .child(label.into())
}

fn chip_button(
    id: &'static str,
    label: String,
    listener: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    // `listener` here is produced by `cx.listener`; its concrete type already
    // carries the entity handle, so a simple wrapper div can attach it.
    let _ = &listener;
    action_button(id, label, SECONDARY_BG, SECONDARY_HOVER, TEXT)
        .h(px(30.))
        .px(px(10.))
        .on_click(listener)
}

fn toggle_chip(
    id: &'static str,
    label: &'static str,
    on: bool,
    listener: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let (bg, border, fg) = if on {
        (ACCENT_SOFT, ACCENT, ACCENT_SOFT_FG)
    } else {
        (0xffffff80, BORDER, MUTED)
    };
    div()
        .id(id)
        .flex()
        .items_center()
        .gap_2()
        .h(px(30.))
        .px(px(10.))
        .rounded_md()
        .bg(rgba(bg))
        .border_1()
        .border_color(rgba(border))
        .text_color(rgb(fg))
        .text_size(px(12.5))
        .cursor_pointer()
        .hover(move |s| s.border_color(rgb(ACCENT)))
        .child(
            div()
                .w(px(7.))
                .h(px(7.))
                .rounded_full()
                .bg(rgb(if on { ACCENT } else { 0x94a3b8 })),
        )
        .child(label)
        .on_click(listener)
}
