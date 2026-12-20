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

use bbdown_core::util::format_file_size;
use bbdown_engine::{Event, InfoSummary, JobConfig, JobOutcome, Preview};

use crate::config::{self, config_dir, GuiConfig, ENCODING_PRESETS, QUALITY_PRESETS};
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
            gpui::KeyBinding::new(
                "secondary-a",
                crate::text_input::SelectAll,
                Some("TextInput"),
            ),
            gpui::KeyBinding::new("home", crate::text_input::Home, Some("TextInput")),
            gpui::KeyBinding::new("end", crate::text_input::End, Some("TextInput")),
            gpui::KeyBinding::new(
                "ctrl-shift-p",
                crate::text_input::ShowCharacterPalette,
                Some("TextInput"),
            ),
            gpui::KeyBinding::new("secondary-v", crate::text_input::Paste, Some("TextInput")),
            gpui::KeyBinding::new("secondary-c", crate::text_input::Copy, Some("TextInput")),
            gpui::KeyBinding::new("secondary-x", crate::text_input::Cut, Some("TextInput")),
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
        let engine_badge = if self.cfg.use_fluxdown {
            "引擎：内置 FluxDown（独立实例）"
        } else {
            "引擎：原生下载"
        };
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

    items: Vec<QueueItem>,
    running: Option<u64>,
    next_id: u64,

    parsing: bool,
    parse_error: String,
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
            items: Vec::new(),
            running: None,
            next_id: 1,
            parsing: false,
            parse_error: String::new(),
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
        self.cfg.save();

        let data_dir = config_dir();
        let _ = std::fs::create_dir_all(&data_dir);
        let job = JobConfig {
            url: url.to_string(),
            select_page: self.pages_input.read(cx).value().trim().to_string(),
            dfn_priority: QUALITY_PRESETS[self.cfg.quality_idx % QUALITY_PRESETS.len()]
                .1
                .to_string(),
            encoding_priority: ENCODING_PRESETS[self.cfg.encoding_idx % ENCODING_PRESETS.len()]
                .1
                .to_string(),
            audio_only: self.cfg.audio_only,
            download_danmaku: self.cfg.download_danmaku,
            skip_mux: self.cfg.skip_mux,
            cookie: self.cfg.cookie.clone(),
            ffmpeg_path: self.cfg.ffmpeg_path.clone(),
            work_dir: self.cfg.output_dir.clone(),
            data_dir: data_dir.to_string_lossy().into_owned(),
            report_progress: true,
            concurrency: self.cfg.concurrency.max(1),
            // Key isolation switches: never attach to a running FluxDown,
            // never reuse its data dir, port or token.
            downloader: if self.cfg.use_fluxdown {
                "fluxdown"
            } else {
                "native"
            }
            .to_string(),
            fluxdown_isolated: self.cfg.use_fluxdown,
            fluxdown_autostart: self.cfg.use_fluxdown,
            fluxdown_url: String::new(),
            fluxdown_token: String::new(),
            ..JobConfig::default()
        };
        job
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
        let backend = if job.downloader == "fluxdown" {
            "FluxDown · 独立实例".to_string()
        } else {
            "原生下载".to_string()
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

    fn handle_bg(&mut self, msg: BgMsg, _cx: &mut Context<Self>) {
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

    fn toggle_field(&mut self, which: Toggle, cx: &mut Context<Self>) {
        match which {
            Toggle::AudioOnly => self.cfg.audio_only = !self.cfg.audio_only,
            Toggle::Danmaku => self.cfg.download_danmaku = !self.cfg.download_danmaku,
            Toggle::SkipMux => self.cfg.skip_mux = !self.cfg.skip_mux,
            Toggle::FluxDown => self.cfg.use_fluxdown = !self.cfg.use_fluxdown,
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
                .child(toggle_chip(
                    "tg-fluxdown",
                    "内置 FluxDown（独立实例）",
                    self.cfg.use_fluxdown,
                    cx.listener(|this, _: &gpui::ClickEvent, _w, cx| {
                        this.toggle_field(Toggle::FluxDown, cx)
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
                    .child(input_shell().flex_1().child(self.cookie_input.clone())),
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
    FluxDown,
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

fn input_shell() -> Div {
    div()
        .bg(rgba(INPUT_BG))
        .border_1()
        .border_color(rgba(BORDER))
        .rounded_md()
        .text_color(rgb(TEXT))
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
