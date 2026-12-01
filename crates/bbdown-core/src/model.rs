//! Core domain model shared by the BBDown.rs pipeline.

use serde::{Deserialize, Serialize};

/// One page (分P / 剧集) of a video.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Page {
    pub index: i32,
    pub aid: String,
    pub cid: String,
    pub epid: String,
    pub title: String,
    pub dur: i32,
    pub res: String,
    pub pub_time: i64,
    pub cover: Option<String>,
    pub desc: Option<String>,
    pub owner_name: Option<String>,
    pub owner_mid: Option<String>,
}

impl Page {
    pub fn bvid(&self) -> String {
        self.aid
            .parse::<i64>()
            .map(crate::bv::encode)
            .unwrap_or_default()
    }
}

#[derive(Debug, Clone, Default)]
pub struct VInfo {
    pub title: String,
    pub desc: String,
    pub pic: String,
    pub pub_time: i64,
    pub is_bangumi: bool,
    pub is_cheese: bool,
    /// Season finished. Only meaningful for bangumi / cheese.
    pub is_bangumi_end: bool,
    /// Episode index auto-selected from a URL like `.../ep123`.
    pub index: Option<String>,
    pub pages: Vec<Page>,
    pub is_stein_gate: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct VideoTrack {
    pub id: String,
    pub dfn: String,
    pub base_url: String,
    pub backup_urls: Vec<String>,
    pub res: String,
    pub fps: String,
    pub codecs: String,
    /// kbps, mirrors the C# implementation
    pub bandwidth: i64,
    pub dur: i32,
    pub size: f64,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct AudioTrack {
    pub id: String,
    pub dfn: String,
    pub base_url: String,
    pub backup_urls: Vec<String>,
    pub codecs: String,
    pub bandwidth: i64,
    pub dur: i32,
}

impl AudioTrack {
    pub fn short_codecs(&self) -> String {
        self.codecs.to_uppercase().replace('-', "")
    }
}

#[derive(Debug, Clone, Default)]
pub struct RoleAudio {
    pub title: String,
    pub person_name: String,
    pub path: String,
    pub audios: Vec<AudioTrack>,
}

#[derive(Debug, Clone, Default)]
pub struct ViewPoint {
    pub title: String,
    pub start: i32,
    pub end: i32,
}

#[derive(Debug, Clone, Default)]
pub struct ParsedTracks {
    pub videos: Vec<VideoTrack>,
    pub audios: Vec<AudioTrack>,
    pub background_audios: Vec<AudioTrack>,
    pub role_audios: Vec<RoleAudio>,
    /// FLV mode (legacy `durl` responses) segments.
    pub clips: Vec<String>,
    /// Qualities advertised by the FLV response.
    pub dfns: Vec<String>,
    /// Bangumi intro / outro markers.
    pub extra_points: Vec<ViewPoint>,
    pub raw_json: String,
}

#[derive(Debug, Clone, Default)]
pub struct Subtitle {
    pub lan: String,
    pub url: String,
}

#[derive(Debug, Clone, Default)]
pub struct PlayContext {
    pub aid: String,
    pub cid: String,
    pub ep_id: String,
    pub qn: String,
    pub encoding: String,
}
