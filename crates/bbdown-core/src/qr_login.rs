//! Bilibili web QR-code login helpers (generate + poll).
//!
//! Used by the desktop GUI; the CLI has its own terminal-rendering variant.

use anyhow::{anyhow, Context, Result};
use reqwest::Client;
use serde_json::Value;

const GENERATE_URL: &str =
    "https://passport.bilibili.com/x/passport-login/web/qrcode/generate?source=main-fe-header";

/// A freshly generated login QR code.
#[derive(Debug, Clone)]
pub struct QrLogin {
    /// Content encoded in the QR image (scanned by the Bilibili app).
    pub url: String,
    /// Key used to poll the login state.
    pub qrcode_key: String,
}

/// Result of polling the QR login state.
#[derive(Debug, Clone)]
pub enum QrPoll {
    /// Not scanned yet.
    Waiting,
    /// Scanned on the phone, waiting for confirmation.
    Scanned,
    /// Confirmed; contains the `name=value; ...` cookie string.
    Confirmed { cookie: String },
    /// QR code expired or was cancelled.
    Expired,
}

fn client() -> Result<Client> {
    Client::builder()
        .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0 Safari/537.36")
        .timeout(std::time::Duration::from_secs(20))
        .build()
        .context("构建 HTTP 客户端失败")
}

/// Request a new web login QR code.
pub async fn web_generate() -> Result<QrLogin> {
    let http = client()?;
    let v: Value = http
        .get(GENERATE_URL)
        .send()
        .await
        .context("请求登录二维码失败")?
        .json()
        .await
        .context("解析登录二维码响应失败")?;
    let url = v
        .pointer("/data/url")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            anyhow!(
                "获取登录二维码失败: {}",
                v["message"].as_str().unwrap_or("未知错误")
            )
        })?
        .to_string();
    let qrcode_key = v
        .pointer("/data/qrcode_key")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    if qrcode_key.is_empty() {
        return Err(anyhow!("登录二维码缺少 qrcode_key"));
    }
    Ok(QrLogin { url, qrcode_key })
}

/// Poll the state of a previously generated QR code.
pub async fn web_poll(qrcode_key: &str) -> Result<QrPoll> {
    let http = client()?;
    let v: Value = http
        .get(format!(
            "https://passport.bilibili.com/x/passport-login/web/qrcode/poll?qrcode_key={qrcode_key}&source=main-fe-header"
        ))
        .send()
        .await
        .context("轮询扫码状态失败")?
        .json()
        .await
        .context("解析扫码状态响应失败")?;
    let code = v
        .pointer("/data/code")
        .and_then(Value::as_i64)
        .unwrap_or(-1);
    match code {
        0 => {
            let redirect = v
                .pointer("/data/url")
                .and_then(Value::as_str)
                .ok_or_else(|| anyhow!("登录成功但未返回凭据"))?;
            let query = redirect.split_once('?').map(|(_, q)| q).unwrap_or(redirect);
            let cookie = query.replace('&', ";").replace(',', "%2C");
            if cookie.is_empty() {
                return Err(anyhow!("登录成功但凭据为空"));
            }
            Ok(QrPoll::Confirmed { cookie })
        }
        86038 => Ok(QrPoll::Expired),
        86090 => Ok(QrPoll::Scanned),
        86101 => Ok(QrPoll::Waiting),
        other => {
            let msg = v["message"].as_str().unwrap_or("未知状态");
            Err(anyhow!("扫码轮询返回异常状态 {other}: {msg}"))
        }
    }
}
