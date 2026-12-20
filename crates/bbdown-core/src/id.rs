//! Pure (network-free) parsing of user input into a reference kind.

use std::sync::LazyLock;

use anyhow::{bail, Result};
use regex::Regex;

/// First `http(s)://...` URL embedded in arbitrary text (share messages etc.).
static RE_URL_IN_TEXT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?i)https?://[^\s<>"'，。！？、；：）】》」』]+"#).unwrap());
/// Scheme-less bilibili links such as `bilibili.com/video/BV...` or `b23.tv/xxx`.
static RE_BARE_URL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?i)(?:[a-z0-9-]+\.)*(?:bilibili\.com|b23\.tv|bili2233\.cn|bili\.com)/[^\s<>"'，。！？、；：）】》」』]*"#,
    )
    .unwrap()
});
/// A BV identifier inside free-form text.
static RE_BV_TOKEN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[Bb][Vv]1[0-9A-Za-z]{9}").unwrap());

/// Strip punctuation that commonly trails a URL pasted from chat or notes.
fn clean_url_tail(raw: &str) -> &str {
    raw.trim_end_matches(|c: char| {
        matches!(
            c,
            '.' | ',' | ';' | ')' | ']' | '}' | '\'' | '"' | '!' | '?' | '…'
        )
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Parsed {
    Av(i64),
    Bv(String),
    Ep(String),
    Ss(String),
    Md(String),
    CheeseEp(String),
    CheeseSs(String),
    Url(String),
}

impl Parsed {
    pub fn from_input(input: &str) -> Result<Self> {
        // Copied text often carries BOM / zero-width spaces / full-width spaces.
        let trimmed = input
            .trim()
            .trim_matches(|c: char| matches!(c, '\u{feff}' | '\u{200b}' | '\u{3000}'));
        if trimmed.is_empty() {
            bail!("输入为空");
        }
        // 1) Any full URL inside the text (handles share messages with titles).
        if let Some(m) = RE_URL_IN_TEXT.find(trimmed) {
            let url = clean_url_tail(m.as_str());
            if !url.is_empty() {
                return Ok(Parsed::Url(url.to_string()));
            }
        }
        // 2) Scheme-less links such as `bilibili.com/video/BV...?...`.
        if let Some(m) = RE_BARE_URL.find(trimmed) {
            let bare = clean_url_tail(m.as_str());
            if !bare.is_empty() {
                return Ok(Parsed::Url(format!("https://{bare}")));
            }
        }
        let lower = trimmed.to_lowercase();
        if let Some(digits) = lower.strip_prefix("av") {
            return parse_number(digits, "av").map(Parsed::Av);
        }
        if lower.starts_with("bv") {
            let bv: String = trimmed.chars().take(12).collect();
            if crate::bv::decode(&bv).is_some() {
                return Ok(Parsed::Bv(bv));
            }
            bail!("无法识别的 BV 号: {trimmed}");
        }
        if let Some(rest) = lower.strip_prefix("cheese/") {
            if let Some(ep) = rest.strip_prefix("ep") {
                return parse_number(ep, "cheese ep").map(|n| Parsed::CheeseEp(n.to_string()));
            }
            if let Some(ss) = rest.strip_prefix("ss") {
                return parse_number(ss, "cheese ss").map(|n| Parsed::CheeseSs(n.to_string()));
            }
            bail!("无法识别的课程 ID: {trimmed}");
        }
        if let Some(ep) = lower.strip_prefix("ep") {
            return parse_number(ep, "ep").map(|n| Parsed::Ep(n.to_string()));
        }
        if let Some(ss) = lower.strip_prefix("ss") {
            return parse_number(ss, "ss").map(|n| Parsed::Ss(n.to_string()));
        }
        if let Some(md) = lower.strip_prefix("md") {
            return parse_number(md, "md").map(|n| Parsed::Md(n.to_string()));
        }
        // 3) A bare BV id embedded in free-form text.
        if let Some(m) = RE_BV_TOKEN.find(trimmed) {
            let bv = m.as_str();
            if crate::bv::decode(bv).is_some() {
                return Ok(Parsed::Bv(bv.to_string()));
            }
        }
        bail!("输入有误: {trimmed} (支持 av/bv/ep/ss/md/cheese/ep 或视频链接)")
    }
}

fn parse_number(s: &str, what: &str) -> Result<i64> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        bail!("无效的 {what} 号: {s}");
    }
    let n: i64 = s.parse()?;
    if n <= 0 {
        bail!("无效的 {what} 号: {s}");
    }
    Ok(n)
}

/// Extract `name=value` from a query string without pulling in a URL parser
/// (mirrors `GetQueryString` in the original implementation).
pub fn query_value(url: &str, name: &str) -> Option<String> {
    let query = url.split_once('?')?.1;
    let query = query.split('#').next().unwrap_or(query);
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            if k == name {
                return Some(v.to_string());
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids() {
        assert_eq!(Parsed::from_input("av170001").unwrap(), Parsed::Av(170001));
        assert_eq!(
            Parsed::from_input("BV17x411w7KC").unwrap(),
            Parsed::Bv("BV17x411w7KC".into())
        );
        assert_eq!(
            Parsed::from_input("ep12345").unwrap(),
            Parsed::Ep("12345".into())
        );
        assert_eq!(Parsed::from_input("ss99").unwrap(), Parsed::Ss("99".into()));
        assert!(Parsed::from_input("nonsense").is_err());
    }

    #[test]
    fn full_and_bare_links() {
        let url = "https://www.bilibili.com/video/BV1qhCUztEVF/?trackid=web_pegasus_0.router-web-pegasus-2479516-f6fct.1797782869798.39&spm_id_from=333.1007.tianma.4-4-14.click&vd_source=15aa13841e2b1cfabfa6c99f4a976859";
        assert_eq!(
            Parsed::from_input(url).unwrap(),
            Parsed::Url(url.to_string())
        );
        // Missing scheme (what the browser address bar copies sometimes drops).
        let bare = "www.bilibili.com/video/BV1qhCUztEVF/?trackid=web_pegasus_0.router-web-pegasus-2479516-f6fct.1797782869798.39&spm_id_from=333.1007.tianma.4-4-14.click&vd_source=15aa13841e2b1cfabfa6c99f4a976859";
        assert_eq!(
            Parsed::from_input(bare).unwrap(),
            Parsed::Url(format!("https://{bare}"))
        );
        assert!(matches!(
            Parsed::from_input("bilibili.com/video/BV1qhCUztEVF/").unwrap(),
            Parsed::Url(u) if u == "https://bilibili.com/video/BV1qhCUztEVF/"
        ));
        // Share text with a title and trailing punctuation.
        let shared = format!("【测试视频】 {url}，快来看");
        assert_eq!(
            Parsed::from_input(&shared).unwrap(),
            Parsed::Url(url.to_string())
        );
        let shared_no_scheme = "【测试视频】 bilibili.com/video/BV1qhCUztEVF/?p=2。快来看";
        assert_eq!(
            Parsed::from_input(shared_no_scheme).unwrap(),
            Parsed::Url("https://bilibili.com/video/BV1qhCUztEVF/?p=2".into())
        );
        // Zero-width / BOM noise.
        assert_eq!(
            Parsed::from_input("\u{feff}https://b23.tv/abc  ").unwrap(),
            Parsed::Url("https://b23.tv/abc".into())
        );
        // Bare BV inside text.
        assert_eq!(
            Parsed::from_input("【测试视频】BV1qhCUztEVF 快来看").unwrap(),
            Parsed::Bv("BV1qhCUztEVF".into())
        );
        assert!(crate::bv::decode("BV1qhCUztEVF").is_some());
    }

    #[test]
    fn queries() {
        let url = "https://space.bilibili.com/1/lists/1560264?type=season&x=1";
        assert_eq!(query_value(url, "type").unwrap(), "season");
        assert_eq!(query_value(url, "x").unwrap(), "1");
        assert_eq!(query_value(url, "missing"), None);
    }
}
