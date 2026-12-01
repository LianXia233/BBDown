//! Danmaku (bullet comment) XML parsing and ASS rendering.
//!
//! Ported from `DanmakuUtil` but with a deterministic lane allocator instead of
//! the upstream collision controller (same visual result for typical densities).

use anyhow::{Context, Result};

const MONITOR_WIDTH: i32 = 1920;
const MONITOR_HEIGHT: i32 = 1080;
const FONT_SIZE: i32 = 40;
const SCROLL_SECONDS: f64 = 8.0;
const FIXED_SECONDS: f64 = 4.0;
const LANES: i32 = 24;

#[derive(Debug, Clone)]
pub struct DanmakuItem {
    pub time: f64,
    pub mode: i32,
    pub color: String,
    pub content: String,
}

impl DanmakuItem {
    fn parse_attr(attr: &str, content: &str) -> Option<Self> {
        let parts: Vec<&str> = attr.split(',').collect();
        if parts.len() < 8 {
            return None;
        }
        Some(Self {
            time: parts[0].parse().ok()?,
            mode: parts[1].parse().ok()?,
            color: rgb_to_ass(parts[3].parse().ok()?),
            content: content.to_string(),
        })
    }

    fn end_time(&self) -> f64 {
        if self.mode == 4 || self.mode == 5 {
            self.time + FIXED_SECONDS
        } else {
            self.time + SCROLL_SECONDS
        }
    }
}

fn rgb_to_ass(rgb: u32) -> String {
    let r = (rgb >> 16) & 0xff;
    let g = (rgb >> 8) & 0xff;
    let b = rgb & 0xff;
    format!("{b:02X}{g:02X}{r:02X}")
}

/// Parse `<i><d p="...">text</d>...</i>`.
pub fn parse_xml(xml: &str) -> Result<Vec<DanmakuItem>> {
    use quick_xml::events::Event;
    use quick_xml::Reader;

    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);
    let mut items = Vec::new();
    let mut attr: Option<String> = None;
    let mut in_d = false;

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) | Ok(Event::Empty(e)) if e.name().as_ref() == b"d" => {
                attr = e
                    .attributes()
                    .flatten()
                    .find(|a| a.key.as_ref() == b"p")
                    .and_then(|a| a.unescape_value().ok())
                    .map(|v| v.to_string());
                in_d = true;
            }
            Ok(Event::Text(t)) if in_d => {
                if let Some(a) = attr.take() {
                    let text = t.unescape().unwrap_or_default();
                    if let Some(item) = DanmakuItem::parse_attr(&a, text.as_ref()) {
                        items.push(item);
                    }
                }
                in_d = false;
            }
            Ok(Event::End(e)) if e.name().as_ref() == b"d" => {
                in_d = false;
            }
            Ok(Event::Eof) => break,
            Err(e) => return Err(anyhow::anyhow!("弹幕 XML 解析失败: {e}")),
            _ => {}
        }
    }
    Ok(items)
}

fn ass_time(seconds: f64) -> String {
    let cs = (seconds.max(0.0) * 100.0).round() as u64;
    format!(
        "{:01}:{:02}:{:02}.{:02}",
        cs / 360_000,
        (cs / 6000) % 60,
        (cs / 100) % 60,
        cs % 100
    )
}

fn escape_text(text: &str) -> String {
    text.replace('\\', "\\\\")
        .replace('{', "（")
        .replace('}', "）")
        .replace('\n', " ")
}

/// Render items to an ASS file compatible with the upstream template.
pub fn to_ass(items: &[DanmakuItem]) -> String {
    let mut sorted: Vec<&DanmakuItem> = items.iter().collect();
    sorted.sort_by(|a, b| a.time.total_cmp(&b.time));

    let mut out = String::with_capacity(sorted.len() * 90 + 600);
    out.push_str("[Script Info]\n");
    out.push_str("Script Updated By: BBDown.rs\n");
    out.push_str("ScriptType: v4.00+\n");
    out.push_str(&format!(
        "PlayResX: {MONITOR_WIDTH}\nPlayResY: {MONITOR_HEIGHT}\n"
    ));
    out.push_str("Aspect Ratio: 16:9\nCollisions: Normal\nWrapStyle: 2\nScaledBorderAndShadow: yes\nYCbCr Matrix: TV.601\n");
    out.push_str("[V4+ Styles]\n");
    out.push_str("Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding\n");
    out.push_str(&format!(
        "Style: BBDOWN_Style, 黑体, {FONT_SIZE}, &H00FFFFFF, &H00FFFFFF, &H00000000, &H00000000, 0, 0, 0, 0, 100, 100, 0.00, 0.00, 1, 2, 0, 7, 0, 0, 0, 0\n"
    ));
    out.push_str("[Events]\n");
    out.push_str(
        "Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n",
    );

    for (i, item) in sorted.iter().enumerate() {
        let lane = (i as i32) % LANES;
        let y = 20 + lane * (MONITOR_HEIGHT - 80) / LANES;
        let effect = match item.mode {
            5 => format!("\\an8\\pos({}, {})", MONITOR_WIDTH / 2, y),
            4 => format!("\\an2\\pos({}, {})", MONITOR_WIDTH / 2, MONITOR_HEIGHT - y),
            _ => {
                let width = (item.content.chars().count() as i32) * FONT_SIZE;
                format!("\\move({MONITOR_WIDTH}, {y}, {}, {y})", -width)
            }
        };
        let color = if item.color == "FFFFFF" {
            String::new()
        } else {
            format!("\\c&H{}&", item.color)
        };
        out.push_str(&format!(
            "Dialogue: 2,{},{},BBDOWN_Style,,0000,0000,0000,,{{{}{}}}{}\n",
            ass_time(item.time),
            ass_time(item.end_time()),
            effect,
            color,
            escape_text(&item.content)
        ));
    }
    out
}

pub fn save_ass(items: &[DanmakuItem], path: &std::path::Path) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).ok();
    }
    std::fs::write(path, to_ass(items))
        .with_context(|| format!("写入弹幕文件失败: {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"<?xml version="1.0"?><i>
        <chatid>1</chatid>
        <d p="1.5,1,25,16777215,0,0,0,0">滚动&amp;弹幕</d>
        <d p="10,5,25,255,0,0,0,0">顶部弹幕</d>
    </i>"#;

    #[test]
    fn parse_and_render() {
        let items = parse_xml(SAMPLE).unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].content, "滚动&弹幕");
        let ass = to_ass(&items);
        assert!(ass.contains("Dialogue: 2,0:00:01.50"));
        assert!(ass.contains("\\an8\\pos(960"));
    }
}
