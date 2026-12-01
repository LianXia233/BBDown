//! Pure (network-free) parsing of user input into a reference kind.

use anyhow::{bail, Result};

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
        let trimmed = input.trim();
        if trimmed.is_empty() {
            bail!("输入为空");
        }
        if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
            return Ok(Parsed::Url(trimmed.to_string()));
        }
        let lower = trimmed.to_lowercase();
        if let Some(digits) = lower.strip_prefix("av") {
            return parse_number(digits, "av").map(Parsed::Av);
        }
        if lower.starts_with("bv") {
            let bv = &trimmed[..trimmed.len().min(12)];
            if crate::bv::decode(bv).is_some() {
                return Ok(Parsed::Bv(bv.to_string()));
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
    fn queries() {
        let url = "https://space.bilibili.com/1/lists/1560264?type=season&x=1";
        assert_eq!(query_value(url, "type").unwrap(), "season");
        assert_eq!(query_value(url, "x").unwrap(), "1");
        assert_eq!(query_value(url, "missing"), None);
    }
}
