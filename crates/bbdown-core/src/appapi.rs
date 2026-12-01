//! Bilibili APP gRPC `PlayView` client.
//!
//! The official Android client talks HTTP/2 gRPC with protobuf. Rather than
//! pulling in tonic + protoc, this module hand-encodes the tiny request
//! (`PlayViewReq`, 14 fields) and decodes only the response fields BBDown uses
//! (`PlayViewReply` + the binary metadata headers). It is deliberately schema
//! driven, not a generic protobuf DOM.

use std::io::Read;

use anyhow::{anyhow, bail, Context, Result};
use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use flate2::read::GzDecoder;
use reqwest::header::{HeaderMap, HeaderValue};
use reqwest::Client;
use serde_json::{json, Value};

const UGC_URL: &str = "https://grpc.biliapi.net/bilibili.app.playurl.v1.PlayURL/PlayView";
const PGC_URL: &str = "https://app.bilibili.com/bilibili.pgc.gateway.player.v2.PlayURL/PlayView";
const APP_KEY: &str = "android64";
const BUILD: i32 = 7_320_200;
const CHANNEL: &str = "xiaomi_cn_tv.danmaku.bili_zm20200902";
const BRAND: &str = "M2012K11AC";
const MODEL: &str = "Build/RKQ1.200826.002";
const OS_VER: &str = "11";

pub async fn playview(
    http: &Client,
    token: &str,
    ep_id: &str,
    cid: &str,
    bangumi: bool,
    encoding: &str,
) -> Result<Value> {
    let payload = encode_request(ep_id, cid, encoding)?;
    let headers = build_headers(token)?;
    let url = if bangumi { PGC_URL } else { UGC_URL };

    let mut framed = Vec::with_capacity(payload.len() + 5);
    framed.push(0u8);
    framed.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    framed.extend_from_slice(&payload);

    let resp = http
        .post(url)
        .headers(headers)
        .body(framed)
        .send()
        .await
        .context("APP gRPC 请求失败")?;
    let status = resp.status();
    let body = resp.bytes().await.context("读取 APP gRPC 响应失败")?;
    if !status.is_success() {
        bail!("APP gRPC 返回 HTTP {status}");
    }
    let message = read_frame(&body)?;
    let mut reply = parse_reply(&message)?;
    // Some server builds omit DashVideo.codecid; infer it from the requested
    // codec so the muxer still tags hvc1 correctly.
    let inferred = match encoding.to_uppercase().as_str() {
        "AVC" => 7,
        "AV1" => 13,
        _ => 12,
    };
    for (_, item) in &mut reply.streams {
        if item.codecid == 0 {
            item.codecid = inferred;
        }
    }
    Ok(to_dash_json(&reply))
}

fn read_frame(body: &[u8]) -> Result<Vec<u8>> {
    if body.len() < 5 {
        bail!("APP gRPC 响应过短: {} 字节", body.len());
    }
    let flag = body[0];
    let len = u32::from_be_bytes([body[1], body[2], body[3], body[4]]) as usize;
    if body.len() < 5 + len {
        bail!("APP gRPC 帧长度不匹配: 声明 {len}, 实际 {}", body.len() - 5);
    }
    let data = &body[5..5 + len];
    if flag == 1 {
        let mut out = Vec::new();
        GzDecoder::new(data)
            .read_to_end(&mut out)
            .context("解压 APP gRPC 响应失败")?;
        Ok(out)
    } else {
        Ok(data.to_vec())
    }
}

// --------------------------------------------------------------- request encoding

fn encode_request(ep_id: &str, cid: &str, encoding: &str) -> Result<Vec<u8>> {
    let ep: i64 = ep_id.parse().unwrap_or(0);
    let cid: i64 = cid.parse().unwrap_or(0);
    let codec = match encoding.to_uppercase().as_str() {
        "AVC" => 1,
        "AV1" => 3,
        _ => 2,
    };
    let mut out = Vec::new();
    pb_varint(&mut out, 1, ep as u64);
    pb_varint(&mut out, 2, cid as u64);
    pb_varint(&mut out, 3, 127);
    pb_varint(&mut out, 4, 0);
    pb_varint(&mut out, 5, 4048);
    pb_varint(&mut out, 6, 0);
    pb_varint(&mut out, 7, 2);
    pb_varint(&mut out, 8, 1);
    pb_string(&mut out, 9, "main.ugc-video-detail.0.0");
    pb_string(&mut out, 10, "main.my-history.0.0");
    pb_varint(&mut out, 12, codec);
    Ok(out)
}

fn build_headers(token: &str) -> Result<HeaderMap> {
    let mut h = HeaderMap::new();
    h.insert("user-agent", HeaderValue::from_str(&format!(
        "Dalvik/2.1.0 (Linux; U; Android {OS_VER}; {BRAND} {MODEL}) 7.32.0 os/android model/{BRAND} mobi_app/android build/{BUILD} channel/{CHANNEL} innerVer/{BUILD} osVer/{OS_VER} network/2 grpc-java-cronet/1.36.1"
    ))?);
    h.insert("te", HeaderValue::from_static("trailers"));
    h.insert("content-type", HeaderValue::from_static("application/grpc"));
    h.insert("grpc-encoding", HeaderValue::from_static("identity"));
    h.insert(
        "grpc-accept-encoding",
        HeaderValue::from_static("identity,gzip"),
    );
    h.insert("grpc-timeout", HeaderValue::from_static("17996161u"));
    h.insert(
        "authorization",
        HeaderValue::from_str(&format!("identify_v1 {token}"))?,
    );

    let fawkes = {
        let mut v = Vec::new();
        pb_string(&mut v, 1, APP_KEY);
        pb_string(&mut v, 2, "prod");
        pb_string(&mut v, 3, "dedf8669");
        v
    };
    let metadata = {
        let mut v = Vec::new();
        if !token.is_empty() {
            pb_string(&mut v, 1, token);
        }
        pb_string(&mut v, 2, "android");
        pb_varint(&mut v, 4, BUILD as u64);
        pb_string(&mut v, 5, CHANNEL);
        pb_string(&mut v, 7, "android");
        v
    };
    let device = {
        let mut v = Vec::new();
        pb_varint(&mut v, 1, 1);
        pb_varint(&mut v, 2, BUILD as u64);
        pb_string(&mut v, 4, "android");
        pb_string(&mut v, 5, "android");
        pb_string(&mut v, 7, CHANNEL);
        pb_string(&mut v, 8, BRAND);
        pb_string(&mut v, 9, MODEL);
        pb_string(&mut v, 10, OS_VER);
        v
    };
    let network = {
        let mut v = Vec::new();
        pb_varint(&mut v, 1, 1);
        pb_string(&mut v, 3, "46007");
        v
    };
    let locale = {
        let mut inner = Vec::new();
        pb_string(&mut inner, 1, "zh");
        pb_string(&mut inner, 3, "CN");
        let mut v = Vec::new();
        pb_bytes(&mut v, 1, &inner);
        v
    };
    h.insert("x-bili-fawkes-req-bin", bin_header(&fawkes)?);
    h.insert("x-bili-metadata-bin", bin_header(&metadata)?);
    h.insert("x-bili-device-bin", bin_header(&device)?);
    h.insert("x-bili-network-bin", bin_header(&network)?);
    h.insert("x-bili-locale-bin", bin_header(&locale)?);
    h.insert("x-bili-restriction-bin", HeaderValue::from_static(""));
    h.insert("x-bili-exps-bin", HeaderValue::from_static(""));
    Ok(h)
}

fn bin_header(data: &[u8]) -> Result<HeaderValue> {
    let text = B64.encode(data);
    HeaderValue::from_str(&text).map_err(Into::into)
}

fn pb_varint(out: &mut Vec<u8>, field: u32, value: u64) {
    out.push((field << 3) as u8);
    let mut v = value;
    loop {
        let mut byte = (v & 0x7f) as u8;
        v >>= 7;
        if v != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if v == 0 {
            break;
        }
    }
}

fn pb_bytes(out: &mut Vec<u8>, field: u32, data: &[u8]) {
    out.push(((field << 3) | 2) as u8);
    let mut len = data.len();
    loop {
        let mut byte = (len & 0x7f) as u8;
        len >>= 7;
        if len != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if len == 0 {
            break;
        }
    }
    out.extend_from_slice(data);
}

fn pb_string(out: &mut Vec<u8>, field: u32, value: &str) {
    pb_bytes(out, field, value.as_bytes());
}

// -------------------------------------------------------------- response decoding

#[derive(Default, Debug)]
struct DashItem {
    id: u64,
    base_url: String,
    backup: Vec<String>,
    bandwidth: u64,
    codecid: u64,
    size: u64,
}

#[derive(Default, Debug)]
struct AudioMaterial {
    audio_id: String,
    title: String,
    person: String,
    audios: Vec<DashItem>,
}

#[derive(Default, Debug)]
struct Reply {
    timelength: u64,
    streams: Vec<(u64, DashItem)>,
    audios: Vec<DashItem>,
    flac: Option<DashItem>,
    dolby: Option<DashItem>,
    clips: Vec<(i64, i64, String)>,
    background: Option<AudioMaterial>,
    roles: Vec<AudioMaterial>,
}

fn parse_reply(data: &[u8]) -> Result<Reply> {
    let mut reply = Reply::default();
    let mut r = Reader::new(data);
    while !r.eof() {
        let key = r.varint()?;
        let field = (key >> 3) as u32;
        let wire = (key & 7) as u8;
        match (field, wire) {
            (1, 2) => parse_video_info(r.bytes()?, &mut reply)?,
            (3, 2) => parse_business(r.bytes()?, &mut reply)?,
            (7, 2) => parse_ext(r.bytes()?, &mut reply)?,
            _ => r.skip(wire)?,
        }
    }
    Ok(reply)
}

fn parse_video_info(data: &[u8], reply: &mut Reply) -> Result<()> {
    let mut r = Reader::new(data);
    while !r.eof() {
        let key = r.varint()?;
        let field = (key >> 3) as u32;
        let wire = (key & 7) as u8;
        match (field, wire) {
            (3, 0) => reply.timelength = r.varint()?,
            (5, 2) => {
                let mut quality = 0;
                let mut video = DashItem::default();
                parse_stream(r.bytes()?, &mut quality, &mut video)?;
                if !video.base_url.is_empty() {
                    reply.streams.push((quality, video));
                }
            }
            (6, 2) => reply.audios.push(parse_dash(r.bytes()?)?),
            (7, 2) => reply.dolby = parse_dolby(r.bytes()?)?,
            (9, 2) => reply.flac = parse_dolby(r.bytes()?)?,
            _ => r.skip(wire)?,
        }
    }
    Ok(())
}

fn parse_stream(data: &[u8], quality: &mut u64, video: &mut DashItem) -> Result<()> {
    let mut r = Reader::new(data);
    while !r.eof() {
        let key = r.varint()?;
        let field = (key >> 3) as u32;
        let wire = (key & 7) as u8;
        match (field, wire) {
            (1, 2) => {
                let mut sr = Reader::new(r.bytes()?);
                while !sr.eof() {
                    let k = sr.varint()?;
                    match (k >> 3, (k & 7) as u8) {
                        (1, 0) => *quality = sr.varint()?,
                        _ => sr.skip((k & 7) as u8)?,
                    }
                }
            }
            (2, 2) => *video = parse_dash(r.bytes()?)?,
            _ => r.skip(wire)?,
        }
    }
    Ok(())
}

fn parse_dolby(data: &[u8]) -> Result<Option<DashItem>> {
    let mut r = Reader::new(data);
    let mut item = None;
    while !r.eof() {
        let key = r.varint()?;
        match (key >> 3, (key & 7) as u8) {
            (2, 2) => item = Some(parse_dash(r.bytes()?)?),
            _ => r.skip((key & 7) as u8)?,
        }
    }
    Ok(item)
}

fn parse_dash(data: &[u8]) -> Result<DashItem> {
    let mut item = DashItem::default();
    let mut r = Reader::new(data);
    while !r.eof() {
        let key = r.varint()?;
        let field = (key >> 3) as u32;
        let wire = (key & 7) as u8;
        match (field, wire) {
            (1, 0) => item.id = r.varint()?,
            (2, 2) => item.base_url = String::from_utf8_lossy(r.bytes()?).into_owned(),
            (3, 2) => item
                .backup
                .push(String::from_utf8_lossy(r.bytes()?).into_owned()),
            (4, 0) => item.bandwidth = r.varint()?,
            (5, 0) => item.codecid = r.varint()?,
            (7, 0) => item.size = r.varint()?,
            _ => r.skip(wire)?,
        }
    }
    Ok(item)
}

fn parse_business(data: &[u8], reply: &mut Reply) -> Result<()> {
    let mut r = Reader::new(data);
    while !r.eof() {
        let key = r.varint()?;
        match (key >> 3, (key & 7) as u8) {
            (6, 2) => {
                let mut start = 0;
                let mut end = 0;
                let mut text = String::new();
                let mut cr = Reader::new(r.bytes()?);
                while !cr.eof() {
                    let k = cr.varint()?;
                    match (k >> 3, (k & 7) as u8) {
                        (2, 0) => start = cr.varint()? as i64,
                        (3, 0) => end = cr.varint()? as i64,
                        (5, 2) => text = String::from_utf8_lossy(cr.bytes()?).into_owned(),
                        _ => cr.skip((k & 7) as u8)?,
                    }
                }
                reply.clips.push((start, end, text));
            }
            _ => r.skip((key & 7) as u8)?,
        }
    }
    Ok(())
}

fn parse_ext(data: &[u8], reply: &mut Reply) -> Result<()> {
    let mut r = Reader::new(data);
    while !r.eof() {
        let key = r.varint()?;
        match (key >> 3, (key & 7) as u8) {
            (1, 2) => parse_dubbing(r.bytes()?, reply)?,
            _ => r.skip((key & 7) as u8)?,
        }
    }
    Ok(())
}

fn parse_dubbing(data: &[u8], reply: &mut Reply) -> Result<()> {
    let mut r = Reader::new(data);
    while !r.eof() {
        let key = r.varint()?;
        match (key >> 3, (key & 7) as u8) {
            (1, 2) => reply.background = Some(parse_material(r.bytes()?)?),
            (2, 2) => {
                let mut rr = Reader::new(r.bytes()?);
                while !rr.eof() {
                    let k = rr.varint()?;
                    match (k >> 3, (k & 7) as u8) {
                        (4, 2) => reply.roles.push(parse_material(rr.bytes()?)?),
                        _ => rr.skip((k & 7) as u8)?,
                    }
                }
            }
            _ => r.skip((key & 7) as u8)?,
        }
    }
    Ok(())
}

fn parse_material(data: &[u8]) -> Result<AudioMaterial> {
    let mut m = AudioMaterial::default();
    let mut r = Reader::new(data);
    while !r.eof() {
        let key = r.varint()?;
        let field = (key >> 3) as u32;
        let wire = (key & 7) as u8;
        match (field, wire) {
            (1, 2) => m.audio_id = String::from_utf8_lossy(r.bytes()?).into_owned(),
            (2, 2) => m.title = String::from_utf8_lossy(r.bytes()?).into_owned(),
            (5, 2) => m.person = String::from_utf8_lossy(r.bytes()?).into_owned(),
            (3, 2) if m.title.is_empty() => {
                m.title = String::from_utf8_lossy(r.bytes()?).into_owned()
            }
            (7, 2) => m.audios.push(parse_dash(r.bytes()?)?),
            _ => r.skip(wire)?,
        }
    }
    Ok(m)
}

struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }
    fn eof(&self) -> bool {
        self.pos >= self.data.len()
    }
    fn varint(&mut self) -> Result<u64> {
        let mut value = 0u64;
        let mut shift = 0;
        loop {
            let b = *self
                .data
                .get(self.pos)
                .ok_or_else(|| anyhow!("protobuf 越界"))?;
            self.pos += 1;
            value |= ((b & 0x7f) as u64) << shift;
            if b & 0x80 == 0 {
                return Ok(value);
            }
            shift += 7;
            if shift > 63 {
                bail!("protobuf varint 过长");
            }
        }
    }
    fn bytes(&mut self) -> Result<&'a [u8]> {
        let len = self.varint()? as usize;
        let end = self.pos + len;
        let slice = self
            .data
            .get(self.pos..end)
            .ok_or_else(|| anyhow!("protobuf 长度越界"))?;
        self.pos = end;
        Ok(slice)
    }
    fn skip(&mut self, wire: u8) -> Result<()> {
        match wire {
            0 => {
                self.varint()?;
            }
            1 => self.pos += 8,
            2 => {
                let n = self.varint()? as usize;
                self.pos += n;
            }
            5 => self.pos += 4,
            _ => bail!("不支持的 protobuf wire type {wire}"),
        }
        if self.pos > self.data.len() {
            bail!("protobuf 跳转越界");
        }
        Ok(())
    }
}

// ------------------------------------------------------------------- JSON shaping

fn to_dash_json(reply: &Reply) -> Value {
    let dur = reply.timelength / 1000;
    let video: Vec<Value> = reply
        .streams
        .iter()
        .map(|(quality, item)| {
            let bandwidth = (item.size * 8).checked_div(dur).unwrap_or(0);
            json!({
                "id": quality.to_string(),
                "base_url": item.base_url,
                "backup_url": item.backup,
                "bandwidth": bandwidth,
                "codecid": item.codecid.to_string(),
                "size": item.size,
            })
        })
        .collect();
    let audio: Vec<Value> = reply
        .audios
        .iter()
        .map(|a| {
            json!({
                "id": a.id.to_string(),
                "base_url": a.base_url,
                "backup_url": a.backup,
                "bandwidth": a.bandwidth,
                "codecs": "M4A",
            })
        })
        .collect();
    let flac = reply.flac.as_ref().map(|a| {
        json!({"audio": {
            "id": a.id.to_string(), "base_url": a.base_url, "backup_url": a.backup,
            "bandwidth": a.bandwidth, "codecs": "FLAC"
        }})
    });
    let dolby = reply.dolby.as_ref().map(|a| {
        json!({"audio": [{
            "id": a.id.to_string(), "base_url": a.base_url, "backup_url": a.backup,
            "bandwidth": a.bandwidth, "codecs": "E-AC-3"
        }]})
    });
    let clips: Vec<Value> = reply
        .clips
        .iter()
        .map(|(start, end, text)| json!({"start": start, "end": end, "toastText": text}))
        .collect();

    let mut dubbing = json!({});
    if let Some(bg) = &reply.background {
        dubbing["background_audio"] = material_json(bg);
    }
    if !reply.roles.is_empty() {
        dubbing["role_audio_list"] = Value::Array(
            reply
                .roles
                .iter()
                .map(|m| json!({"audio_material_list": [material_json(m)]}))
                .collect(),
        );
    }

    json!({
        "code": 0,
        "data": {
            "timelength": reply.timelength,
            "dash": {
                "duration": dur,
                "video": video,
                "audio": audio,
                "flac": flac,
                "dolby": dolby,
            },
            "clip_info_list": clips,
            "dubbing_info": dubbing,
        }
    })
}

fn material_json(m: &AudioMaterial) -> Value {
    json!({
        "audio_id": m.audio_id,
        "title": m.title,
        "person_name": m.person,
        "audio": m.audios.iter().map(|a| json!({
            "id": a.id.to_string(),
            "base_url": a.base_url,
            "backup_url": a.backup,
            "bandwidth": a.bandwidth,
            "codecs": "M4A",
        })).collect::<Vec<_>>(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_request_fields() {
        let req = encode_request("170001", "123", "AVC").unwrap();
        let mut r = Reader::new(&req);
        let mut seen = Vec::new();
        while !r.eof() {
            let key = r.varint().unwrap();
            let field = key >> 3;
            seen.push(field);
            if field == 9 || field == 10 {
                r.bytes().unwrap();
            } else {
                r.varint().unwrap();
            }
        }
        assert_eq!(seen, vec![1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 12]);
    }

    #[test]
    fn decodes_grpc_frame() {
        let payload = encode_request("1", "2", "HEVC").unwrap();
        let mut frame = vec![0u8];
        frame.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        frame.extend_from_slice(&payload);
        assert_eq!(read_frame(&frame).unwrap(), payload);
    }
}
