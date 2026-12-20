# BBDown

BBDown 的 Rust + Tokio 重写版：一个面向哔哩哔哩的视频、番剧、课程与弹幕下载器。

解析、选流、下载、混流、清理全部在同一个异步运行时内完成；下载后端可切换，混流统一交给 ffmpeg，不使用全局可变状态。

## 功能

- 视频：普通稿件、分P、互动视频、番剧、课程、国际版剧集
- 列表：收藏夹、合集、系列、UP 主投稿（导出地址清单）
- 接口：Web、TV、APP gRPC、国际版
- 画质：清晰度与编码优先级、交互选流、仅音视频、仅字幕/封面/弹幕
- 轨道：视频、音频、杜比、FLAC、背景音频、角色配音
- 混流：ffmpeg，写入标题、简介、UP 主、章节、封面、字幕
- 弹幕：XML 与 ASS 同时输出
- 下载：原生分片、FluxDown、aria2，支持断点续传
- 登录：WEB / TV 扫码，凭据保存到本地
- 服务：内置 HTTP 任务接口，Bearer token 鉴权

## 安装

要求 Rust 1.80+ 与 ffmpeg（需在 `PATH`，或用 `--ffmpeg-path` 指定）。

```bash
git clone https://github.com/LianXia233/BBDown.git
cd BBDown
cargo build --release -p bbdown-cli
```

产物为 `target/release/bbdown`，也可以直接安装到 `~/.cargo/bin`：

```bash
cargo install --path crates/bbdown-cli
```

## Windows 桌面端（GPUI GUI）

`crates/bbdown-gui` 提供基于 [GPUI](https://github.com/zed-industries/zed/tree/main/crates/gpui) 的 Windows 原生桌面界面（默认白色毛玻璃主题、单窗口）：

```powershell
cargo build --release -p bbdown-gui
# 产物：target\release\bbdown-gui.exe
```

界面能力：

- 默认**白色毛玻璃（亚克力）主题**：窗口启用 `WindowBackgroundAppearance::Blurred`（DWM Acrylic 模糊），面板/输入框/卡片为半透明白色叠层；同时强制浅色标题栏（`DWMWA_USE_IMMERSIVE_DARK_MODE=0`，Win11 上把标题栏染成近白玻璃色）以匹配内容

- 粘贴链接 / BV / av / ep / 合集空间链接后先「解析」预览（标题、UP 主、分P列表、登录态），再「加入队列」
- 画质与编码优先级一键切换（1080P 高码率 / 4K / 8K / 1080P / 480P；HEVC / AVC / AV1）
- 仅音频、下载弹幕、跳过混流、原生下载 / 内置 FluxDown 开关
- 串行任务队列：自绘进度条、实时速度、已下载 / 总大小、分P计数、后端标识，单页失败不中断其余分P
- 右侧实时日志（保留最近 400 行）
- 设置（输出目录、Cookie、ffmpeg 路径）持久化到 `%LOCALAPPDATA%\BBDown\gui\config.json`

GUI 默认使用**内置 FluxDown 的独立实例模式**（见下文），同时内置原生分片引擎作为自动回退。GUI 仅支持 Windows；其它平台编译为占位二进制，不引入 GPUI 依赖。

## 快速开始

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

不带协议头的 `av` / `BV` / `ep` / `ss` / `md` 编号可以直接作为 URL 传入，完整链接同样支持。

## 登录

大会员画质、部分番剧与字幕需要登录态。扫码登录会把凭据写到可执行文件同目录：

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

## 接口选择

| 参数 | 接口 | 适用场景 |
|---|---|---|
| 默认 | Web | 普通稿件、番剧、课程 |
| `-T` | TV | 更高画质，需要 TV 登录态 |
| `-A` | APP gRPC | 杜比、配音轨道；无 token 通常只有 360P |
| `-I` | 国际版 | 港澳台/东南亚剧集，可配合 `--area hk|tw|th` |

## 列表与批量

```bash
# 收藏夹
bbdown "https://space.bilibili.com/392959666/favlist?fid=123456"

# 合集 / 系列
bbdown "https://space.bilibili.com/392959666/lists/1560264?type=season"
bbdown "https://space.bilibili.com/392959666/lists/1560264?type=series"

# UP 主投稿：导出 {uname}的投稿视频.txt，再按需逐条下载
bbdown "https://space.bilibili.com/392959666"
```

## 下载后端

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

## 输出与文件名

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

## 配置文件

默认读取当前目录或可执行文件同目录的 `BBDown.config`，也可用 `--config-file` 指定。每行一个参数：

```text
--cookie SESSDATA=xxx; bili_jct=yyy
--dfn-priority 1080P 高码率,1080P 高清
--encoding-priority hevc,av1,avc
--concurrency 8
--downloader auto
```

命令行显式传入的参数优先于配置文件。

## HTTP 服务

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

## 项目结构

```text
crates/
├── bbdown-core       # URL/ID 解析、WBI、接口客户端、playurl、字幕、弹幕、模板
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

## 开发

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

测试覆盖 BV 转换、WBI 参数、模板渲染、分片续传、FluxDown REST（含独立实例默认值校验）、APP protobuf、HTTP 服务鉴权与路径校验。

GitHub Actions 在 Windows 上额外对 `bbdown-gui` 运行 `cargo clippy --all-targets -- -D warnings` 并构建 `bbdown-gui.exe`，随 Release 一起发布为 `bbdown-windows-x86_64-gui.exe`。Linux 上 `bbdown-gui` 编译为占位程序，不影响工作区测试。

## 许可

MIT，见 [LICENSE](LICENSE)。

通过独立进程与官方 HTTP API 调用 FluxDown，不链接其库；分发或修改 FluxDown 时请遵守其 AGPL-3.0。
