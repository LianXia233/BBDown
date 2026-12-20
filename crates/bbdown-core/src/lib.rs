//! Core library of BBDown.rs: ids, signing, API access, parsing, formatting.

pub mod api;
pub mod appapi;
pub mod bv;
pub mod danmaku;
pub mod id;
pub mod model;
pub mod qr_login;
pub mod subtitle;
pub mod util;
pub mod wbi;

pub use api::{parse_tracks, BiliClient, PlayOptions, PlayerExtras, Ref};
pub use model::*;
