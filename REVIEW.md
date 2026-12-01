# BBDown 代码审查报告

审查对象：`LianXia233/BBDown`（上游 `nilaoda/BBDown` 的 fork）
审查基线：`master` @ `259a5558`
规模：34 个 C# 文件、6594 行；`net8.0` + NativeAOT
方法：逐文件静态审查 → 关键路径逐行核对行号 → 与重写后的 Rust 实现对照 → 真实接口/真实视频端到端验证

结论先说：**没有发现会导致 RCE 的解析漏洞，但存在 2 个可直接利用的安全问题（全局关闭 TLS 校验、本地 HTTP 服务无鉴权且可写任意路径），以及多个会造成"看起来成功、实际失败/数据损坏"的功能缺陷（混流退出码恒为 0、断点续传永远重试失败、Range 回退不截断、番剧完结标记从未赋值）。**

---

## 一、缺陷总览

| 级别 | 数量 | 代表问题 |
|---|---|---|
| P0 安全 | 2 | TLS 证书校验被关闭；`/add-task` 无鉴权 + 任意源 CORS + 输出路径可控 |
| P1 功能/安全 | 9 | 混流失败静默、续传校验错误、Range 200 不截断、`IsBangumiEnd` 死逻辑、交互输入崩溃、并发不可控、静态配置竞态 |
| P2 质量 | 12 | 死代码、重复逻辑、`goto`、命令行猜参数顺序、无退避重试、错误信息丢失等 |

---

## 二、P0：安全

### P0-1 全局关闭 TLS 证书校验

`BBDown.Core/Util/HTTPUtil.cs:13-16`

```csharp
ServerCertificateCustomValidationCallback = (sender, cert, chain, sslPolicyErrors) => true
```

这是进程级 `HttpClient` 的单例配置，所有请求（包括携带 `SESSDATA` 的下载、字幕、投稿信息）都走它。

- 触发条件：任何一次中间人劫持，无需用户操作。
- 影响：Cookie / `access_token` / 视频内容可被任意篡改或窃取；下载的"视频"可被替换为任意文件。
- 为什么危险：B 站下载链接多为 http/upos CDN，本身已经不做传输保护，再把 API 的 TLS 也关掉，等于全链路裸奔。
- 修复：删除该回调；确有自签需求时改为可配置的 `--insecure` 开关，且仅对指定主机生效。
- Rust 侧：`reqwest` 默认 rustls 校验，无此逻辑（`bbdown-core/src/api.rs`）。

### P0-2 本地 HTTP API 无鉴权，且能把文件写到任意路径

相关位置：

- `BBDown/Program.cs:173` 默认监听 `http://0.0.0.0:23333`
- `BBDown/BBDownApiServer.cs:35-44` CORS `AllowAnyOrigin / AllowAnyMethod / AllowAnyHeader`
- `BBDown/BBDownApiServer.cs:60` `MapPost("/add-task", ...)`
- `ServeRequestOptions` 直接绑定完整的 `MyOption`，包含 `-F/--file-pattern` 与 `--work-dir`

攻击链：用户开着 `--api` 下载 → 访问任意恶意网页 → 页面 JS 向 `http://127.0.0.1:23333/add-task` POST 一个任务，`-F "../../../.ssh/authorized_keys"` 之类模板配合可控的标题/分P名，即可在进程权限内写文件；监听 `0.0.0.0` 时同一局域网内也无需网页，直接 curl 即可。

- 影响：任意文件写入（覆盖配置、写计划任务、写 SSH key），以及被当作下载代理/带宽滥用。
- 修复：默认只绑 `127.0.0.1`；强制 Bearer token（启动时随机生成并打印）；任务参数白名单化，禁止 `-F` 中出现路径分隔符与 `..`，`--work-dir` 限定在配置根目录内；CORS 只允许显式配置的来源。
- Rust 侧：已提供 `bbdown serve`，默认 `127.0.0.1:23333`；强制 Bearer token（`BBDOWN_API_TOKEN` 或启动时随机生成并打印）；请求中的 `workDir` 拒绝绝对路径与 `..`；回调 webhook 仅接受 http/https。

### 补充：凭据出现在命令行（P1 安全）

`BBDown/BBDownAria2c.cs:26-30`

```csharp
headerArgs += $" --header=\"Cookie: {Core.Config.COOKIE}\"";
await RunCommandCodeAsync(ARIA2C, $"... {headerArgs} {extraArgs} \"{url}\" ...");
```

- 同机任意用户 `ps aux` / `/proc/*/cmdline` 可直接读到完整 Cookie；`extraArgs` 由配置拼入且未转义引号，可注入额外 aria2 参数。
- 修复：走 aria2 JSON-RPC，把 header 作为结构化的 `header` 数组传递；必须用命令行时改为 `--header-file`（0600 临时文件）。
- Rust 侧：`bbdown-download/src/aria2.rs` 通过 RPC 传 header 数组，不落命令行。

---

## 三、P1：功能缺陷

### P1-1 混流/合并失败永远检测不到

`BBDown/BBDownMuxer.cs:21-40`

```csharp
int code = 0;          // 之后从未赋值
...
p.WaitForExit();
return code;           // 恒为 0
```

调用方却按 `if (code != 0 || !File.Exists(savePath) ...)` 判断失败（如 `Program.cs:759`）。后果：

- ffmpeg 返回非 0（编码不支持、磁盘满、字幕字体缺失）时，程序继续往下走；
- `MergeFLV` 同理，合并失败也当作成功；
- 随后 `Thread.Sleep(200)` 就删掉临时分片，原始数据一起没了，用户只得到一个 0 字节或半成品文件。

修复：`return p.ExitCode;`，并在删除临时文件前校验产物可被 `ffprobe` 打开。
Rust 侧：`bbdown-mux` 用 `tokio::process::Command` 并检查 `status.success()`，失败即返回错误并保留临时文件。

### P1-2 断点续传的完成校验写错，续传必然失败

`BBDown/BBDownDownloadUtil.cs:73-74`

```csharp
if (response.Content.Headers.ContentLength != null &&
    (response.Content.Headers.ContentLength != new FileInfo(tmpName).Length))
    throw new Exception("Retry...");
```

`Content-Length` 在 206 响应里是**本次剩余字节数**，而临时文件长度是**已下载的总字节数**。只要发生过一次中断，两者必然不相等：

- 单线程：续传成功后仍抛 `Retry...`，重试 3 次后整体失败（`DownloadFileAsync:96-107`）；
- 多线程：每个分片同样抛错，`catch (Exception)` 里 `goto reDown` 重试 3 次后抛 `Failed to download clip`（`:136-152`）。

也就是说 `#1050` 之后"断点续传"在代码层面仍不可用，只是错误提示变成了重试。

修复：比较"响应声明的剩余长度"与"本次实际写入字节数"，或解析 `Content-Range: bytes a-b/total` 校验 `a` 与文件长度一致；成功后用 `total` 校验最终大小。
Rust 侧：`native.rs` 以 `Content-Range` 起点对齐 + 实际写入计数校验，不存在该比较。

### P1-3 服务器忽略 Range 返回 200 时，不截断旧文件

`BBDown/BBDownDownloadUtil.cs:50-55`

```csharp
if (response.StatusCode == HttpStatusCode.OK) {
    downloadedBytes = 0;
    fileStream.Seek(0, SeekOrigin.Begin);   // 只回退指针，没有 SetLength(0)
}
```

若临时文件此前已有内容且比新内容长，尾部旧字节会保留，产出**内容错位/尾部损坏**的文件；多线程分片合并后表现为花屏或时长异常，且没有任何校验能发现。

修复：`fileStream.SetLength(0)` 后再写；或每次重试使用新的临时文件并原子替换。
Rust 侧：`native.rs` 对 200 响应直接 `truncate(0)` 并从头写。

### P1-4 `IsBangumiEnd` 从未被赋值，番剧分集逻辑是死分支

- 声明：`BBDown.Core/Entity/VInfo.cs:32`
- 读取：`BBDown/Program.cs:345`、`:665`、`:755`
- 全仓库没有任何赋值点（`grep IsBangumiEnd` 只有这 4 处）

后果：`bangumi && !vInfo.IsBangumiEnd` 恒为 `true`，番剧永远按"未完结/多P"处理：最后一集仍然把分集标题拼进文件名、封面删除与目录清理的判定也跟着偏。

修复：从 `api` 返回的 `isFinish`/`total` 与 `pages` 计算，或直接删掉该字段、改用"是否还有下一集"判断。
Rust 侧：以 `pages.len() > 1` 与 `is_last` 显式传参，不再依赖未初始化字段。

### P1-5 交互选择直接 `Convert.ToInt32`，非法输入必崩

`BBDown/Program.Methods.cs:484`、`:492`，`BBDown/Program.cs:700`

```csharp
vIndex = Convert.ToInt32(Console.ReadLine());
...
if (vIndex > dfns.Count || vIndex < 0) vIndex = 0;
```

- 输入非数字（空行、字母、中文）抛 `FormatException`，整个任务退出；
- 边界用 `>` 而非 `>=`，输入等于 `Count` 时通过校验，随后 `dfns[vIndex]` 越界抛 `ArgumentOutOfRangeException`。

修复：循环读取直到合法，`0 <= i < Count`；EOF 时回退默认值。
Rust 侧：`read_index` 循环解析，非法输入重新提示，范围 `0..len`。

### P1-6 多线程并发度不可控、进度统计 O(n²)

`BBDown/BBDownDownloadUtil.cs:136`、`:146`

- `Parallel.ForEachAsync` 不传 `MaxDegreeOfParallelism` 时默认等于 CPU 核数，`--multi-thread` 只是个布尔开关，用户无法限制并发；在 2 核机器上下 32 个分片实际只有 2 个并发，在 64 核机器上会同时打满 CDN。
- 进度回调里 `clipProgress.Values.Sum()` 每次都对全部字典求和，且一次回调调用两遍；分片数 n 时总复杂度 O(n²)，大文件 + 高并发下进度条本身成为瓶颈。

修复：显式 `MaxDegreeOfParallelism`，进度用 `Interlocked.Add` 维护单一计数器。
Rust 侧：`--concurrency` 直接映射 `Semaphore`，进度用 `AtomicU64` 累加。

### P1-7 全局静态配置在多任务下相互覆盖

`BBDown/Program.cs:217-218` 每个任务都会写 `Config.COOKIE` / `Config.TOKEN`，而 `Config` 是 `public static`；`BBDownApiServer` 的 `/add-task` 允许多任务并行（`AddDownloadTaskAsync` 未加锁）。

后果：A 任务的 Cookie 被 B 任务覆盖，下载 403/412，或把 A 的凭据用在 B 的请求上；WBI 密钥同理。
修复：把配置收敛为实例（`Client` 持有 cookie/token/wbi key），或至少按任务快照传递。
Rust 侧：`BiliClient` 持有 cookie/UA/host，无全局可变状态。

### P1-8 文件体积获取用完整 GET

`BBDown/BBDownDownloadUtil.cs:196-212`

```csharp
var response = await AppHttpClient.SendAsync(request, HttpCompletionOption.ResponseHeadersRead);
long totalSizeBytes = response.Content.Headers.ContentLength ?? 0;
```

为了一个 `Content-Length` 发完整 GET：CDN 会计流量，部分节点还会预取；`ContentLength` 为空时返回 0，`GetAllClips` 直接返回空列表，多线程路径静默不下载、最终 `File.Exists` 失败。

修复：`HEAD`，失败再退回 `GET` + `Range: bytes=0-0`；`size <= 0` 时回退单线程流式下载。
Rust 侧：`probe_len` 先 HEAD 再 Range 回退，`size == 0` 时走单流。

---

## 四、P2：冗余、脆弱与可维护性

### 4.1 死代码

| 位置 | 内容 | 处理 |
|---|---|---|
| `BBDown/BBDownUtil.cs:379-383` | `GetSession` 只有 `throw new NotImplementedException()`，无调用 | 删除 |
| `BBDown/Program.Methods.cs:23-70` | `--add-dfn-subfix`、`--aria2c-proxy`、`--only-hevc/avc/av1`、`--no-padding-page-num`、`--bandwith-ascending` 全是 deprecated 兼容层 | 收敛为一条警告 + 迁移文档 |
| `BBDown/Program.cs:823` | `SortTracks` 用 `Environment.CommandLine.IndexOf("--encoding-priority") < IndexOf("--dfn-priority")` 猜参数先后顺序 | 改为显式的 `--sort-by` 或固定"清晰度优先" |
| `BBDown.Core/Fetcher/BangumiInfoFetcher.cs:76` | 番剧也设 `IsCheese = true`，与 `CheeseInfoFetcher` 语义混淆 | 改为 `false`，cheese 专用字段独立 |

### 4.2 重复实现

- `Program.cs` 的 DASH 分支与 FLV 分支各有一份近乎相同的"删视频/删字幕/删音频/删章节/删封面/删目录"清理代码（约 `:660-682` 与 `:755-775`），改一处漏一处。
- `SortTracks` 两个重载逻辑重复，仅排序键顺序不同。
- 三个 `*InfoFetcher` 的构造函数都是同一套 `required` 参数样板，字段赋值重复。
- 交互选流在 `Program.cs:700` 与 `Program.Methods.cs:484` 各写一遍。

### 4.3 结构问题

- `Program.DownloadPageAsync` 单方法近 400 行，内含 `goto reParse`、`goto downloadPage` 两处跳转，状态机不可读、不可测。
- `BBDownConfigParser.cs:55` 整段 `catch (Exception)` 静默吞掉配置错误，用户写错 key 只会"配置没生效"。
- `Thread.Sleep(200)` 再删临时文件（`Program.cs:674`、`:764`）是拿时间赌文件句柄释放，应等待 ffmpeg 退出并检查产物。
- `FormatSavePath` 只认小写 `.mp4`（`Program.cs:892`），`.MP4` 会变成 `.MP4.mp4`；音频分支 `savePath[..^4] + ".m4a"`（`:658`、`:750`）硬编码扩展名长度。
- WBI 签名（`BBDown.Core/Parser.cs:14-17`）直接拼接未排序、未 URL 编码的参数串；当前参数顺序固定所以能用，但加参数/改顺序即失效。Rust 侧按官方规则排序 + 编码。
- 番剧 playurl 分支只加 `wts` 不做 WBI 签名（`Parser.cs:57` 的三元分支），接口一旦收紧即 403。
- `HTTPUtil` 里 `Connection.Clear()`、`CacheControl no-cache` 属于无效/反效果设置；`EnsureSuccessStatusCode` 丢弃响应体，412/403 时看不到 B 站返回的原因。

---

## 五、重构结果：Rust + Tokio + FluxDown

工作区 `bbdown-rs`，4 个 crate，7369 行（含测试），`cargo clippy -D warnings` 零告警：

| crate | 职责 | 对应 C# |
|---|---|---|
| `bbdown-core` | ID 解析、BV↔av、WBI 签名、API 客户端（web/tv/app/intl/pgc/cheese/收藏夹/合集/系列）、playurl、字幕、弹幕、文件名模板 | `Parser.cs`、`BBDownUtil.cs`、`SubUtil.cs`、`DanmakuUtil.cs`、`Entity/*`、`Fetcher/*` |
| `bbdown-download` | 原生多分片引擎（Range/续传/并发/重试）、aria2 RPC、FluxDown 官方 REST 客户端、后端自动选择 | `BBDownDownloadUtil.cs`、`BBDownAria2c.cs` |
| `bbdown-mux` | ffmpeg 参数构建、混流、章节、封面、字幕、FLV 拼接 | `BBDownMuxer.cs` |
| `bbdown-cli` | clap 命令行、端到端流水线、交互选轨、归档、扫码登录、HTTP 服务 | `Program.cs`、`Program.Methods.cs`、`CommandLineInvoker.cs`、`BBDownApiServer.cs` |

### 设计上的关键改动

1. **无全局可变状态**：`BiliClient` 持有 cookie / UA / host，`Runtime` 持有下载器与 ffmpeg 路径，任务之间互不污染。
2. **错误不再吞**：每一层返回 `anyhow::Result`，ffmpeg/aria2 退出码、HTTP 状态、响应体都进入错误链。
3. **下载器抽象**：`Downloader` 枚举 `native / aria2 / fluxdown / auto`，统一的 `download(url, dest, headers, concurrency)` 接口，失败自动降级。
4. **FluxDown 走官方管理 API，不链接其库**：按要求不再使用 aria2 兼容的 `/jsonrpc`，改为 `POST /api/v1/tasks` + `GET /api/v1/tasks/{id}` 轮询；可自动拉起无头版 `fluxdown-agent --server`（`FLUXDOWN_BIND`/`FLUXDOWN_TOKEN`/`FLUXDOWN_TOKEN_FORCE`/`FLUXDOWN_DATA_DIR`）。FluxDown 是 AGPL-3.0，独立进程 + HTTP 调用保持本项目 MIT。aria2 作为独立后端保留。
5. **分片模型**：半开区间 `[from, to)` + `Content-Range` 对齐 + `SetLength` 截断，消除了原来的 off-by-one 与 200 回退残留。
6. **可测试**：BV 转换、WBI 形状、时长格式化、配置展开、模板渲染均有单测，不依赖网络。

### 已消除的 C# 缺陷对照

| 原缺陷 | Rust 处理 |
|---|---|
| TLS 校验关闭 | 默认 rustls 校验，无开关 |
| 混流退出码恒 0 | `status.success()` + 产物存在性双重校验 |
| 续传比较错 | `Content-Range` 起点 + 实际写入字节校验 |
| 200 不截断 | `truncate(0)` 后重写 |
| `IsBangumiEnd` 死逻辑 | 显式 `is_last` 传参 |
| `Convert.ToInt32` 崩溃 | 循环解析 + 范围校验 |
| 并发度 = CPU 核数 | `--concurrency` 直接控制 `Semaphore` |
| 进度 O(n²) | `AtomicU64` 累加 |
| 完整 GET 取长度 | HEAD → Range 回退 |
| Cookie 进 aria2 命令行 | RPC header 数组 |
| 400 行 `goto` 方法 | 拆分 `process_page` / `process_flv` / `mux_and_cleanup` |
| 静态 `Config` 竞态 | `BiliClient` 实例化 |

---

## 六、验证记录

- `cargo build --workspace`：通过
- `cargo test --workspace`：21 项全部通过（含 FluxDown REST mock 往返、APP protobuf 编解码）
- `cargo clippy --workspace --all-targets -- -D warnings`：零告警
- 真实接口：`av170001` 解析出 10 个分P、3 条视频流（AVC/AV1/HEVC）、1 条 M4A；云主机 IP 无指纹时 412，客户端自动取 `buvid3/buvid4` 后 200
- 真实下载（HTTPS 原生引擎，6 并发）：`BV17x411w7KC.mp4`，6,960,204 字节，`ffprobe` 校验 h264 + aac + mjpeg 封面，时长 199.334s，与源站一致
- 封面清理：修复了最后一 P 后 `170001/170001.jpg` 残留

- APP gRPC：`--only-show-info --use-app-api av170001` 解析 10 个分P；`-p 1` 端到端下载并混流为 5,186,029 字节 HEVC/AAC MP4，`ffprobe` 校验通过（未登录仅 360P）
- 合集：`space.bilibili.com/392959666/lists/1560264?type=season` 解析 36 P，标题/简介/UP 主正确
- 扫码登录：`login` / `logintv` 均能取二维码、终端渲染并写出 `qrcode.png`（456×456 PNG）
- HTTP 服务：带 Bearer token 的 `/add-task` 返回 200，任务完成后状态 `finished/successful`；无 token 返回 401
- 收藏夹：未登录访问返回"没有公开收藏夹"，符合预期
- 国际版 / APP 番剧 / 杜比：需要对应地区或大会员 token，未在无凭据环境实测
- FluxDown：真实 `fluxdown-agent` 未安装，REST 链路以 mock HTTP 测试覆盖；自动拉起逻辑按其源码/OpenAPI 实现

MP4Box 按要求不移植，统一 ffmpeg；`--use-mp4box` 仅做参数兼容。

---

## 七、建议的修复顺序（若继续维护 C# 版本）

1. 立即：恢复 TLS 校验；`--api` 默认绑 `127.0.0.1` + token + 路径白名单；吊销已泄漏的 PAT。
2. 本迭代：`RunExe` 返回退出码；续传校验改用 `Content-Range`；200 回退截断；`IsBangumiEnd` 赋值或删除。
3. 下迭代：交互输入健壮化；并发度参数化；进度原子计数；配置实例化。
4. 清理：删 `GetSession`、deprecated 参数收敛、合并两份清理逻辑、拆 `DownloadPageAsync`。
