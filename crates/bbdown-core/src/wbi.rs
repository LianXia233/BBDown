//! WBI request signing (web interface anti-crawl signature).

use md5::{Digest, Md5};

/// Byte permutation published by Bilibili and used by every client.
const MIXIN_TAB: [usize; 32] = [
    46, 47, 18, 2, 53, 8, 23, 32, 15, 50, 10, 31, 58, 3, 45, 35, 27, 43, 5, 49, 33, 9, 42, 19, 29,
    28, 14, 39, 12, 38, 41, 13,
];

fn file_stem(url: &str) -> &str {
    let last = url.rsplit('/').next().unwrap_or(url);
    last.split('.').next().unwrap_or(last)
}

/// Build the 32-byte mixin key from `wbi_img.img_url` + `wbi_img.sub_url`.
pub fn mixin_key(img_url: &str, sub_url: &str) -> String {
    let orig = format!("{}{}", file_stem(img_url), file_stem(sub_url));
    let bytes = orig.as_bytes();
    MIXIN_TAB
        .iter()
        .filter_map(|i| bytes.get(*i).copied())
        .map(|b| b as char)
        .collect()
}

fn md5_hex(input: &str) -> String {
    let mut hasher = Md5::new();
    hasher.update(input.as_bytes());
    hex::encode(hasher.finalize())
}

/// Sign a parameter list, returning the full query string including `w_rid`.
///
/// Every parameter is percent-encoded, values have the characters Bilibili strips
/// (`!'()*`) removed, and the list is sorted by key — the canonical algorithm.
pub fn sign_params(params: &[(String, String)], key: &str) -> String {
    let mut sorted: Vec<(String, String)> = params
        .iter()
        .map(|(k, v)| {
            let cleaned: String = v.chars().filter(|c| !"!'()*".contains(*c)).collect();
            (k.clone(), cleaned)
        })
        .collect();
    sorted.sort_by(|a, b| a.0.cmp(&b.0));

    let query = sorted
        .iter()
        .map(|(k, v)| format!("{}={}", urlencoding::encode(k), urlencoding::encode(v)))
        .collect::<Vec<_>>()
        .join("&");

    let w_rid = md5_hex(&format!("{query}{key}"));
    format!("{query}&w_rid={w_rid}")
}

/// Plain MD5 signature used by the legacy app / TV endpoints.
pub fn legacy_sign(params: &str, secret: &str) -> String {
    md5_hex(&format!("{params}{secret}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stem_extraction() {
        assert_eq!(
            file_stem("https://i0.hdslb.com/bfs/wbi/7cd084941338484aae1ad9425b84077c.png"),
            "7cd084941338484aae1ad9425b84077c"
        );
    }

    #[test]
    fn mixin_length() {
        let key = mixin_key(
            "https://i0.hdslb.com/bfs/wbi/7cd084941338484aae1ad9425b84077c.png",
            "https://i0.hdslb.com/bfs/wbi/4932caff0ff746eab6f01bf08b70ac45.png",
        );
        assert_eq!(key.len(), 32);
    }

    #[test]
    fn sign_shape() {
        let params = vec![
            ("foo".to_string(), "114".to_string()),
            ("bar".to_string(), "514".to_string()),
            ("zab".to_string(), "a b".to_string()),
        ];
        let qs = sign_params(&params, "key");
        assert!(qs.starts_with("bar=514&foo=114&zab=a%20b&w_rid="), "{qs}");
        assert_eq!(qs.len(), "bar=514&foo=114&zab=a%20b&w_rid=".len() + 32);
    }
}
