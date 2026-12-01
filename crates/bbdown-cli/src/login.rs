//! Web / TV QR-code login, mirroring `BBDownLoginUtil`.
//!
//! `bbdown login` writes `BBDown.data` next to the executable, `bbdown logintv`
//! writes `BBDownTV.data` (`access_token=...`). Both also render the QR code in
//! the terminal and save a scannable `qrcode.png`.

use std::path::PathBuf;

use anyhow::{anyhow, bail, Context, Result};
use reqwest::Client;
use serde_json::Value;
use tokio::time::{sleep, Duration};

const TV_APPKEY: &str = "4409e2ce8ffd12b8";
const TV_SECRET: &str = "59b43e04ad6965f34319062b478f83dd";

pub fn is_login_command(arg: &str) -> bool {
    matches!(arg, "login" | "logintv")
}

pub async fn run(kind: &str) -> Result<()> {
    match kind {
        "login" => login_web().await,
        "logintv" => login_tv().await,
        other => bail!("未知登录命令: {other}"),
    }
}

fn data_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."))
}

fn client() -> Result<Client> {
    Client::builder()
        .user_agent("Mozilla/5.0")
        .timeout(Duration::from_secs(30))
        .build()
        .context("构建 HTTP 客户端失败")
}

async fn login_web() -> Result<()> {
    let http = client()?;
    println!("获取登录地址...");
    let v: Value = http
        .get("https://passport.bilibili.com/x/passport-login/web/qrcode/generate?source=main-fe-header")
        .send()
        .await?
        .json()
        .await?;
    let url = v
        .pointer("/data/url")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            anyhow!(
                "获取登录二维码失败: {}",
                v["message"].as_str().unwrap_or("未知错误")
            )
        })?;
    let key = v
        .pointer("/data/qrcode_key")
        .and_then(Value::as_str)
        .unwrap_or_default();

    show_qr(url)?;
    println!("请使用 B 站 App 扫描二维码，或扫描 qrcode.png");

    let mut scanned = false;
    loop {
        sleep(Duration::from_secs(1)).await;
        let poll: Value = http
            .get(format!(
                "https://passport.bilibili.com/x/passport-login/web/qrcode/poll?qrcode_key={key}&source=main-fe-header"
            ))
            .send()
            .await?
            .json()
            .await?;
        match poll
            .pointer("/data/code")
            .and_then(Value::as_i64)
            .unwrap_or(-1)
        {
            86038 => bail!("二维码已过期，请重新执行 bbdown login"),
            86101 => {}
            86090 => {
                if !scanned {
                    println!("扫码成功，请在手机上确认...");
                    scanned = true;
                }
            }
            0 => {
                let redirect = poll
                    .pointer("/data/url")
                    .and_then(Value::as_str)
                    .ok_or_else(|| anyhow!("登录成功但未返回凭据"))?;
                let cookie = redirect
                    .split_once('?')
                    .map(|(_, q)| q.replace('&', ";").replace(',', "%2C"))
                    .unwrap_or_else(|| redirect.to_string());
                std::fs::write(data_dir().join("BBDown.data"), &cookie)?;
                let _ = std::fs::remove_file("qrcode.png");
                println!("登录成功，凭据已写入 BBDown.data");
                return Ok(());
            }
            code => bail!("登录轮询返回未知状态: {code}"),
        }
    }
}

async fn login_tv() -> Result<()> {
    let http = client()?;
    let mut params = tv_params();
    println!("获取 TV 登录地址...");
    let v: Value = http
        .post("https://passport.snm0516.aisee.tv/x/passport-tv-login/qrcode/auth_code")
        .form(&params)
        .send()
        .await?
        .json()
        .await?;
    let url = v
        .pointer("/data/url")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            anyhow!(
                "获取 TV 二维码失败: {}",
                v["message"].as_str().unwrap_or("未知错误")
            )
        })?;
    let auth_code = v
        .pointer("/data/auth_code")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();

    show_qr(url)?;
    println!("请使用 B 站 App 扫描二维码，或扫描 qrcode.png");

    params.insert("auth_code".into(), auth_code);
    loop {
        sleep(Duration::from_secs(1)).await;
        params.insert("ts".into(), chrono::Utc::now().timestamp().to_string());
        params.remove("sign");
        let sign = sign(&query(&params));
        params.insert("sign".into(), sign);

        let poll: Value = http
            .post("https://passport.bilibili.com/x/passport-tv-login/qrcode/poll")
            .form(&params)
            .send()
            .await?
            .json()
            .await?;
        let code = poll["code"].as_i64().unwrap_or(-1);
        match code {
            86038 => bail!("二维码已过期，请重新执行 bbdown logintv"),
            86039 => {}
            0 => {
                let token = poll
                    .pointer("/data/access_token")
                    .and_then(Value::as_str)
                    .ok_or_else(|| anyhow!("TV 登录成功但未返回 access_token"))?;
                std::fs::write(
                    data_dir().join("BBDownTV.data"),
                    format!("access_token={token}"),
                )?;
                let _ = std::fs::remove_file("qrcode.png");
                println!("TV 登录成功，access_token 已写入 BBDownTV.data");
                return Ok(());
            }
            other => bail!("TV 登录轮询返回未知状态: {other}"),
        }
    }
}

fn tv_params() -> std::collections::BTreeMap<String, String> {
    let now = chrono::Local::now();
    let device_id = random_string(20);
    let buvid = random_string(37);
    let fingerprint = format!("{}{}", now.format("%Y%m%d%H%M%S%3f"), random_string(45));
    let mut p = std::collections::BTreeMap::new();
    for (k, v) in [
        ("appkey", TV_APPKEY.to_string()),
        ("auth_code", String::new()),
        ("bili_local_id", device_id.clone()),
        ("build", "102801".into()),
        ("buvid", buvid.clone()),
        ("channel", "master".into()),
        ("device", "OnePlus".into()),
        ("device_id", device_id),
        ("device_name", "OnePlus7TPro".into()),
        ("device_platform", "Android10OnePlusHD1910".into()),
        ("fingerprint", fingerprint.clone()),
        ("guid", buvid.clone()),
        ("local_fingerprint", fingerprint),
        ("local_id", buvid),
        ("mobi_app", "android_tv_yst".into()),
        ("networkstate", "wifi".into()),
        ("platform", "android".into()),
        ("sys_ver", "29".into()),
        ("ts", now.timestamp().to_string()),
    ] {
        p.insert(k.to_string(), v);
    }
    let s = sign(&query(&p));
    p.insert("sign".into(), s);
    p
}

fn random_string(n: usize) -> String {
    use rand::Rng;
    const CHARS: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz_0123456789";
    let mut rng = rand::thread_rng();
    (0..n)
        .map(|_| CHARS[rng.gen_range(0..CHARS.len())] as char)
        .collect()
}

fn query(params: &std::collections::BTreeMap<String, String>) -> String {
    params
        .iter()
        .map(|(k, v)| format!("{}={}", urlencoding::encode(k), urlencoding::encode(v)))
        .collect::<Vec<_>>()
        .join("&")
}

fn sign(parms: &str) -> String {
    use md5::{Digest, Md5};
    let mut h = Md5::new();
    h.update(format!("{parms}{TV_SECRET}").as_bytes());
    hex::encode(h.finalize())
}

fn show_qr(text: &str) -> Result<()> {
    let code = qrcode::QrCode::new(text.as_bytes()).context("生成二维码失败")?;
    let rendered = code.render::<qrcode::render::unicode::Dense1x2>().build();
    println!("{rendered}");

    // Save a PNG as well, same name as the original implementation.
    let width = code.width();
    let scale = 8usize;
    let margin = 4usize;
    let side = (width + margin * 2) * scale;
    let colors = code.to_colors();
    let mut buf = vec![255u8; side * side];
    for y in 0..width {
        for x in 0..width {
            if colors[y * width + x] == qrcode::Color::Dark {
                for dy in 0..scale {
                    for dx in 0..scale {
                        let px = (x + margin) * scale + dx;
                        let py = (y + margin) * scale + dy;
                        buf[py * side + px] = 0;
                    }
                }
            }
        }
    }
    let file = std::fs::File::create("qrcode.png")?;
    let mut encoder = png::Encoder::new(file, side as u32, side as u32);
    encoder.set_color(png::ColorType::Grayscale);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(&buf)?;
    Ok(())
}
