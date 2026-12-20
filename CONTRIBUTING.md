# 贡献指南

感谢你愿意为 BBDown 做出贡献！在提交 Issue 或 Pull Request 之前，请先阅读以下约定。

## 提交 Issue

- 使用仓库提供的 Issue 模板，描述清晰、可复现。
- 提问前先搜索已有 Issue，避免重复。
- 请附上系统版本、`bbdown --version`（或 GUI 版本/提交哈希）与完整报错日志；日志中请隐去 Cookie、Token 等敏感信息。
- 安全问题请勿公开提交 Issue，参见 [SECURITY.md](SECURITY.md)。

## 开发环境

- Rust 1.80+（stable 工具链），以及 `rustfmt`、`clippy` 组件
- 运行与测试需要 `ffmpeg` 在 `PATH` 中（或用 `--ffmpeg-path` 指定）
- Windows 桌面端（`bbdown-gui`）仅在 Windows 上编译，依赖 GPUI

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace --locked
```

在 Windows 上额外检查 GUI：

```powershell
cargo clippy --locked -p bbdown-gui --all-targets -- -D warnings
cargo build --release --locked -p bbdown-gui
```

## 代码约定

- 核心逻辑放在 `bbdown-engine`，CLI 与 GUI 只做参数/界面封装，不重复实现下载逻辑。
- 错误统一使用 `anyhow::Result`，保留外部进程退出码与响应体上下文。
- 不引入关闭 TLS 证书校验的开关；网络请求默认使用 rustls。
- 混流统一走 ffmpeg。
- 涉及解析、模板、续传、HTTP 服务的改动请补充单元测试。
- 提交前运行 `cargo fmt` 并确保 Clippy 零警告。

## 提交 Pull Request

- 一个 PR 聚焦一个主题，说明动机、实现方式与验证结果。
- 界面或行为变更请附截图/日志（注意脱敏）。
- 确保 CI 全部通过；合入前可能需要根据 Review 意见调整。
- 提交信息建议使用约定式前缀：`feat:`、`fix:`、`docs:`、`refactor:`、`ci:` 等。

## 行为准则

请保持尊重与友善，围绕技术问题就事论事，不发布广告、无关内容或侵犯他人权益的材料。
