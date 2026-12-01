# BBDown.rs

BBDown 的 Rust + Tokio 重写版。目标不是逐行翻译 C#，而是把"解析 → 选流 → 下载 → 混流 → 清理"这条链路重新组织成可测试、可替换下载后端、无全局状态的工作区。

- 原实现：`LianXia233/BBDown`（C# / net8.0 / NativeAOT，6594 行）
- 本实现：Rust 2021 / Tokio / 8039 行（含测试），`clippy -D warnings` 零告警，39 项单测（含本地 Range 服务器与 `serve` 鉴权回归）
- 审查结论与缺陷清单：见 [REVIEW.md](REVIEW.md)

## 构建

```bash
# Rust 1.80+，需要 ffmpeg（混流/封面/字幕）
cargo build --release -p bbdown-cli
# 产物：target/release/bbdown
```

```bash
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

## 使用

```bash
# 只看流，不下载
bbdown --only-show-info av170001

# 下载 P1，自定义文件名（模板变量见下表）
bbdown -p 1 -F "<bvid>-P<pageNumber>" BV17x411w7KC

# 下载全部分P，1080P 高码率优先，HEVC 优先，8 并发
bbdown -p ALL -q "1080P 高码率,1080P 高清" -e "hevc,av1,avc" --concurrency 8 BV17x411w7KC

# 仅音频 / 仅字幕 / 仅弹幕
bbdown --audio-only BV17x411w7KC
bbdown --sub-only ep123456
bbdown --danmaku-only -d BV17x411w7KC

# 需要登录态（大会员画质、字幕）
bbdown -c "SESSDATA=xxx; bili_jct=yyy; buvid3=zzz" BV17x411w7KC

# 使用 TV 接口（更高画质，需要 access_token）
bbdown -T -t "<access_token>" BV17x411w7KC
# 已执行过 `bbdown logintv` 的话，-T 会自动读取 BBDownTV.data，无需再传 -t
bbdown -T BV17x411w7KC

# APP gRPC 接口（支持杜比/配音轨道；无 token 时通常只有 360P）
bbdown -A av170001

# 国际版（港澳台/东南亚番剧）
bbdown -I ep123456

# 扫码登录，生成 BBDown.data / BBDownTV.data
bbdown login
bbdown logintv

# 收藏夹 / 合集 / 系列
bbdown "https://space.bilibili.com/392959666/favlist?fid=123456"
bbdown "https://space.bilibili.com/392959666/lists/1560264?type=season"

# 本机 HTTP 任务服务（默认 127.0.0.1:23333，强制 Bearer token）
bbdown serve --listen 127.0.0.1:23333
```

### 文件名模板

`-F`（单P）/ `-M`（多P）支持以下占位符（大小写敏感）：

| 占位符 | 含义 |
|---|---|
| `<videoTitle>` | 视频总标题（已清洗非法字符） |
| `<pageTitle>` | 当前分P标题 |
| `<pageNumber>` / `<pageNumberWithZero>` | 分P序号（后者按总P数补零） |
| `<bvid>` `<aid>` `<cid>` | 标识 |
| `<dfn>` `<res>` `<fps>` | 清晰度、分辨率、帧率 |
| `<videoCodecs>` `<videoBandwidth>` | 视频编码、码率 |
| `<audioCodecs>` `<audioBandwidth>` | 音频编码、码率 |
| `<ownerName>` `<ownerMid>` | UP 主 |
| `<publishDate>` `<videoDate>` | 发布时间 |
| `<apiType>` | 解析接口类型 |

模板中的 `/`、`\`、`:`、`*`、`?`、`"`、`<`、`>`、`|` 会被替换为下划线。若结尾没有 `.mp4/.m4a/.flv/.mkv`（大小写不敏感），程序按产物类型补 `.mp4` 或 `.m4a`；已有扩展名则保留。

### 配置文件

默认读取当前目录或可执行文件同目录的 `BBDown.config`，也可 `--config-file path`。格式为每行一个参数：

```
--cookie SESSDATA=xxx; bili_jct=yyy
--dfn-priority 1080P 高码率,1080P 高清
--concurrency 8
--downloader auto
```

命令行显式传入的参数优先于配置文件。

## 下载后端

`--downloader auto|native|fluxdown|aria2`，默认 `auto`：先探测 FluxDown（存活或可自动拉起），再探测 aria2，都不可用则回落到内置原生引擎。

### 内置原生引擎（native）

- Range 分片，`--chunk-size`（默认 16 MiB）为单个分片的上限，`--concurrency`（默认 8）为并发数；分片数 = max(并发数, ceil(大小 / chunk-size))
- 断点续传：分片布局记录在 manifest 中，改并发/chunk 后仍能续传；每个 206 响应都校验 `Content-Range` 起点与请求一致，并校验实际写入字节
- 服务器忽略 Range 返回 200 时，截断临时文件后重写，不会残留旧数据
- 指数退避重试，失败保留临时文件以便续传

### FluxDown（官方 REST API）

[FluxDown](https://github.com/zerx-lab/FluxDown) 是 Rust + Tokio 的下载引擎。本项目**不使用 aria2 兼容的 `/jsonrpc`**，而是走它的原生管理 API `/api/v1/*`，并可直接拉起无头/CLI 版本 `fluxdown-agent --server`：

```bash
# 方式一：已有正在运行的 FluxDown（桌面端需手动开启管理 API，无头版默认开启）
bbdown --downloader fluxdown \
       --fluxdown-url http://127.0.0.1:17800 \
       --fluxdown-token "$FLUXDOWN_TOKEN" \
       BV17x411w7KC

# 方式二：由 bbdown 自动拉起无头版（给出二进制路径即可）
bbdown --downloader fluxdown \
       --fluxdown-bin /usr/local/bin/fluxdown-agent \
       --fluxdown-data-dir /var/lib/fluxdown \
       BV17x411w7KC
```

- 启动：`fluxdown-agent --server`，注入 `FLUXDOWN_BIND=127.0.0.1:<port>`、随机 `FLUXDOWN_TOKEN`、`FLUXDOWN_TOKEN_FORCE=1`、`FLUXDOWN_DATA_DIR`，轮询 `/ping` 最多 10 秒
- 提交：`POST /api/v1/tasks`，字段为 `url`/`fileName`/`saveDir`/`headers`/`userAgent`/`referrer`/`cookies`/`segments`
- 轮询：`GET /api/v1/tasks/{id}`，按 `downloadedBytes/totalBytes` 显示进度
- 完成：`status=3` 后校验文件，必要时按 FluxDown 实际 `saveDir/fileName` 改名到目标路径；`status=4` 抛出 `errorMessage`；`status=2` 报暂停
- 不可用或失败时自动回落 native；进程由 bbdown 拉起时在任务结束时关闭
- 不链接其库：FluxDown 为 AGPL-3.0，通过独立进程 + HTTP 调用保持本项目 MIT

### aria2

`--aria2-url`（默认 `http://127.0.0.1:6800/jsonrpc`）+ `--aria2-token`，同样走 RPC，header 结构化传递。

## 架构

```
crates/
├── bbdown-core       # ID 解析、BV↔av、WBI、API 客户端、playurl、字幕、弹幕、模板
├── bbdown-download   # native 分片引擎 + aria2 RPC + FluxDown REST + 后端选择
├── bbdown-mux        # ffmpeg 参数、混流、章节、封面、字幕、FLV 拼接
└── bbdown-cli        # clap、流水线、交互、归档
```

关键约定：

- 无全局可变状态。`BiliClient` 持有 cookie/UA/host/WBI key，任务间隔离。
- 错误一律 `anyhow::Result` 向上抛，ffmpeg/aria2 退出码与响应体都保留在错误链里。
- `process_page` / `process_flv` / `mux_and_cleanup` 拆分，没有 `goto`。
- 所有网络请求默认 rustls 校验，不提供"关闭证书校验"的开关。

## 能力对照（C# → Rust）

| 能力 | 状态 | 说明 |
|---|---|---|
| Web 接口解析（av/BV/ep/ss/md） | ✅ | 含 WBI 签名、buvid 指纹自动获取 |
| 番剧 / 课程（pgc/cheese） | ✅ | 播放地址、字幕、章节 |
| TV 接口 | ✅ | `-T` + `access_token` |
| APP 接口（gRPC） | ✅ | 手写 protobuf，含杜比/配音轨道；`-A` |
| 国际版接口 | ✅ | `-I`，含 BiliPlus 代理参数 |
| 分P / 选集 | ✅ | `-p 1,3-5,LAST,ALL` |
| 清晰度/编码优先级 | ✅ | `-q` / `-e`，稳定排序 |
| 交互选流 | ✅ | `--interactive` |
| 多分片下载 / 续传 | ✅ | 原生引擎 |
| aria2 | ✅ | JSON-RPC，独立后端保留 |
| FluxDown | ✅ | 官方 REST `/api/v1/*`，可自动拉起无头版 |
| ffmpeg 混流 | ✅ | 元数据、章节、封面、字幕 |
| 弹幕 XML → ASS | ✅ | `-d` |
| 字幕（含 AI 字幕过滤） | ✅ | `--keep-ai` |
| 封面 | ✅ | `--skip-cover` 可关 |
| 归档跳过 | ✅ | `--save-archives-to-file` |
| 收藏夹 / 合集 / 系列 | ✅ | `favlist` / `lists?type=season|series` / `medialist` |
| UP 主空间 | ⚠️ | 导出 `{uname}的投稿视频.txt`，与原实现一致（不直接批量下载） |
| 背景音频 / 角色配音 | ✅ | APP 接口解析并作为额外音轨参与 ffmpeg 混流 |
| MP4Box 混流 | ❌ | 按要求统一走 ffmpeg（`--use-mp4box` 仅兼容接受） |
| TV / WEB 扫码登录 | ✅ | `bbdown login` / `bbdown logintv` |
| `--api` HTTP 服务 | ✅ | `bbdown serve`，默认仅监听 127.0.0.1 且强制 Bearer token |
| FluxDown 官方 API | ✅ | `/api/v1/*` + 可自动拉起 `fluxdown-agent --server` |
| 旧版 CLI 参数兼容 | ✅ | `--use-aria2c`、`--aria2c-args`、`--force-http`、`--skip-ai` 等 |

## 许可

本项目 MIT。FluxDown 通过独立进程的官方 HTTP API 调用，不构成衍生作品；分发时请遵守 FluxDown 自身的 AGPL-3.0。
