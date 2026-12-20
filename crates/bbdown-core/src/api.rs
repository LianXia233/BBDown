//! Bilibili API client: input resolution, metadata, playurl and auxiliary data.

use std::sync::{Arc, LazyLock};
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use regex::Regex;
use reqwest::header::{HeaderValue, COOKIE, REFERER, USER_AGENT};
use reqwest::{Client, Response};
use serde_json::Value;
use tokio::sync::Mutex;

use crate::model::*;
use crate::util::{quality_name, quality_order};
use crate::{bv, id, wbi};

const TV_APPKEY: &str = "4409e2ce8ffd12b8";
const TV_SECRET: &str = "59b43e04ad6965f34319062b478f83dd";

// Compile regular expressions once: `resolve`, `parse_tracks` and the CDN URL
// helpers run on every job (and per track), so rebuilding them each time is
// pure waste.
static RE_AV: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"av(\d+)").unwrap());
static RE_BV: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[Bb][Vv]1[0-9A-Za-z]{9}").unwrap());
static RE_CHEESE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"/cheese/(ep|ss)(\d+)").unwrap());
static RE_EP: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"/ep(\d+)").unwrap());
static RE_SS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"/ss(\d+)").unwrap());
static RE_EP_ID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"ep_id=(\d+)").unwrap());
static RE_MD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"bangumi/media/(md\d+)").unwrap());
static RE_SPACE_MID: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"space\.bilibili\.com/(\d+)").unwrap());
static RE_EPLIST: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#""epList":\[\{"id":(\d+)"#).unwrap());
static RE_REDIRECT_EP: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"ep(\d+)").unwrap());
static RE_PLAYINFO: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"window\.__playinfo__=([\s\S]*?)</script>").unwrap());
static RE_INTERACTION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"<interaction>([\s\S]*?)</interaction>").unwrap());
/// Host with an explicit port, e.g. `://upos-hz-mirrorakam.akamaized.net:443/`.
pub static RE_HOST_PORT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"://[^/]*:\d+/").unwrap());

/// What the user asked for, after network resolution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ref {
    /// Normal UGC video, identified by aid.
    Aid(i64),
    /// Bangumi episode.
    Ep(String),
    /// Paid course (pugv) episode.
    CheeseEp(String),
    /// Favorites folder. `fid` empty = the user's default folder.
    Fav { fid: String, mid: String },
    /// Space collection (`listBizId`).
    MediaList(String),
    /// Space series (`seriesBizId`).
    Series(String),
    /// UP space, all uploads.
    Space(String),
}

impl Ref {
    pub fn aid(&self) -> Option<i64> {
        match self {
            Ref::Aid(a) => Some(*a),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct PlayOptions {
    pub use_tv: bool,
    pub use_app: bool,
    pub use_intl: bool,
    pub qn: String,
    pub encoding: String,
}

impl Default for PlayOptions {
    fn default() -> Self {
        Self {
            use_tv: false,
            use_app: false,
            use_intl: false,
            qn: "0".into(),
            encoding: String::new(),
        }
    }
}

/// Auxiliary per-page data returned by `x/player/wbi/v2`.
#[derive(Debug, Clone, Default)]
pub struct PlayerExtras {
    pub points: Vec<ViewPoint>,
    pub subtitles: Vec<Subtitle>,
}

#[derive(Clone)]
pub struct BiliClient {
    http: Client,
    pub cookie: String,
    pub access_token: String,
    pub user_agent: String,
    pub host: String,
    pub ep_host: String,
    pub tv_host: String,
    pub area: String,
    wbi_key: Arc<Mutex<Option<String>>>,
    /// Anonymous fingerprint cookie, fetched once from `/x/frontend/finger/spi`.
    buvid: Arc<Mutex<Option<String>>>,
    buvid_fetched: Arc<Mutex<bool>>,
}

impl BiliClient {
    pub fn new(cookie: String, user_agent: Option<String>) -> Result<Self> {
        let http = Client::builder()
            .user_agent(user_agent.clone().unwrap_or_else(random_user_agent))
            .timeout(Duration::from_secs(60))
            .connect_timeout(Duration::from_secs(10))
            .redirect(reqwest::redirect::Policy::limited(10))
            .build()
            .context("构建 HTTP 客户端失败")?;
        Ok(Self {
            http,
            cookie,
            access_token: String::new(),
            user_agent: user_agent.unwrap_or_else(random_user_agent),
            host: "api.bilibili.com".into(),
            ep_host: "api.bilibili.com".into(),
            tv_host: "api.snm0516.aisee.tv".into(),
            area: String::new(),
            wbi_key: Arc::new(Mutex::new(None)),
            buvid: Arc::new(Mutex::new(None)),
            buvid_fetched: Arc::new(Mutex::new(false)),
        })
    }

    pub fn with_token(mut self, token: String) -> Self {
        self.access_token = token.replace("access_token=", "");
        self
    }

    fn request(&self, url: &str) -> reqwest::RequestBuilder {
        self.http
            .get(url)
            .header(
                REFERER,
                HeaderValue::from_static("https://www.bilibili.com/"),
            )
            .header(USER_AGENT, &self.user_agent)
    }

    /// Bilibili rejects requests without a `buvid3` fingerprint (HTTP 412).
    async fn ensure_buvid(&self) {
        if self.cookie.contains("buvid3=") {
            return;
        }
        let mut fetched = self.buvid_fetched.lock().await;
        if *fetched {
            return;
        }
        *fetched = true;
        drop(fetched);
        let url = "https://api.bilibili.com/x/frontend/finger/spi";
        let mut ok = false;
        if let Ok(resp) = self
            .http
            .get(url)
            .header(USER_AGENT, &self.user_agent)
            .send()
            .await
        {
            if let Ok(v) = resp.json::<Value>().await {
                if let (Some(b3), Some(b4)) = (
                    v.pointer("/data/b_3").and_then(Value::as_str),
                    v.pointer("/data/b_4").and_then(Value::as_str),
                ) {
                    *self.buvid.lock().await = Some(format!("buvid3={b3}; buvid4={b4}"));
                    ok = true;
                }
            }
        }
        if !ok {
            // Allow the next request to retry instead of permanently giving up
            // on a transient network failure.
            *self.buvid_fetched.lock().await = false;
        }
    }

    /// Full cookie header (user cookie + anonymous fingerprint).
    pub async fn cookie_header(&self) -> String {
        let extra = self.buvid.lock().await.clone().unwrap_or_default();
        match (self.cookie.is_empty(), extra.is_empty()) {
            (true, true) => String::new(),
            (false, true) => self.cookie.clone(),
            (true, false) => extra,
            (false, false) => format!("{}; {}", self.cookie, extra),
        }
    }

    pub async fn get_text(&self, url: &str) -> Result<String> {
        self.ensure_buvid().await;
        let cookie = self.cookie_header().await;
        let mut rb = self.request(url);
        if !cookie.is_empty() {
            if let Ok(v) = HeaderValue::from_str(&cookie) {
                rb = rb.header(COOKIE, v);
            }
        }
        let resp = rb
            .send()
            .await
            .with_context(|| format!("请求失败: {url}"))?;
        let status = resp.status();
        let text = resp.text().await.context("读取响应失败")?;
        if status.as_u16() == 412 {
            bail!("B站风控拦截 (HTTP 412)，请配置 --cookie 或更换网络出口 ({url})");
        }
        if !status.is_success() {
            bail!("HTTP {status}: {url}");
        }
        Ok(text)
    }

    pub async fn get_json(&self, url: &str) -> Result<Value> {
        let text = self.get_text(url).await?;
        serde_json::from_str(&text).with_context(|| format!("解析 JSON 失败: {url}"))
    }

    /// Pull WBI keys from `/x/web-interface/nav`; returns login state.
    pub async fn nav(&self) -> Result<bool> {
        let url = format!("https://{}/x/web-interface/nav", self.host);
        let v = self.get_json(&url).await?;
        let data = &v["data"];
        if let (Some(img), Some(sub)) = (
            data.pointer("/wbi_img/img_url").and_then(Value::as_str),
            data.pointer("/wbi_img/sub_url").and_then(Value::as_str),
        ) {
            *self.wbi_key.lock().await = Some(wbi::mixin_key(img, sub));
        }
        Ok(data
            .get("isLogin")
            .and_then(Value::as_bool)
            .unwrap_or(false))
    }

    async fn wbi(&self) -> Result<String> {
        let mut guard = self.wbi_key.lock().await;
        if let Some(k) = guard.as_ref() {
            return Ok(k.clone());
        }
        drop(guard);
        self.nav().await.context("获取 WBI 签名密钥失败")?;
        guard = self.wbi_key.lock().await;
        guard.clone().ok_or_else(|| anyhow!("WBI 密钥缺失"))
    }

    async fn signed(&self, mut params: Vec<(String, String)>) -> Result<String> {
        params.push(("wts".into(), chrono::Utc::now().timestamp().to_string()));
        let key = self.wbi().await?;
        Ok(wbi::sign_params(&params, &key))
    }

    // ---------------------------------------------------------------- resolve

    /// Turn any supported user input into a concrete [`Ref`].
    pub async fn resolve(&self, input: &str) -> Result<Ref> {
        let parsed = id::Parsed::from_input(input)?;
        match parsed {
            id::Parsed::Av(a) => self.fix_avid(a).await,
            id::Parsed::Bv(s) => {
                let a = bv::decode(&s).ok_or_else(|| anyhow!("无法解析 BV 号 {s}"))?;
                self.fix_avid(a).await
            }
            id::Parsed::Ep(e) => Ok(Ref::Ep(e)),
            id::Parsed::Ss(ss) => self.ep_from_bangumi_ss(&ss).await,
            id::Parsed::Md(md) => self.ep_from_media_id(&md).await,
            id::Parsed::CheeseEp(e) => Ok(Ref::CheeseEp(e)),
            id::Parsed::CheeseSs(ss) => self.ep_from_cheese_ss(&ss).await,
            id::Parsed::Url(u) => self.resolve_url(&u).await,
        }
    }

    async fn resolve_url(&self, raw: &str) -> Result<Ref> {
        let mut url = raw.to_string();
        if url.contains("b23.tv") || url.contains("bili2233.cn") {
            let resp: Response = self
                .http
                .get(&url)
                .header(USER_AGENT, &self.user_agent)
                .send()
                .await
                .context("b23 短链解析失败")?;
            let final_url = resp.url().to_string();
            if final_url == url {
                bail!("短链重定向失败: {url}");
            }
            url = final_url;
        }

        if url.contains("/video/av") || url.contains("av_id=") {
            if let Some(cap) = RE_AV.captures(&url) {
                return self.fix_avid(cap[1].parse()?).await;
            }
        }
        if let Some(cap) = RE_BV.find(&url) {
            let a = bv::decode(cap.as_str()).ok_or_else(|| anyhow!("无法解析 BV 号"))?;
            return self.fix_avid(a).await;
        }
        if url.contains("/cheese/") {
            if let Some(cap) = RE_CHEESE.captures(&url) {
                return if &cap[1] == "ep" {
                    Ok(Ref::CheeseEp(cap[2].to_string()))
                } else {
                    self.ep_from_cheese_ss(&cap[2]).await
                };
            }
        }
        if let Some(cap) = RE_EP.captures(&url) {
            return Ok(Ref::Ep(cap[1].to_string()));
        }
        if let Some(cap) = RE_SS.captures(&url) {
            return self.ep_from_bangumi_ss(&cap[1]).await;
        }
        if let Some(cap) = RE_EP_ID.captures(&url) {
            return Ok(Ref::Ep(cap[1].to_string()));
        }
        if let Some(cap) = RE_MD.captures(&url) {
            return self.ep_from_media_id(&cap[1][2..]).await;
        }
        if url.contains("/medialist/") {
            let biz = id::query_value(&url, "business_id").unwrap_or_default();
            let business = id::query_value(&url, "business").unwrap_or_default();
            if !biz.is_empty() {
                return Ok(if business == "space_series" {
                    Ref::Series(biz)
                } else {
                    Ref::MediaList(biz)
                });
            }
        }
        if url.contains("/channel/collectiondetail") {
            if let Some(sid) = id::query_value(&url, "sid") {
                return Ok(Ref::MediaList(sid));
            }
        }
        if url.contains("/channel/seriesdetail") {
            if let Some(sid) = id::query_value(&url, "sid") {
                return Ok(Ref::Series(sid));
            }
        }
        if url.contains("space.bilibili.com") {
            let mid = RE_SPACE_MID.captures(&url).map(|c| c[1].to_string());
            if let Some(mid) = mid {
                if url.contains("/lists/") {
                    let path = url.split(['?', '#']).next().unwrap_or(&url);
                    let sid = path.rsplit('/').next().unwrap_or("").to_string();
                    let kind = id::query_value(&url, "type").unwrap_or_default();
                    if !sid.is_empty() {
                        return Ok(if kind == "series" {
                            Ref::Series(sid)
                        } else {
                            Ref::MediaList(sid)
                        });
                    }
                }
                if url.contains("/favlist") {
                    let fid = id::query_value(&url, "fid").unwrap_or_default();
                    return Ok(Ref::Fav { fid, mid });
                }
                return Ok(Ref::Space(mid));
            }
        }
        if let Some(season) = id::query_value(&url, "season_id") {
            if !season.is_empty() {
                return self.ep_from_bangumi_ss(&season).await;
            }
        }

        // Fallback: scrape `__INITIAL_STATE__` for the first episode id.
        let html = self.get_text(&url).await?;
        if let Some(cap) = RE_EPLIST.captures(&html) {
            return Ok(Ref::Ep(cap[1].to_string()));
        }
        bail!("无法识别的链接: {url}")
    }

    /// Numeric av may redirect to a bangumi episode (版权内容).
    async fn fix_avid(&self, aid: i64) -> Result<Ref> {
        let url = format!("https://www.bilibili.com/video/av{aid}/");
        let resp = self
            .http
            .get(&url)
            .header(USER_AGENT, &self.user_agent)
            .header(COOKIE, &self.cookie)
            .send()
            .await;
        if let Ok(resp) = resp {
            let final_url = resp.url().to_string();
            if let Some(cap) = RE_REDIRECT_EP.captures(&final_url) {
                return Ok(Ref::Ep(cap[1].to_string()));
            }
        }
        Ok(Ref::Aid(aid))
    }

    async fn ep_from_bangumi_ss(&self, ss: &str) -> Result<Ref> {
        let url = format!(
            "https://{}/pgc/view/web/season?season_id={ss}",
            self.ep_host
        );
        let v = self.get_json(&url).await?;
        let ep = v
            .pointer("/result/episodes/0/id")
            .and_then(as_str_opt)
            .ok_or_else(|| anyhow!("未找到番剧 {ss} 的剧集信息"))?;
        Ok(Ref::Ep(ep))
    }

    async fn ep_from_cheese_ss(&self, ss: &str) -> Result<Ref> {
        let url = format!("https://api.bilibili.com/pugv/view/web/season?season_id={ss}");
        let v = self.get_json(&url).await?;
        let ep = v
            .pointer("/data/episodes/0/id")
            .and_then(as_str_opt)
            .ok_or_else(|| anyhow!("未找到课程 {ss} 的剧集信息"))?;
        Ok(Ref::CheeseEp(ep))
    }

    async fn ep_from_media_id(&self, md: &str) -> Result<Ref> {
        let url = format!("https://api.bilibili.com/pgc/review/user?media_id={md}");
        let v = self.get_json(&url).await?;
        let ep = v
            .pointer("/result/media/new_ep/id")
            .and_then(as_str_opt)
            .ok_or_else(|| anyhow!("未找到番剧 md{md} 的最新集"))?;
        Ok(Ref::Ep(ep))
    }

    // ------------------------------------------------------------------- info

    pub async fn fetch_info(&self, r: &Ref, use_intl: bool) -> Result<VInfo> {
        match r {
            Ref::Aid(aid) => self.fetch_normal(*aid).await,
            Ref::Ep(ep) if use_intl => self.fetch_intl_bangumi(ep).await,
            Ref::Ep(ep) => self.fetch_bangumi(ep).await,
            Ref::CheeseEp(ep) => self.fetch_cheese(ep).await,
            Ref::Fav { fid, mid } => self.fetch_fav(fid, mid).await,
            Ref::MediaList(id) => self.fetch_medialist(id, 8, false).await,
            Ref::Series(id) => self.fetch_medialist(id, 5, true).await,
            Ref::Space(mid) => self.fetch_space(mid).await,
        }
    }

    /// International (BiliIntl / BiliPlus) season metadata.
    async fn fetch_intl_bangumi(&self, ep: &str) -> Result<VInfo> {
        let host = if self.host == "api.bilibili.com" {
            "api.bilibili.tv"
        } else {
            &self.host
        };
        let mut url = format!(
            "https://{host}/intl/gateway/v2/ogv/view/app/season?ep_id={ep}&platform=android&s_locale=zh_SG&mobi_app=bstar_a"
        );
        if !self.access_token.is_empty() {
            url.push_str(&format!("&access_key={}", self.access_token));
        }
        let v = self
            .get_json(&url)
            .await
            .context("获取国际版番剧信息失败")?;
        let result = v.get("result").unwrap_or(&Value::Null);
        if result.is_null() {
            bail!(
                "获取国际版番剧信息失败: {}",
                v["message"].as_str().unwrap_or("未知错误")
            );
        }
        let title = result["title"].as_str().unwrap_or("").trim().to_string();
        let desc = result["evaluate"].as_str().unwrap_or("").trim().to_string();
        let pic = result["cover"].as_str().unwrap_or("").to_string();
        let pub_time = result
            .pointer("/publish/pub_time")
            .and_then(Value::as_str)
            .and_then(parse_datetime)
            .unwrap_or(0);
        let is_end = result
            .pointer("/publish/is_finish")
            .and_then(as_i64_opt)
            .map(|n| n != 0)
            .unwrap_or(false);

        let mut episodes: Vec<Value> = result["episodes"].as_array().cloned().unwrap_or_default();
        if let Some(modules) = result["modules"].as_array() {
            for section in modules {
                let text = section.to_string();
                if text.contains(&format!("/{ep}")) || text.contains(&format!("ep_id={ep}")) {
                    if let Some(data) = section["data"]["episodes"].as_array() {
                        episodes = data.clone();
                        break;
                    }
                }
            }
        }

        let mut pages = Vec::new();
        let mut index = 1;
        for page in &episodes {
            if page["badge"].as_str() == Some("预告") {
                continue;
            }
            let id = as_str_opt(&page["id"]).unwrap_or_default();
            pages.push(Page {
                index,
                aid: as_str_opt(&page["aid"]).unwrap_or_default(),
                cid: as_str_opt(&page["cid"]).unwrap_or_default(),
                epid: id,
                title: format!(
                    "{} {}",
                    page["title"].as_str().unwrap_or(""),
                    page["long_title"].as_str().unwrap_or("")
                )
                .trim()
                .to_string(),
                dur: 0,
                res: dimension(page),
                pub_time: page["pub_time"].as_i64().unwrap_or(0),
                ..Default::default()
            });
            index += 1;
        }

        Ok(VInfo {
            title,
            desc,
            pic,
            pub_time,
            is_bangumi: true,
            is_bangumi_end: is_end,
            pages,
            ..Default::default()
        })
    }

    /// Favorites folder (`space.bilibili.com/<mid>/favlist`).
    async fn fetch_fav(&self, fid: &str, mid: &str) -> Result<VInfo> {
        let fid = if fid.is_empty() {
            let url = format!(
                "https://{}/x/v3/fav/folder/created/list-all?up_mid={mid}",
                self.host
            );
            let v = self.get_json(&url).await.context("获取收藏夹列表失败")?;
            v.pointer("/data/list/0/id")
                .and_then(as_str_opt)
                .ok_or_else(|| anyhow!("用户 {mid} 没有公开收藏夹"))?
        } else {
            fid.to_string()
        };

        let page_size = 20;
        let first_url = format!(
            "https://{}/x/v3/fav/resource/list?media_id={fid}&pn=1&ps={page_size}&order=mtime&type=2&tid=0&platform=web",
            self.host
        );
        let first = self.get_json(&first_url).await.context("获取收藏夹失败")?;
        let data = &first["data"];
        let total = data
            .pointer("/info/media_count")
            .and_then(as_i64_opt)
            .unwrap_or(0);
        let title = data
            .pointer("/info/title")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        let desc = data
            .pointer("/info/intro")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        let pub_time = data
            .pointer("/info/ctime")
            .and_then(as_i64_opt)
            .unwrap_or(0);

        let mut medias: Vec<Value> = data["medias"].as_array().cloned().unwrap_or_default();
        let pages = (total as f64 / page_size as f64).ceil() as i64;
        for pn in 2..=pages.max(1) {
            let url = format!(
                "https://{}/x/v3/fav/resource/list?media_id={fid}&pn={pn}&ps={page_size}&order=mtime&type=2&tid=0&platform=web",
                self.host
            );
            let v = self.get_json(&url).await.context("获取收藏夹分页失败")?;
            if let Some(arr) = v.pointer("/data/medias").and_then(Value::as_array) {
                medias.extend(arr.iter().cloned());
            }
        }

        let mut pages_info = Vec::new();
        let mut index = 1;
        for m in &medias {
            if m["attr"].as_i64().unwrap_or(0) != 0 {
                continue;
            }
            let aid = as_str_opt(&m["id"]).unwrap_or_default();
            let page_count = m["page"].as_i64().unwrap_or(1);
            if page_count > 1 {
                let info = self.fetch_normal(aid.parse().unwrap_or(0)).await?;
                for part in &info.pages {
                    pages_info.push(Page {
                        index,
                        aid: aid.clone(),
                        cid: part.cid.clone(),
                        title: format!(
                            "{}_P{}_{}",
                            m["title"].as_str().unwrap_or(""),
                            part.index,
                            part.title
                        ),
                        cover: Some(info.pic.clone()),
                        desc: m["intro"].as_str().map(str::to_string),
                        ..part.clone()
                    });
                    index += 1;
                }
            } else {
                pages_info.push(Page {
                    index,
                    aid: aid.clone(),
                    cid: as_str_opt(&m["ugc"]["first_cid"]).unwrap_or_default(),
                    title: m["title"].as_str().unwrap_or("").to_string(),
                    dur: m["duration"].as_i64().unwrap_or(0) as i32,
                    pub_time: m["pubtime"].as_i64().unwrap_or(0),
                    cover: m["cover"].as_str().map(str::to_string),
                    desc: m["intro"].as_str().map(str::to_string),
                    owner_name: m["upper"]["name"].as_str().map(str::to_string),
                    owner_mid: as_str_opt(&m["upper"]["mid"]),
                    ..Default::default()
                });
                index += 1;
            }
        }

        Ok(VInfo {
            title,
            desc,
            pic: String::new(),
            pub_time,
            pages: pages_info,
            ..Default::default()
        })
    }

    /// Space collection (`type=8`) or series (`type=5`).
    async fn fetch_medialist(&self, id: &str, kind: i64, series: bool) -> Result<VInfo> {
        let info_url = format!(
            "https://{}/x/v1/medialist/info?type={kind}&biz_id={id}&tid=0",
            self.host
        );
        let info = self.get_json(&info_url).await?;
        let data = &info["data"];
        if data.is_null() {
            if series {
                bail!(
                    "获取系列信息失败(code={}): {}",
                    info["code"].as_i64().unwrap_or(0),
                    info["message"].as_str().unwrap_or("未知错误")
                );
            }
            // 合集被误判为系列时自动回退一次。
            return Box::pin(self.fetch_medialist(id, 5, true)).await;
        }
        let title = data["title"].as_str().unwrap_or("").trim().to_string();
        let desc = data["intro"].as_str().unwrap_or("").trim().to_string();
        let pub_time = data["ctime"].as_i64().unwrap_or(0);

        let mut pages_info = Vec::new();
        let mut index = 1;
        let mut has_more = true;
        let mut oid = String::new();
        while has_more {
            let desc_sort = if series { "true" } else { "false" };
            let url = format!(
                "https://{}/x/v2/medialist/resource/list?type={kind}&oid={oid}&otype=2&biz_id={id}&with_current=true&mobi_app=web&ps=20&direction=false&sort_field=1&tid=0&desc={desc_sort}",
                self.host
            );
            let v = self
                .get_json(&url)
                .await
                .context("获取合集/系列视频列表失败")?;
            let data = &v["data"];
            if data.is_null() {
                bail!(
                    "获取合集/系列视频列表失败(code={}): {}",
                    v["code"].as_i64().unwrap_or(0),
                    v["message"].as_str().unwrap_or("未知错误")
                );
            }
            has_more = data["has_more"].as_bool().unwrap_or(false);
            for m in data["media_list"].as_array().cloned().unwrap_or_default() {
                if m["attr"].as_i64().unwrap_or(0) != 0 {
                    continue;
                }
                let aid = as_str_opt(&m["id"]).unwrap_or_default();
                let page_count = m["page"].as_i64().unwrap_or(1);
                for page in m["pages"].as_array().cloned().unwrap_or_default() {
                    pages_info.push(Page {
                        index,
                        aid: aid.clone(),
                        cid: as_str_opt(&page["id"]).unwrap_or_default(),
                        title: if page_count == 1 {
                            m["title"].as_str().unwrap_or("").to_string()
                        } else {
                            format!(
                                "{}_P{}_{}",
                                m["title"].as_str().unwrap_or(""),
                                page["page"].as_i64().unwrap_or(0),
                                page["title"].as_str().unwrap_or("")
                            )
                        },
                        dur: page["duration"].as_i64().unwrap_or(0) as i32,
                        res: format!(
                            "{}x{}",
                            page.pointer("/dimension/width")
                                .and_then(as_str_opt)
                                .unwrap_or_default(),
                            page.pointer("/dimension/height")
                                .and_then(as_str_opt)
                                .unwrap_or_default()
                        ),
                        pub_time: m["pubtime"].as_i64().unwrap_or(0),
                        cover: m["cover"].as_str().map(str::to_string),
                        desc: m["intro"].as_str().map(str::to_string),
                        owner_name: m["upper"]["name"].as_str().map(str::to_string),
                        owner_mid: as_str_opt(&m["upper"]["mid"]),
                        ..Default::default()
                    });
                    index += 1;
                }
                oid = aid;
            }
        }

        Ok(VInfo {
            title,
            desc,
            pic: String::new(),
            pub_time,
            pages: pages_info,
            ..Default::default()
        })
    }

    /// UP space uploads. The C# original intentionally refuses to download
    /// them and only exports a URL list, so parity keeps that behaviour.
    async fn fetch_space(&self, mid: &str) -> Result<VInfo> {
        let url = format!("https://api.live.bilibili.com/live_user/v1/Master/info?uid={mid}");
        let v = self.get_json(&url).await.context("获取 UP 主信息失败")?;
        let uname = v
            .pointer("/data/info/uname")
            .and_then(Value::as_str)
            .unwrap_or(mid)
            .to_string();

        let mut urls = Vec::new();
        let page_size = 50;
        let mut page = 1;
        loop {
            let params = vec![
                ("mid".into(), mid.to_string()),
                ("order".into(), "pubdate".into()),
                ("pn".into(), page.to_string()),
                ("ps".into(), page_size.to_string()),
                ("tid".into(), "0".into()),
                ("wts".into(), chrono::Utc::now().timestamp().to_string()),
            ];
            let qs = self.signed(params).await?;
            let url = format!("https://{}/x/space/wbi/arc/search?{qs}", self.host);
            let v = self
                .get_json(&url)
                .await
                .context("获取 UP 主投稿列表失败")?;
            let list = v
                .pointer("/data/list/vlist")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            for item in list {
                if let Some(aid) = item["aid"].as_i64() {
                    urls.push(format!("https://www.bilibili.com/video/av{aid}"));
                }
            }
            let total = v
                .pointer("/data/page/count")
                .and_then(as_i64_opt)
                .unwrap_or(0);
            let total_pages = (total as f64 / page_size as f64).ceil() as i64;
            if page >= total_pages.max(1) {
                break;
            }
            page += 1;
        }

        let path = format!("{}的投稿视频.txt", crate::util::clean_title(&uname));
        std::fs::write(&path, urls.join("\n")).with_context(|| format!("写入 {path} 失败"))?;
        bail!(
            "暂不支持直接下载 UP 主全部投稿，已导出 {} 个视频地址到 {path}",
            urls.len()
        )
    }

    async fn fetch_normal(&self, aid: i64) -> Result<VInfo> {
        let url = format!("https://{}/x/web-interface/view?aid={aid}", self.host);
        let v = self.get_json(&url).await?;
        let data = &v["data"];
        if data.is_null() {
            bail!(
                "获取视频信息失败: {}",
                v["message"].as_str().unwrap_or("未知错误")
            );
        }
        let title = data["title"].as_str().unwrap_or("").trim().to_string();
        let desc = data["desc"].as_str().unwrap_or("").trim().to_string();
        let pic = data["pic"].as_str().unwrap_or("").to_string();
        let pub_time = data["pubdate"].as_i64().unwrap_or(0);
        let owner_name = data
            .pointer("/owner/name")
            .and_then(Value::as_str)
            .unwrap_or("");
        let owner_mid = data
            .pointer("/owner/mid")
            .and_then(as_str_opt)
            .unwrap_or_default();
        let is_stein_gate = data
            .pointer("/rights/is_stein_gate")
            .and_then(Value::as_i64)
            .unwrap_or(0)
            == 1;

        let mut pages: Vec<Page> = data["pages"]
            .as_array()
            .map(|arr| {
                arr.iter()
                    .map(|p| Page {
                        index: p["page"].as_i64().unwrap_or(1) as i32,
                        aid: aid.to_string(),
                        cid: as_str_opt(&p["cid"]).unwrap_or_default(),
                        epid: String::new(),
                        title: p["part"].as_str().unwrap_or("").trim().to_string(),
                        dur: p["duration"].as_i64().unwrap_or(0) as i32,
                        res: format!(
                            "{}x{}",
                            p.pointer("/dimension/width")
                                .and_then(as_str_opt)
                                .unwrap_or_default(),
                            p.pointer("/dimension/height")
                                .and_then(as_str_opt)
                                .unwrap_or_default()
                        ),
                        pub_time,
                        cover: None,
                        desc: None,
                        owner_name: Some(owner_name.to_string()),
                        owner_mid: Some(owner_mid.clone()),
                    })
                    .collect()
            })
            .unwrap_or_default();

        let mut is_bangumi = false;
        if let Some(redirect) = data.get("redirect_url").and_then(Value::as_str) {
            if redirect.contains("bangumi") {
                is_bangumi = true;
                if let Some(cap) = RE_REDIRECT_EP.captures(redirect) {
                    if pages.len() == 1 {
                        for p in &mut pages {
                            p.epid = cap[1].to_string();
                        }
                    }
                }
            }
        }

        if is_stein_gate {
            self.expand_interactive(&mut pages, data, aid, pub_time, owner_name, &owner_mid)
                .await?;
        }

        Ok(VInfo {
            title,
            desc,
            pic,
            pub_time,
            is_bangumi,
            is_cheese: false,
            is_bangumi_end: false,
            index: None,
            pages,
            is_stein_gate,
        })
    }

    /// Interactive videos expose their graph through `edgeinfo_v2`.
    async fn expand_interactive(
        &self,
        pages: &mut Vec<Page>,
        data: &Value,
        aid: i64,
        pub_time: i64,
        owner_name: &str,
        owner_mid: &str,
    ) -> Result<()> {
        let bvid = data["bvid"].as_str().unwrap_or_default();
        let cid = as_str_opt(&data["cid"]).unwrap_or_default();
        if bvid.is_empty() || cid.is_empty() {
            return Ok(());
        }
        let url = format!("https://api.bilibili.com/x/player.so?bvid={bvid}&id=cid:{cid}");
        let xml = self.get_text(&url).await?;
        let graph = RE_INTERACTION
            .captures(&xml)
            .and_then(|c| serde_json::from_str::<Value>(&c[1]).ok())
            .and_then(|v| v.get("graph_version").and_then(as_str_opt));
        let Some(graph) = graph else {
            bail!("互动视频获取分P信息失败");
        };
        let url = format!(
            "https://api.bilibili.com/x/stein/edgeinfo_v2?graph_version={graph}&bvid={bvid}"
        );
        let v = self.get_json(&url).await?;
        let mut index = 2i32;
        if let Some(questions) = v.pointer("/data/edges/questions").and_then(Value::as_array) {
            for q in questions {
                if let Some(choices) = q.get("choices").and_then(Value::as_array) {
                    for c in choices {
                        pages.push(Page {
                            index,
                            aid: aid.to_string(),
                            cid: as_str_opt(&c["cid"]).unwrap_or_default(),
                            epid: String::new(),
                            title: c["option"].as_str().unwrap_or("").trim().to_string(),
                            dur: 0,
                            res: String::new(),
                            pub_time,
                            cover: None,
                            desc: None,
                            owner_name: Some(owner_name.to_string()),
                            owner_mid: Some(owner_mid.to_string()),
                        });
                        index += 1;
                    }
                }
            }
        }
        Ok(())
    }

    async fn fetch_bangumi(&self, ep: &str) -> Result<VInfo> {
        let url = format!("https://{}/pgc/view/web/season?ep_id={ep}", self.ep_host);
        let v = self.get_json(&url).await?;
        let result = &v["result"];
        if result.is_null() {
            bail!(
                "获取番剧信息失败: {}",
                v["message"].as_str().unwrap_or("未知错误")
            );
        }
        let cover = result["cover"].as_str().unwrap_or("").to_string();
        let title = result["title"].as_str().unwrap_or("").trim().to_string();
        let desc = result["evaluate"].as_str().unwrap_or("").trim().to_string();
        let pub_time = result
            .pointer("/publish/pub_time")
            .and_then(Value::as_str)
            .and_then(|s| {
                chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S")
                    .ok()
                    .map(|d| d.and_utc().timestamp())
            })
            .unwrap_or(0);
        let is_end = result
            .pointer("/publish/is_finish")
            .and_then(Value::as_i64)
            .map(|v| v == 1)
            .unwrap_or(false);

        let mut episodes: Vec<Value> = result["episodes"].as_array().cloned().unwrap_or_default();
        let mut title_out = title;
        if !episodes
            .iter()
            .any(|e| e["id"].as_str().map(|s| s == ep).unwrap_or(false))
        {
            if let Some(sections) = result["section"].as_array() {
                for section in sections {
                    if let Some(list) = section["episodes"].as_array() {
                        if list
                            .iter()
                            .any(|e| e["id"].as_str().map(|s| s == ep).unwrap_or(false))
                        {
                            title_out = format!(
                                "{}[{}]",
                                title_out,
                                section["title"].as_str().unwrap_or("")
                            );
                            episodes = list.clone();
                            break;
                        }
                    }
                }
            }
        }

        let mut pages = Vec::new();
        let mut index = 0i32;
        let mut selected = String::new();
        for (i, e) in episodes.iter().enumerate() {
            if e.get("badge").and_then(Value::as_str) == Some("预告") {
                continue;
            }
            index += 1;
            let id = as_str_opt(&e["id"]).unwrap_or_default();
            if id == ep {
                selected = index.to_string();
            }
            let t = format!(
                "{} {}",
                e["title"].as_str().unwrap_or(""),
                e["long_title"].as_str().unwrap_or("")
            );
            pages.push(Page {
                index,
                aid: as_str_opt(&e["aid"]).unwrap_or_default(),
                cid: as_str_opt(&e["cid"]).unwrap_or_default(),
                epid: id,
                title: t.trim().to_string(),
                dur: 0,
                res: format!(
                    "{}x{}",
                    e.pointer("/dimension/width")
                        .and_then(as_str_opt)
                        .unwrap_or_default(),
                    e.pointer("/dimension/height")
                        .and_then(as_str_opt)
                        .unwrap_or_default()
                ),
                pub_time: e["pub_time"].as_i64().unwrap_or(0),
                cover: None,
                desc: None,
                owner_name: None,
                owner_mid: None,
            });
            let _ = i;
        }

        Ok(VInfo {
            title: title_out,
            desc,
            pic: cover,
            pub_time,
            is_bangumi: true,
            is_cheese: false,
            is_bangumi_end: is_end,
            index: if selected.is_empty() {
                None
            } else {
                Some(selected)
            },
            pages,
            is_stein_gate: false,
        })
    }

    async fn fetch_cheese(&self, ep: &str) -> Result<VInfo> {
        let url = format!("https://api.bilibili.com/pugv/view/web/season?ep_id={ep}");
        let v = self.get_json(&url).await?;
        let data = &v["data"];
        if data.is_null() {
            bail!(
                "获取课程信息失败: {}",
                v["message"].as_str().unwrap_or("未知错误")
            );
        }
        let cover = data["cover"].as_str().unwrap_or("").to_string();
        let title = data["title"].as_str().unwrap_or("").trim().to_string();
        let desc = data["subtitle"].as_str().unwrap_or("").trim().to_string();
        let owner_name = data
            .pointer("/up_info/uname")
            .and_then(Value::as_str)
            .unwrap_or("");
        let owner_mid = data
            .pointer("/up_info/mid")
            .and_then(as_str_opt)
            .unwrap_or_default();

        let mut pages = Vec::new();
        let mut selected = None;
        for e in data["episodes"].as_array().cloned().unwrap_or_default() {
            let id = as_str_opt(&e["id"]).unwrap_or_default();
            let idx = e["index"].as_i64().unwrap_or(0) as i32;
            if id == ep {
                selected = Some(idx.to_string());
            }
            pages.push(Page {
                index: idx,
                aid: as_str_opt(&e["aid"]).unwrap_or_default(),
                cid: as_str_opt(&e["cid"]).unwrap_or_default(),
                epid: id,
                title: e["title"].as_str().unwrap_or("").trim().to_string(),
                dur: e["duration"].as_i64().unwrap_or(0) as i32,
                res: String::new(),
                pub_time: e["release_date"].as_i64().unwrap_or(0),
                cover: None,
                desc: None,
                owner_name: Some(owner_name.to_string()),
                owner_mid: Some(owner_mid.clone()),
            });
        }
        let pub_time = pages.first().map(|p| p.pub_time).unwrap_or(0);
        Ok(VInfo {
            title,
            desc,
            pic: cover,
            pub_time,
            is_bangumi: true,
            is_cheese: true,
            is_bangumi_end: false,
            index: selected,
            pages,
            is_stein_gate: false,
        })
    }

    // ---------------------------------------------------------------- playurl

    pub async fn fetch_playurl(&self, r: &Ref, page: &Page, opts: &PlayOptions) -> Result<Value> {
        let bangumi = matches!(r, Ref::Ep(_));
        if opts.use_intl {
            if !bangumi {
                bail!("国际版接口仅用于番剧/剧集");
            }
            return self.intl_playurl(page, opts).await;
        }
        let cheese = matches!(r, Ref::CheeseEp(_));
        let aid = if let Some(a) = r.aid() {
            a.to_string()
        } else {
            page.aid.clone()
        };

        if opts.use_app {
            let aid = if let Some(a) = r.aid() {
                a.to_string()
            } else {
                page.aid.clone()
            };
            let object = if bangumi { page.epid.clone() } else { aid };
            return crate::appapi::playview(
                &self.http,
                &self.access_token,
                &object,
                &page.cid,
                bangumi,
                &opts.encoding,
            )
            .await;
        }

        let mut params: Vec<(String, String)> = vec![
            ("support_multi_audio".into(), "true".into()),
            ("from_client".into(), "BROWSER".into()),
            ("avid".into(), aid.clone()),
            ("cid".into(), page.cid.clone()),
            ("fnval".into(), "4048".into()),
            ("fnver".into(), "0".into()),
            ("fourk".into(), "1".into()),
            ("otype".into(), "json".into()),
            ("qn".into(), opts.qn.clone()),
        ];
        if !self.area.is_empty() {
            params.push(("access_key".into(), self.access_token.clone()));
            params.push(("area".into(), self.area.clone()));
        }
        if bangumi || cheese {
            params.push(("module".into(), "bangumi".into()));
            params.push(("ep_id".into(), page.epid.clone()));
            params.push(("session".into(), String::new()));
        }
        if self.cookie.is_empty() {
            params.push(("try_look".into(), "1".into()));
        }

        let url = if opts.use_tv {
            self.tv_playurl_url(bangumi, page, &aid, opts)?
        } else if bangumi || cheese {
            let base = if cheese {
                format!("https://{}/pugv/player/web/v2/playurl", self.host)
            } else {
                format!("https://{}/pgc/player/web/v2/playurl", self.host)
            };
            params.push(("wts".into(), chrono::Utc::now().timestamp().to_string()));
            let qs = params
                .iter()
                .map(|(k, v)| format!("{}={}", urlencoding::encode(k), urlencoding::encode(v)))
                .collect::<Vec<_>>()
                .join("&");
            format!("{base}?{qs}")
        } else {
            let qs = self.signed(params).await?;
            format!("https://{}/x/player/wbi/playurl?{qs}", self.host)
        };

        let v = self.get_json(&url).await.with_context(|| {
            if bangumi {
                "获取番剧播放地址失败（可能需要大会员或登录 Cookie）".to_string()
            } else {
                "获取播放地址失败".to_string()
            }
        })?;

        if v.get("code").and_then(Value::as_i64).unwrap_or(0) != 0 {
            let msg = v["message"].as_str().unwrap_or("未知错误");
            if msg.contains("大会员") || msg.contains("vip") {
                let ep = page.epid.clone();
                return self.playurl_from_webpage(&ep).await;
            }
            bail!("接口返回错误: {msg}");
        }
        Ok(v)
    }

    async fn intl_playurl(&self, page: &Page, opts: &PlayOptions) -> Result<Value> {
        let is_biliplus = self.host != "api.bilibili.com";
        let host = if is_biliplus {
            &self.host
        } else {
            "api.biliintl.com"
        };
        let mut params: Vec<(String, String)> = Vec::new();
        if !self.access_token.is_empty() {
            params.push(("access_key".into(), self.access_token.clone()));
        }
        params.push(("aid".into(), page.aid.clone()));
        if is_biliplus {
            params.push(("appkey".into(), "7d089525d3611b1c".into()));
            params.push((
                "area".into(),
                if self.area.is_empty() {
                    "th".into()
                } else {
                    self.area.clone()
                },
            ));
        }
        params.push(("cid".into(), page.cid.clone()));
        params.push(("ep_id".into(), page.epid.clone()));
        params.push(("platform".into(), "android".into()));
        params.push(("prefer_code_type".into(), "0".into()));
        params.push(("qn".into(), opts.qn.clone()));
        if is_biliplus {
            params.push(("ts".into(), chrono::Utc::now().timestamp().to_string()));
        }
        params.push(("s_locale".into(), "zh_SG".into()));

        let qs = params
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join("&");
        let url = if is_biliplus {
            let sign = wbi::legacy_sign(&qs, TV_SECRET);
            format!("https://{host}/intl/gateway/v2/ogv/playurl?{qs}&sign={sign}")
        } else {
            format!("https://{host}/intl/gateway/v2/ogv/playurl?{qs}")
        };
        let v = self
            .get_json(&url)
            .await
            .context("获取国际版播放地址失败")?;
        if v["code"].as_i64().unwrap_or(0) != 0 {
            bail!(
                "国际版接口返回错误: {}",
                v["message"].as_str().unwrap_or("未知错误")
            );
        }
        Ok(v)
    }

    fn tv_playurl_url(
        &self,
        bangumi: bool,
        page: &Page,
        aid: &str,
        opts: &PlayOptions,
    ) -> Result<String> {
        let base = if bangumi {
            format!("https://{}/pgc/player/api/playurltv?", self.tv_host)
        } else {
            format!("https://{}/x/tv/playurl?", self.tv_host)
        };
        let mut params: Vec<(String, String)> = vec![
            ("appkey".into(), TV_APPKEY.into()),
            ("build".into(), "106500".into()),
            ("cid".into(), page.cid.clone()),
            ("device".into(), "android".into()),
        ];
        if bangumi {
            params.push(("ep_id".into(), page.epid.clone()));
            params.push(("expire".into(), "0".into()));
        }
        params.extend([
            ("fnval".into(), "4048".into()),
            ("fnver".into(), "0".into()),
            ("fourk".into(), "1".into()),
            ("mid".into(), "0".into()),
            ("mobi_app".into(), "android_tv_yst".into()),
            ("object_id".into(), aid.to_string()),
            ("platform".into(), "android".into()),
            ("playurl_type".into(), "1".into()),
            ("qn".into(), opts.qn.clone()),
            ("ts".into(), chrono::Utc::now().timestamp().to_string()),
        ]);
        if !self.access_token.is_empty() {
            params.insert(0, ("access_key".into(), self.access_token.clone()));
        }

        let qs = params
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join("&");
        let sign = wbi::legacy_sign(&qs, TV_SECRET);
        Ok(format!("{base}{qs}&sign={sign}"))
    }

    /// Fallback for VIP-restricted bangumi: scrape `window.__playinfo__`.
    async fn playurl_from_webpage(&self, ep: &str) -> Result<Value> {
        let url = format!("https://www.bilibili.com/bangumi/play/ep{ep}");
        let html = self.get_text(&url).await?;
        let cap = RE_PLAYINFO
            .captures(&html)
            .ok_or_else(|| anyhow!("网页中没有找到播放信息"))?;
        let json = serde_json::from_str::<Value>(cap[1].trim_end_matches(';'))
            .context("解析网页播放信息失败")?;
        Ok(json)
    }

    // ------------------------------------------------------------- auxiliaries

    /// Chapters and subtitles come from the same `x/player/wbi/v2` response,
    /// so fetch them in one request instead of hitting the endpoint twice per
    /// page.
    pub async fn fetch_player_extras(&self, aid: &str, cid: &str) -> PlayerExtras {
        let url = format!("https://api.bilibili.com/x/player/wbi/v2?cid={cid}&aid={aid}");
        let Ok(v) = self.get_json(&url).await else {
            return PlayerExtras::default();
        };
        let points = v
            .pointer("/data/view_points")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|p| {
                        Some(ViewPoint {
                            title: p["content"].as_str()?.to_string(),
                            start: p["from"].as_i64()? as i32,
                            end: p["to"].as_i64()? as i32,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        let mut subtitles: Vec<Subtitle> = v
            .pointer("/data/subtitle/subtitles")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|s| {
                        let url = s["subtitle_url"].as_str()?.to_string();
                        if url.is_empty() {
                            return None;
                        }
                        Some(Subtitle {
                            lan: s["lan"].as_str().unwrap_or("unknown").to_string(),
                            url: if url.starts_with("//") {
                                format!("https:{url}")
                            } else {
                                url
                            },
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        subtitles.retain(|s| !s.url.is_empty());
        PlayerExtras { points, subtitles }
    }

    pub async fn fetch_points(&self, aid: &str, cid: &str) -> Vec<ViewPoint> {
        self.fetch_player_extras(aid, cid).await.points
    }

    pub async fn fetch_subtitles(&self, aid: &str, cid: &str) -> Vec<Subtitle> {
        self.fetch_player_extras(aid, cid).await.subtitles
    }

    pub async fn danmaku_xml(&self, cid: &str) -> Result<String> {
        let url = format!("https://comment.bilibili.com/{cid}.xml");
        self.get_text(&url).await
    }
}

// ------------------------------------------------------------------- parsing

/// Parse a playurl response (WEB, TV or scraped) into tracks.
pub fn parse_tracks(v: &Value) -> ParsedTracks {
    let mut out = ParsedTracks {
        raw_json: v.to_string(),
        ..Default::default()
    };

    let root = v
        .pointer("/result/video_info")
        .or_else(|| v.get("result"))
        .or_else(|| v.get("data"))
        .unwrap_or(v);

    let dur = root
        .pointer("/dash/duration")
        .and_then(as_i64_opt)
        .or_else(|| {
            root.get("timelength")
                .and_then(as_i64_opt)
                .map(|t| t / 1000)
        })
        .unwrap_or(0) as i32;

    // International / APP style: video_info.stream_list + dash_audio.
    if let Some(info) = root
        .get("video_info")
        .or_else(|| root.get("videoInfo"))
        .filter(|v| v.get("stream_list").is_some() || v.get("streamList").is_some())
    {
        let dur = info["timelength"]
            .as_i64()
            .or_else(|| info["timelength"].as_str().and_then(|s| s.parse().ok()))
            .unwrap_or(0) as i32
            / 1000;
        let list = info
            .get("stream_list")
            .or_else(|| info.get("streamList"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        for stream in list {
            let node = stream
                .get("dash_video")
                .or_else(|| stream.get("dashVideo"))
                .unwrap_or(&Value::Null);
            let (base, backups) = extract_urls(node);
            if base.is_empty() && backups.is_empty() {
                continue;
            }
            let quality = as_str_opt(
                &stream
                    .get("stream_info")
                    .or_else(|| stream.get("streamInfo"))
                    .map(|i| i.get("quality").cloned().unwrap_or(Value::Null))
                    .unwrap_or(Value::Null),
            )
            .unwrap_or_default();
            out.videos.push(VideoTrack {
                id: quality.clone(),
                dfn: quality_name(&quality).to_string(),
                base_url: pick_url(base, &backups),
                backup_urls: backups,
                res: String::new(),
                fps: String::new(),
                codecs: codec_name(&as_str_opt(&node["codecid"]).unwrap_or_default()).to_string(),
                bandwidth: as_i64_opt(&node["bandwidth"]).unwrap_or(0) / 1000,
                dur,
                size: node.get("size").and_then(as_f64_opt).unwrap_or(0.0),
            });
        }
        let audio = info
            .get("dash_audio")
            .or_else(|| info.get("dashAudio"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        for node in audio {
            let (base, backups) = extract_urls(&node);
            out.audios.push(AudioTrack {
                id: as_str_opt(&node["id"]).unwrap_or_default(),
                dfn: as_str_opt(&node["id"]).unwrap_or_default(),
                base_url: pick_url(base, &backups),
                backup_urls: backups,
                codecs: audio_codec(node["codecs"].as_str().unwrap_or("")),
                bandwidth: as_i64_opt(&node["bandwidth"]).unwrap_or(0) / 1000,
                dur,
            });
        }
        if !out.videos.is_empty() || !out.audios.is_empty() {
            return out;
        }
    }

    if let Some(dash) = root.get("dash") {
        if let Some(videos) = dash.get("video").and_then(Value::as_array) {
            for node in videos {
                let id = as_str_opt(&node["id"]).unwrap_or_default();
                let (base, backups) = extract_urls(node);
                let track = VideoTrack {
                    dfn: quality_name(&id).to_string(),
                    id,
                    base_url: pick_url(base, &backups),
                    backup_urls: backups,
                    res: format!(
                        "{}x{}",
                        as_str_opt(&node["width"]).unwrap_or_default(),
                        as_str_opt(&node["height"]).unwrap_or_default()
                    ),
                    fps: as_str_opt(&node["frame_rate"]).unwrap_or_default(),
                    codecs: codec_name(&as_str_opt(&node["codecid"]).unwrap_or_default())
                        .to_string(),
                    bandwidth: as_i64_opt(&node["bandwidth"]).unwrap_or(0) / 1000,
                    dur,
                    size: node.get("size").and_then(as_f64_opt).unwrap_or(0.0),
                };
                if !out.videos.contains(&track) {
                    out.videos.push(track);
                }
            }
        }

        let mut audio_nodes: Vec<&Value> = dash
            .get("audio")
            .and_then(Value::as_array)
            .map(|a| a.iter().collect())
            .unwrap_or_default();
        if let Some(dolby) = dash.pointer("/dolby/audio").and_then(Value::as_array) {
            audio_nodes.extend(dolby.iter());
        }
        if let Some(flac) = dash.pointer("/flac/audio").filter(|v| !v.is_null()) {
            audio_nodes.push(flac);
        }
        for node in audio_nodes {
            let (base, backups) = extract_urls(node);
            out.audios.push(AudioTrack {
                id: as_str_opt(&node["id"]).unwrap_or_default(),
                dfn: as_str_opt(&node["id"]).unwrap_or_default(),
                base_url: pick_url(base, &backups),
                backup_urls: backups,
                codecs: audio_codec(node["codecs"].as_str().unwrap_or("")),
                bandwidth: as_i64_opt(&node["bandwidth"]).unwrap_or(0) / 1000,
                dur,
            });
        }
    }

    if let Some(durl) = root.get("durl").and_then(Value::as_array) {
        let mut size = 0.0;
        let mut length = 0.0;
        for seg in durl {
            if let Some(u) = seg["url"].as_str() {
                out.clips.push(u.to_string());
            }
            size += seg["size"].as_f64().unwrap_or(0.0);
            length += seg["length"].as_f64().unwrap_or(0.0);
        }
        if let Some(qn_extras) = root.get("qn_extras").and_then(Value::as_array) {
            out.dfns = qn_extras
                .iter()
                .filter_map(|n| as_str_opt(&n["qn"]))
                .collect();
        } else if let Some(accept) = root.get("accept_quality").and_then(Value::as_array) {
            out.dfns = accept.iter().filter_map(as_str_opt).collect();
        }
        let quality = as_str_opt(&root["quality"]).unwrap_or_default();
        out.videos.push(VideoTrack {
            id: quality.clone(),
            dfn: quality_name(&quality).to_string(),
            base_url: String::new(),
            backup_urls: vec![],
            res: String::new(),
            fps: String::new(),
            codecs: codec_name(&as_str_opt(&root["video_codecid"]).unwrap_or_default()).to_string(),
            bandwidth: 0,
            dur: (length / 1000.0) as i32,
            size,
        });
    }

    if let Some(dub) = root.get("dubbing_info") {
        if let Some(bg) = dub.get("background_audio").and_then(Value::as_array) {
            for node in bg {
                let (base, backups) = extract_urls(node);
                out.background_audios.push(AudioTrack {
                    id: as_str_opt(&node["id"]).unwrap_or_default(),
                    dfn: as_str_opt(&node["id"]).unwrap_or_default(),
                    base_url: pick_url(base, &backups),
                    backup_urls: backups,
                    codecs: audio_codec(node["codecs"].as_str().unwrap_or("")),
                    bandwidth: as_i64_opt(&node["bandwidth"]).unwrap_or(0) / 1000,
                    dur,
                });
            }
        }
        if let Some(roles) = dub.get("role_audio_list").and_then(Value::as_array) {
            for role in roles {
                for material in role
                    .get("audio_material_list")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default()
                {
                    let mut audios = Vec::new();
                    for node in material["audio"].as_array().cloned().unwrap_or_default() {
                        let (base, backups) = extract_urls(&node);
                        audios.push(AudioTrack {
                            id: as_str_opt(&node["id"]).unwrap_or_default(),
                            dfn: as_str_opt(&node["id"]).unwrap_or_default(),
                            base_url: pick_url(base, &backups),
                            backup_urls: backups,
                            codecs: audio_codec(node["codecs"].as_str().unwrap_or("")),
                            bandwidth: as_i64_opt(&node["bandwidth"]).unwrap_or(0) / 1000,
                            dur,
                        });
                    }
                    out.role_audios.push(RoleAudio {
                        title: material["title"].as_str().unwrap_or("").to_string(),
                        person_name: material["person_name"].as_str().unwrap_or("").to_string(),
                        path: String::new(),
                        audios,
                    });
                }
            }
        }
    }

    if let Some(clips) = root.get("clip_info_list").and_then(Value::as_array) {
        let mut points: Vec<ViewPoint> = clips
            .iter()
            .filter_map(|c| {
                Some(ViewPoint {
                    title: c["toastText"]
                        .as_str()
                        .unwrap_or("")
                        .replace("即将跳过", ""),
                    start: c["start"].as_i64()? as i32,
                    end: c["end"].as_i64()? as i32,
                })
            })
            .collect();
        points.sort_by_key(|p| p.start);
        let mut filled = Vec::new();
        let mut last_end = 0i32;
        for p in points {
            if last_end < p.start {
                filled.push(ViewPoint {
                    title: "正片".into(),
                    start: last_end,
                    end: p.start,
                });
            }
            last_end = p.end;
            filled.push(p);
        }
        out.extra_points = filled;
    }

    out
}

fn extract_urls(node: &Value) -> (String, Vec<String>) {
    let base = node["base_url"]
        .as_str()
        .or_else(|| node["baseUrl"].as_str())
        .unwrap_or("")
        .to_string();
    let backups = node["backup_url"]
        .as_array()
        .or_else(|| node["backupUrl"].as_array())
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    (base, backups)
}

/// Prefer the first URL without an explicit port (skips PCDN endpoints).
fn pick_url(base: String, backups: &[String]) -> String {
    let all: Vec<&String> = std::iter::once(&base).chain(backups.iter()).collect();
    all.iter()
        .find(|u| !u.is_empty() && !RE_HOST_PORT.is_match(u))
        .map(|u| u.to_string())
        .unwrap_or(base)
}

pub fn codec_name(code: &str) -> &'static str {
    match code {
        "13" => "AV1",
        "12" => "HEVC",
        "7" => "AVC",
        _ => "UNKNOWN",
    }
}

fn audio_codec(code: &str) -> String {
    match code {
        "mp4a.40.2" | "mp4a.40.5" => "M4A".into(),
        "ec-3" => "E-AC-3".into(),
        "fLaC" => "FLAC".into(),
        other => other.to_string(),
    }
}

fn dimension(page: &Value) -> String {
    match (
        page.pointer("/dimension/width"),
        page.pointer("/dimension/height"),
    ) {
        (Some(w), Some(h)) => format!(
            "{}x{}",
            as_str_opt(w).unwrap_or_default(),
            as_str_opt(h).unwrap_or_default()
        ),
        _ => String::new(),
    }
}

fn parse_datetime(s: &str) -> Option<i64> {
    chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S")
        .ok()
        .map(|dt| dt.and_utc().timestamp())
        .or_else(|| {
            chrono::DateTime::parse_from_rfc3339(s)
                .ok()
                .map(|dt| dt.timestamp())
        })
}

fn as_str_opt(v: &Value) -> Option<String> {
    match v {
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

fn as_i64_opt(v: &Value) -> Option<i64> {
    match v {
        Value::Number(n) => n.as_i64(),
        Value::String(s) => s.parse().ok(),
        _ => None,
    }
}

fn as_f64_opt(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.parse().ok(),
        _ => None,
    }
}

pub fn random_user_agent() -> String {
    use rand::Rng;
    let platforms = [
        "Windows NT 10.0; Win64",
        "Macintosh; Intel Mac OS X 10_15",
        "X11; Linux x86_64",
    ];
    let chrome = rand::thread_rng().gen_range(120.0..135.0);
    let p = platforms[rand::thread_rng().gen_range(0..platforms.len())];
    format!(
        "Mozilla/5.0 ({p}) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/{chrome:.3} Safari/537.36"
    )
}

/// Sort / select helpers shared by the CLI.
pub fn sort_videos(
    tracks: &mut [VideoTrack],
    dfn_priority: &[(String, i32)],
    encoding_priority: &[(String, i32)],
    ascending: bool,
) {
    let dfn_rank = |t: &VideoTrack| {
        dfn_priority
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(&t.dfn))
            .map(|(_, v)| *v)
            .unwrap_or(100)
    };
    let enc_rank = |t: &VideoTrack| {
        encoding_priority
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(&t.codecs))
            .map(|(_, v)| *v)
            .unwrap_or(100)
    };
    tracks.sort_by(|a, b| {
        dfn_rank(a)
            .cmp(&dfn_rank(b))
            .then(enc_rank(a).cmp(&enc_rank(b)))
            .then(b.id.cmp(&a.id))
            .then(if ascending {
                a.bandwidth.cmp(&b.bandwidth)
            } else {
                b.bandwidth.cmp(&a.bandwidth)
            })
    });
}

pub fn sort_audio(tracks: &mut [AudioTrack], encoding_priority: &[(String, i32)], ascending: bool) {
    let enc_rank = |t: &AudioTrack| {
        encoding_priority
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(&t.short_codecs()))
            .map(|(_, v)| *v)
            .unwrap_or(100)
    };
    tracks.sort_by(|a, b| {
        enc_rank(a).cmp(&enc_rank(b)).then(if ascending {
            a.bandwidth.cmp(&b.bandwidth)
        } else {
            b.bandwidth.cmp(&a.bandwidth)
        })
    });
}

/// Highest quality advertised by the API (used for a second "free quality" pass).
pub fn max_qn() -> String {
    quality_order()
        .first()
        .copied()
        .unwrap_or("127")
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_intl_stream_list() {
        let v = json!({
            "data": {
                "video_info": {
                    "timelength": 199000,
                    "stream_list": [{
                        "stream_info": {"quality": 80},
                        "dash_video": {
                            "base_url": "https://a/v.m4s",
                            "backup_url": ["https://b/v.m4s"],
                            "bandwidth": 1_000_000,
                            "codecid": 12,
                            "size": 2_000_000
                        }
                    }],
                    "dash_audio": [{
                        "id": 30280,
                        "base_url": "https://a/a.m4s",
                        "backup_url": [],
                        "bandwidth": 128000
                    }]
                }
            }
        });
        let tracks = parse_tracks(&v);
        assert_eq!(tracks.videos.len(), 1);
        assert_eq!(tracks.videos[0].codecs, "HEVC");
        assert_eq!(tracks.videos[0].dfn, "1080P 高清");
        assert_eq!(tracks.videos[0].bandwidth, 1000);
        assert_eq!(tracks.audios.len(), 1);
        assert_eq!(tracks.audios[0].bandwidth, 128);
    }

    #[test]
    fn parses_app_dubbing() {
        let v = json!({
            "data": {
                "timelength": 1000,
                "dash": {"duration": 1, "video": [], "audio": []},
                "dubbing_info": {
                    "background_audio": [{
                        "id": "1", "base_url": "https://bg/a.m4s",
                        "backup_url": [], "bandwidth": 64000, "codecs": "M4A"
                    }],
                    "role_audio_list": [{
                        "audio_material_list": [{
                            "title": "角色",
                            "person_name": "声优",
                            "audio": [{
                                "id": "2", "base_url": "https://role/a.m4s",
                                "backup_url": [], "bandwidth": 32000, "codecs": "M4A"
                            }]
                        }]
                    }]
                }
            }
        });
        let tracks = parse_tracks(&v);
        assert_eq!(tracks.background_audios.len(), 1);
        assert_eq!(tracks.background_audios[0].bandwidth, 64);
        assert_eq!(tracks.role_audios.len(), 1);
        assert_eq!(tracks.role_audios[0].title, "角色");
        assert_eq!(tracks.role_audios[0].audios.len(), 1);
    }
}
