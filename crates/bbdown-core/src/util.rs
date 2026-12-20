//! Formatting helpers: sizes, durations, timestamps, file names and templates.

use std::path::{Path, PathBuf};

use chrono::{DateTime, Local, TimeZone};

pub fn quality_name(id: &str) -> &'static str {
    match id {
        "127" => "8K 超高清",
        "126" => "杜比视界",
        "125" => "HDR 真彩",
        "120" => "4K 超清",
        "116" => "1080P 高帧率",
        "112" => "1080P 高码率",
        "100" => "智能修复",
        "80" => "1080P 高清",
        "74" => "720P 高帧率",
        "64" => "720P 高清",
        "48" => "720P 高清",
        "32" => "480P 清晰",
        "16" => "360P 流畅",
        "5" => "144P 流畅",
        "6" => "240P 流畅",
        _ => "未知清晰度",
    }
}

/// Highest quality first, mirroring `Config.qualitys` insertion order.
pub fn quality_order() -> Vec<&'static str> {
    vec![
        "127", "126", "125", "120", "116", "112", "100", "80", "74", "64", "48", "32", "16", "5",
        "6",
    ]
}

pub fn format_file_size(size: f64) -> String {
    let units = ["B", "KB", "MB", "GB", "TB"];
    let mut value = size.max(0.0);
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < units.len() {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{} B", value as u64)
    } else {
        format!("{value:.2} {}", units[unit])
    }
}

pub fn format_duration(seconds: i64, absolute: bool) -> String {
    let secs = seconds.max(0);
    let h = secs / 3600;
    let m = (secs % 3600) / 60;
    let s = secs % 60;
    if absolute {
        format!("{h:02}:{m:02}:{s:02}")
    } else if h == 0 {
        format!("{m:02}m{s:02}s")
    } else {
        format!("{h}h{m:02}m{s:02}s")
    }
}

pub fn format_timestamp(ts: i64, fmt: &str) -> String {
    if ts <= 0 {
        return "null".to_string();
    }
    match Local.timestamp_opt(ts, 0).single() {
        Some(dt) => dt.format(fmt).to_string(),
        None => ts.to_string(),
    }
}

pub fn chrono_from_unix(ts: i64) -> Option<DateTime<Local>> {
    Local.timestamp_opt(ts, 0).single()
}

/// Characters that are invalid on Windows and that would break nested paths.
fn sanitize_char(c: char, replacement: char, filter_slash: bool) -> char {
    let invalid = matches!(
        c,
        '<' | '>' | '|' | '"' | ':' | '*' | '?' | '\\' | '/' | '\0'..='\u{1f}'
    );
    if invalid || (filter_slash && c == '/') {
        replacement
    } else {
        c
    }
}

pub fn sanitize_filename(input: &str, replacement: char, filter_slash: bool) -> String {
    input
        .chars()
        .map(|c| sanitize_char(c, replacement, filter_slash))
        .collect()
}

/// Trim trailing dots/spaces which are illegal in Windows file names.
pub fn clean_title(input: &str) -> String {
    sanitize_filename(input, '_', true)
        .trim()
        .trim_end_matches('.')
        .trim()
        .to_string()
}

/// Replace `<key>` placeholders. Unknown keys are left untouched, like the original.
pub fn render_template(pattern: &str, values: &[(&str, String)]) -> String {
    let mut out = String::with_capacity(pattern.len());
    let bytes = pattern.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'<' {
            if let Some(end) = pattern[i..].find('>') {
                let key = &pattern[i + 1..i + end];
                if let Some((_, v)) = values.iter().find(|(k, _)| *k == key) {
                    out.push_str(v);
                    i += end + 1;
                    continue;
                }
            }
        }
        let ch = pattern[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Ensure the rendered path ends with `.mp4`, respecting a user-supplied extension.
pub fn ensure_extension(mut path: String, ext: &str) -> String {
    let lower = path.to_lowercase();
    if !(lower.ends_with(".mp4")
        || lower.ends_with(".m4a")
        || lower.ends_with(".flv")
        || lower.ends_with(".mkv"))
    {
        path.push_str(ext);
    }
    path
}

pub fn ensure_dir(path: &Path) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() && !parent.exists() {
            std::fs::create_dir_all(parent)?;
        }
    }
    Ok(())
}

/// Resolve a binary by name: explicit path > current dir > PATH.
pub fn find_binary(name: &str) -> Option<PathBuf> {
    let exe = if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    };
    // Prefer a binary shipped next to our own executable (important for the
    // Windows GUI, where the working directory is arbitrary).
    if let Ok(current) = std::env::current_exe() {
        if let Some(dir) = current.parent() {
            let p = dir.join(&exe);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    let local = std::env::current_dir().ok().map(|d| d.join(&exe));
    if let Some(p) = local {
        if p.is_file() {
            return Some(p);
        }
    }
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(&exe))
        .find(|p| p.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes() {
        assert_eq!(format_file_size(512.0), "512 B");
        assert_eq!(format_file_size(1536.0), "1.50 KB");
        assert_eq!(format_file_size(1024.0 * 1024.0 * 3.5), "3.50 MB");
    }

    #[test]
    fn durations() {
        assert_eq!(format_duration(65, false), "01m05s");
        assert_eq!(format_duration(3725, false), "1h02m05s");
        assert_eq!(format_duration(3725, true), "01:02:05");
        // Regression from upstream #1052: > 24h must not wrap around.
        assert_eq!(format_duration(90_061, false), "25h01m01s");
    }

    #[test]
    fn template() {
        let values = vec![
            ("videoTitle", "标题".to_string()),
            ("pageNumber", "3".to_string()),
        ];
        assert_eq!(
            render_template("<videoTitle>/[P<pageNumber>]<pageTitle>", &values),
            "标题/[P3]<pageTitle>"
        );
    }

    #[test]
    fn filenames() {
        assert_eq!(clean_title("a/b:c*d"), "a_b_c_d");
        assert_eq!(clean_title("..."), "");
    }

    #[test]
    fn timestamps() {
        assert_eq!(format_timestamp(0, "%Y"), "null");
    }
}
