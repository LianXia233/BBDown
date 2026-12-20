<div align="center">

<img src="crates/bbdown-gui/assets/app-icon.png" width="112" alt="BBDown 图标" />

# BBDown

**基于 [nilaoda/BBDown](https://github.com/nilaoda/BBDown) 的 Rust + Tokio 重写版**

哔哩哔哩视频、番剧、课程与弹幕下载器：解析、选流、下载、混流在同一个异步运行时内完成，提供命令行与 Windows 原生桌面端。

[![CI](https://github.com/LianXia233/BBDown/actions/workflows/ci.yml/badge.svg)](https://github.com/LianXia233/BBDown/actions/workflows/ci.yml)
[![Latest Release](https://img.shields.io/badge/release-latest-2563eb)](https://github.com/LianXia233/BBDown/releases/tag/latest)
[![License](https://img.shields.io/github/license/LianXia233/BBDown?color=22c55e)](LICENSE)
[![Rust](https://img.shields.io/badge/Rust-1.80%2B-dea584?logo=rust&logoColor=white)](https://www.rust-lang.org/)
[![Platform](https://img.shields.io/badge/platform-Windows%20%7C%20Linux-0ea5e9)](#-安装)
[![Fork of nilaoda/BBDown](https://img.shields.io/badge/fork-nilaoda%2FBBDown-6b7280?logo=github)](https://github.com/nilaoda/BBDown)

[下载 Windows 桌面端](https://github.com/LianXia233/BBDown/releases/download/latest/bbdown-windows-x86_64-gui.exe) ·
[下载命令行版](https://github.com/LianXia233/BBDown/releases/tag/latest) ·
[问题反馈](https://github.com/LianXia233/BBDown/issues)

</div>

---

## 目录

- [特性概览](#-特性概览)
- [Windows 桌面端（GPUI GUI）](#-windows-桌面端gpui-gui)
- [安装](#-安装)
- [快速开始](#-快速开始)
- [登录](#-登录)
- [接口选择](#-接口选择)
- [列表与批量](#-列表与批量)
- [下载后端](#-下载后端)
- [输出与文件名](#-输出与文件名)
- [配置文件](#-配置文件)
- [HTTP 服务](#-http-服务)
- [项目结构](#-项目结构)
- [开发与贡献](#-开发与贡献)
- [许可](#-许可)

## ✨ 特性概览

| 类别 | 能力 |
|---|---|
| 🎬 视频 | 普通稿件、分P、互动视频、番剧、课程、国际版剧集 |
| 📚 列表 | 收藏夹、合集、系列、UP 主投稿（可导出地址清单） |
| 🌐 接口 | Web、TV、APP gRPC、国际版，可自由切换 |
| 🎞️ 画质与轨道 | 清晰度/编码优先级、交互选流、仅音视频、仅字幕/封面/弹幕；视频、音频、杜比、FLAC、背景音频、角色配音 |
| 🧩 混流 | ffmpeg 统一混流，写入标题、简介、UP 主、章节、封面、字幕 |
| 💬 弹幕 | 同时输出 XML 与 ASS |
| ⚡ 下载 | 原生分片、FluxDown（独立实例）、aria2，支持断点续传与自动回落 |
| 🔐 登录 | CLI 支持 WEB / TV 扫码，GUI 内置扫码登录，凭据本地保存 |
| 🖥️ 桌面端 | Windows 原生 GPUI 界面，白色毛玻璃主题、高级设置、任务队列、实时日志 |
| ☁️ 服务 | 内置 HTTP 任务接口，Bearer Token 鉴权与下载完成回调 |

## 🪟 Windows 桌面端（GPUI GUI）

`crates/bbdown-gui` 是基于 [GPUI](https://github.com/zed-industries/zed/tree/main/crates/gpui) 的 Windows 原生桌面应用，单窗口、默认**白色毛玻璃（DWM Acrylic）主题**，并自绘应用图标内嵌到 exe、窗口与任务栏。

### 获取方式

从 [latest Release](https://github.com/LianXia233/BBDown/releases/tag/latest) 下载 `bbdown-windows-x86_64-gui.exe` 直接运行，或本地构建：

```powershell
cargo build --release -p bbdown-gui
# 产物：target\release\bbdown-gui.exe
```

### 界面能力

- **解析预览**：粘贴链接后先「解析」查看标题、UP 主、分P列表与登录态，再「加入队列」
- **智能链接识别**：支持完整链接、无协议头链接（如 `bilibili.com/video/BV…`）、分享文案中夹带的链接以及裸 `BV`/`av`/`ep` 号
- **扫码登录**：Cookie 输入框右侧点击「扫码登录」，用 B 站手机 App 扫码确认后自动写入 `BBDown.data` 并填入 Cookie；二维码过期可一键刷新
- **画质与编码**：一键切换 1080P 高码率 / 4K / 8K / 480P 等清晰度，以及 HEVC / AVC / AV1 编码优先级
- **任务队列**：串行执行、自绘进度条、实时速度、已下载/总大小、分P计数与后端标识，单页失败不中断其余分P
- **实时日志**：右侧日志面板，保留最近 400 行
- **高级设置**（可折叠，自动持久化）：
  - 下载器：FluxDown（独立实例）/ 原生分片引擎 / aria2 RPC 切换；FluxDown 可配置路径、私有数据目录、是否隔离运行与自动拉起，外部模式可填服务地址与令牌；aria2 可填 RPC 地址与 Token
  - 引擎与流水线：Web/TV/APP/INTL 接口切换、地区、语言、并发数、分片大小（MiB）、分P间隔、单P/多P 文件名模板，以及仅视频、跳过字幕、跳过封面、简单混流、保留 AI 字幕、记录已下载等开关
- **输入体验**：超长链接在输入框内水平滚动并裁剪，不再溢出或遮挡按钮
- **持久化**：设置保存到 `%LOCALAPPDATA%\BBDown\gui\config.json`

GUI 默认使用**内置 FluxDown 的独立实例模式**（见下文），同时内置原生分片引擎作为自动回退。GUI 仅支持 Windows；其它平台编译为占位二进制，不引入 GPUI 依赖。

## 📦 安装

**环境要求**：Rust 1.80+ 与 ffmpeg（需在 `PATH` 中，或用 `--ffmpeg-path` 指定）。

### 方式一：下载预编译二进制

前往 [latest Release](https://github.com/LianXia233/BBDown/releases/tag/latest)：

| 文件 | 平台 | 说明 |
|---|---|---|
| `bbdown-windows-x86_64-gui.exe` | Windows x86_64 | GPUI 桌面端 |
| `bbdown-windows-x86_64.exe` | Windows x86_64 | 命令行版 |
| `bbdown-linux-x86_64` | Linux x86_64（musl 静态） | 命令行版 |
| `bbdown-linux-arm64` | Linux ARM64 / aarch64（musl 静态） | 命令行版，适用于树莓派 4/5、ARM 服务器等 |
| `bbdown-linux-arm64-a53` | Linux ARM64 Cortex-A53 优化版（musl 静态） | 命令行版，使用 `-C target-cpu=cortex-a53` 编译，适用于瑞芯微、全志、OpenWrt 等 A53 设备 |

### 方式二：从源码构建

```bash
git clone https://github.com/LianXia233/BBDown.git
cd BBDown
cargo build --release -p bbdown-cli
```

产物为 `target/release/bbdown`，也可以直接安装到 `~/.cargo/bin`：

```bash
cargo install --path crates/bbdown-cli
```

## 🚀 快速开始

```bash
# 下载默认画质
bbdown BV17x411w7KC

# 只看有哪些流，不下载
bbdown --only-show-info av170001

# 下载全部分P，指定画质与编码优先级
bbdown -p ALL -q "1080P 高码率,1080P 高清" -e "hevc,av1,avc" BV17x411w7KC

# 指定分P与文件名
bbdown -p 1,3-5 -F "<bvid>-P<pageNumber>" BV17x411w7KC

# 仅音频
bbdown --audio-only BV17x411w7KC

# 仅字幕 / 仅弹幕 / 仅封面
bbdown --sub-only ep123456
bbdown --danmaku-only -d BV17x411w7KC
bbdown --cover-only BV17x411w7KC
```

不带协议头的 `av` / `BV` / `ep` / `ss` / `md` 编号可直接作为 URL 传入；完整链接、无协议头链接以及分享文案中夹带的链接同样支持。

## 🔐 登录

大会员画质、部分番剧与字幕需要登录态。CLI 扫码登录会把凭据写到可执行文件同目录：

```bash
bbdown login      # WEB，写入 BBDown.data
bbdown logintv    # TV，写入 BBDownTV.data
```

终端会渲染二维码，同时在当前目录生成 `qrcode.png`。登录后：

```bash
bbdown BV17x411w7KC          # 自动读取 BBDown.data
bbdown -T BV17x411w7KC       # 自动读取 BBDownTV.data
```

也可以直接传 Cookie 或 token：

```bash
bbdown -c "SESSDATA=xxx; bili_jct=yyy; buvid3=zzz" BV17x411w7KC
bbdown -T -t "<access_token>" BV17x411w7KC
```

> GUI 用户可直接在设置卡片中点击「扫码登录」，无需命令行。

## 🌐 接口选择

| 参数 | 接口 | 适用场景 |
|---|---|---|
| 默认 | Web | 普通稿件、番剧、课程 |
| `-T` | TV | 更高画质，需要 TV 登录态 |
| `-A` | APP gRPC | 杜比、配音轨道；无 token 通常只有 360P |
| `-I` | 国际版 | 港澳台/东南亚剧集，可配合 `--area hk\|tw\|th` |

## 📚 列表与批量

```bash
# 收藏夹
bbdown "https://space.bilibili.com/392959666/favlist?fid=123456"

# 合集 / 系列
bbdown "https://space.bilibili.com/392959666/lists/1560264?type=season"
bbdown "https://space.bilibili.com/392959666/lists/1560264?type=series"

# UP 主投稿：导出 {uname}的投稿视频.txt，再按需逐条下载
bbdown "https://space.bilibili.com/392959666"
```

## ⚡ 下载后端

`--downloader auto|native|fluxdown|aria2`，默认 `auto`：优先 FluxDown，其次 aria2，都不可用时使用原生引擎。

### native

内置异步分片引擎，无外部依赖。

- `--concurrency`：并发分片数，默认 8
- `--chunk-size`：分片上限（MiB），默认 16
- 断点续传使用 manifest 记录分片布局，调整并发或分片大小后仍可继续
- 每个 206 响应校验 `Content-Range` 起点与实际写入字节
- 服务端忽略 Range 返回 200 时，截断临时文件后重写
- 失败按指数退避重试，临时文件保留以便续传

### FluxDown

通过 FluxDown 官方管理 API `/api/v1/*` 接入，不使用 aria2 兼容的 `/jsonrpc`。可直接连接已有实例，也可由 bbdown 拉起无头版 `fluxdown-agent --server`。

```bash
# 连接已运行的实例
bbdown --downloader fluxdown \
       --fluxdown-url http://127.0.0.1:17800 \
       --fluxdown-token "$FLUXDOWN_TOKEN" \
       BV17x411w7KC

# 自动拉起无头版
bbdown --downloader fluxdown \
       --fluxdown-bin /usr/local/bin/fluxdown-agent \
       --fluxdown-data-dir /var/lib/fluxdown \
       BV17x411w7KC
```

自动拉起时会注入：

- `FLUXDOWN_BIND=127.0.0.1:<port>`
- 随机 `FLUXDOWN_TOKEN` 与 `FLUXDOWN_TOKEN_FORCE=1`
- `FLUXDOWN_DATA_DIR`，默认 `$XDG_CACHE_HOME/bbdown/fluxdown` 或 `~/.cache/bbdown/fluxdown`

提交任务使用 `POST /api/v1/tasks`，轮询 `GET /api/v1/tasks/{id}`；`status=3` 后校验并落盘，`status=4` 抛出引擎错误，`status=2` 报暂停。FluxDown 不可用或失败时自动回落到 native，由 bbdown 拉起的进程会在任务结束时关闭。

#### 独立实例模式（不干扰用户自己的 FluxDown）

`--fluxdown-isolated`（GUI 中默认开启）保证 bbdown 拉起的 FluxDown 与你手动运行的 FluxDown 完全隔离，互不发现、互不附着、互不共享状态：

- **不探测、不附着**已运行的实例（忽略本机已有端口与 `FLUXDOWN_TOKEN` / `FLUXDOWN_URL`）
- 每次启动在 `127.0.0.1:0` 申请一个空闲端口，并生成 32 位随机一次性 token（`FLUXDOWN_BIND` + `FLUXDOWN_TOKEN_FORCE=1`）
- 独立数据目录：Windows `%LOCALAPPDATA%\BBDown\fluxdown-embedded`；macOS `~/Library/Caches/bbdown/fluxdown-embedded`；Linux `$XDG_CACHE_HOME/bbdown/fluxdown-embedded` 或 `~/.cache/bbdown/fluxdown-embedded`
- Windows 下以 `CREATE_NO_WINDOW` 无窗口启动；端口占用时自动换端口重试（最多 4 个）
- 任务失败或超时时尽力 `DELETE`/取消远端任务并等待落盘结束后再回退 native，避免孤儿进程继续写文件

```bash
bbdown --downloader fluxdown --fluxdown-isolated --fluxdown-bin /path/to/fluxdown-agent BV17x411w7KC
```

### aria2

```bash
bbdown --downloader aria2 \
       --aria2-url http://127.0.0.1:6800/jsonrpc \
       --aria2-token "$ARIA2_TOKEN" \
       BV17x411w7KC
```

Cookie、Referer、User-Agent 通过 RPC 的结构化 header 传递，不拼接命令行。

## 📁 输出与文件名

`-F` 控制单P文件名，`-M` 控制多P文件名。占位符大小写敏感：

| 占位符 | 含义 |
|---|---|
| `<videoTitle>` | 视频总标题 |
| `<pageTitle>` | 当前分P标题 |
| `<pageNumber>` / `<pageNumberWithZero>` | 分P序号，后者按总P数补零 |
| `<bvid>` / `<aid>` / `<cid>` | 视频标识 |
| `<dfn>` / `<res>` / `<fps>` | 清晰度、分辨率、帧率 |
| `<videoCodecs>` / `<videoBandwidth>` | 视频编码、码率 |
| `<audioCodecs>` / `<audioBandwidth>` | 音频编码、码率 |
| `<ownerName>` / `<ownerMid>` | UP 主 |
| `<publishDate>` / `<videoDate>` | 发布时间 |
| `<apiType>` | 解析接口类型 |

模板中的 `/`、`\`、`:`、`*`、`?`、`"`、`<`、`>`、`|` 会替换为下划线；结尾没有 `.mp4/.m4a/.flv/.mkv` 时按产物类型补扩展名。

常用输出选项：

- `--skip-mux`：保留分离的音视频文件
- `--simply-mux`：不写入标题/简介等元数据
- `--audio-only` / `--video-only`：只保留一种轨道
- `--work-dir`：指定临时目录
- `--delay-per-page`：分P之间等待秒数
- `--save-archives-to-file`：记录已下载 aid，后续自动跳过

## ⚙️ 配置文件

默认读取当前目录或可执行文件同目录的 `BBDown.config`，也可用 `--config-file` 指定。每行一个参数：

```text
--cookie SESSDATA=xxx; bili_jct=yyy
--dfn-priority 1080P 高码率,1080P 高清
--encoding-priority hevc,av1,avc
--concurrency 8
--downloader auto
```

命令行显式传入的参数优先于配置文件。

## ☁️ HTTP 服务

```bash
BBDOWN_API_TOKEN="<your-token>" bbdown serve --listen 127.0.0.1:23333
```

未设置 `BBDOWN_API_TOKEN` 时会随机生成并打印。服务默认只监听回环地址，所有任务路由都要求：

```http
Authorization: Bearer <token>
```

提交任务：

```bash
curl -X POST http://127.0.0.1:23333/add-task \
  -H "Authorization: Bearer <token>" \
  -H "Content-Type: application/json" \
  -d '{
    "url": "BV17x411w7KC",
    "selectPage": "1",
    "dfnPriority": "1080P 高码率",
    "downloadDanmaku": true
  }'
```

可用字段：`url`、`cookie`、`accessToken`、`selectPage`、`filePattern`、`multiFilePattern`、`workDir`、`dfnPriority`、`encodingPriority`、`useTvApi`、`useAppApi`、`useIntlApi`、`onlyShowInfo`、`audioOnly`、`videoOnly`、`skipMux`、`skipSubtitle`、`skipCover`、`downloadDanmaku`、`simplyMux`、`interactive`、`showAll`、`hideStreams`、`language`、`area`、`host`、`epHost`、`tvHost`、`ffmpegPath`、`concurrency`、`delayPerPage`、`saveArchivesToFile`、`callbackWebHook`。

查询与清理：

```text
GET  /get-tasks
GET  /get-tasks/running
GET  /get-tasks/finished
GET  /get-tasks/{id}
GET  /remove-finished
GET  /remove-finished/{id}
GET  /remove-finished/failed
```

任务完成后可向 `callbackWebHook` 发送结果。`workDir` 会拒绝绝对路径与 `..`。

## 🗂️ 项目结构

```text
crates/
├── bbdown-core       # URL/ID 解析、WBI、接口客户端、playurl、字幕、弹幕、模板、扫码登录
├── bbdown-download   # native 分片引擎、aria2 RPC、FluxDown REST（含独立实例模式）、后端选择
├── bbdown-mux        # ffmpeg 参数、混流、章节、封面、字幕、FLV 拼接
├── bbdown-engine     # UI 无关的任务流水线：preview / run_job / 事件流
├── bbdown-cli        # 命令行、交互、扫码登录、HTTP 服务（薄封装在 engine 之上）
└── bbdown-gui        # Windows GPUI 桌面端（仅 Windows 编译）
```

设计约定：

- `BiliClient` 持有 cookie、UA、host 与 WBI key，任务之间互相隔离
- 错误统一为 `anyhow::Result`，外部进程退出码与响应体保留在错误链中
- 网络请求默认使用 rustls 校验，不提供关闭证书校验的开关
- 所有混流统一走 ffmpeg
- 核心逻辑集中在 `bbdown-engine`，CLI 与 GUI 共用同一套事件驱动的流水线；GUI 通过 `report_progress` 接收高频进度事件并自绘进度
- 被下载任务的工作目录不会 `set_current_dir`，所有路径按任务根目录绝对化，适合同进程并发
- DASH 主源失败时按备选地址自动切换；批量分P单页失败继续处理其余页并汇总结果

## 🛠️ 开发与贡献

欢迎提交 Issue 与 Pull Request，参与前请阅读 [CONTRIBUTING.md](CONTRIBUTING.md)。

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace --locked
```

测试覆盖 BV 转换、输入链接解析（含无协议头/分享文案）、WBI 参数、模板渲染、分片续传、FluxDown REST（含独立实例默认值校验）、APP protobuf、HTTP 服务鉴权与路径校验。

GitHub Actions（**仅使用 Node24 原生版 actions**）在 Linux 上运行格式检查、Clippy 与测试，并交叉编译三个 musl 静态 Linux 目标：`x86_64`、`aarch64`（通过 zigbuild）与 `aarch64` Cortex-A53 优化版；在 Windows 上额外对 `bbdown-gui` 运行 `cargo clippy --all-targets -- -D warnings` 并构建 `bbdown-gui.exe`。所有产物统一随 `latest` Release 发布，发布采用覆盖上传（`gh release upload --clobber`），更新期间旧资产链接保持可用。Linux 上 `bbdown-gui` 编译为占位程序，不影响工作区测试。

## 🙏 致谢与许可

本项目是 [nilaoda/BBDown](https://github.com/nilaoda/BBDown) 的 **Fork**，在其设计、接口逻辑与使用方式的基础上，使用 Rust + Tokio 进行了重写，并扩展了 GPUI Windows 桌面端、独立 FluxDown 实例、扫码登录与高级设置等能力。感谢原项目作者 nilaoda 及所有贡献者。

本项目与原项目均采用 [MIT](LICENSE) 许可，原始版权归 nilaoda（2020）所有，Rust 重写与新增部分的版权归 LianXia233 及贡献者所有。

通过独立进程与官方 HTTP API 调用 FluxDown，不链接其库；分发或修改 FluxDown 时请遵守其 AGPL-3.0。
