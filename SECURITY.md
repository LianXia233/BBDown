# 安全策略

## 支持的版本

仅最新发布的 `latest` 构建与 `master` 分支接收安全修复。

## 报告漏洞

请**不要**通过公开 Issue 披露安全漏洞。请使用 GitHub 的私密漏洞报告功能：

1. 打开仓库的 **Security** → **Report a vulnerability**（GitHub Security Advisories）；
2. 描述漏洞影响、复现步骤与受影响的版本/提交；
3. 我们会尽快确认并在修复后发布说明。

报告时请勿附带真实 Cookie、Token 或其它个人凭据；如需演示，请使用已失效的占位值。

## 范围说明

- 内置 HTTP 服务默认只监听 `127.0.0.1` 并要求 Bearer Token 鉴权，若用户主动监听公网地址导致的风险不在漏洞范围内。
- BBDown 不内置任何账号凭据，登录凭据保存在本地文件中，请妥善保管。
- 通过独立进程与官方 HTTP API 调用 FluxDown，相关安全问题请同时参考 FluxDown 的安全策略。
