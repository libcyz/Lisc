pub mod cookie;
pub mod crypto;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{anyhow, Context, Result};
use reqwest::header::{HeaderMap, HeaderValue, COOKIE, ORIGIN, REFERER, USER_AGENT};
use serde_json::{json, Value};

use crate::model::{Playlist, Quality, Track, TrackSource, UserProfile};
use cookie::CookieStore;
use crypto::{generate_chain_id, generate_sdevice_id, weapi_encrypt};

const PC_UA: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/124.0.0.0 Safari/537.36";

#[derive(Debug, Clone)]
pub struct ResolvedAudio {
    pub url: String,
    pub spec: String,
}

#[derive(Debug, Clone)]
pub enum QrPollStatus {
    Expired,
    WaitingScan,
    WaitingConfirm,
    Success,
    Unknown(i64, String),
}

#[derive(Clone)]
pub struct NeteaseClient {
    http: reqwest::Client,
    cookies: Arc<Mutex<CookieStore>>,
}

impl NeteaseClient {
    pub fn new(cookie_path: PathBuf) -> Result<Self> {
        let mut store = CookieStore::load_or_empty(cookie_path);

        // Also honor MUSICFOX_COOKIE env var just like go-musicfox
        if !store.has_login_cookie() {
            if let Ok(env_cookie) = std::env::var("MUSICFOX_COOKIE") {
                if !env_cookie.trim().is_empty() {
                    store.merge_cookie_string(&env_cookie);
                }
            }
        }

        if store.get("sDeviceId").is_none() {
            store.upsert(
                "sDeviceId".to_string(),
                generate_sdevice_id(),
                "music.163.com".to_string(),
                "/".to_string(),
                false,
                false,
            );
        }

        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .pool_max_idle_per_host(4)
            .build()
            .context("failed to build reqwest client")?;

        Ok(Self {
            http,
            cookies: Arc::new(Mutex::new(store)),
        })
    }

    pub fn cookie_path(&self) -> PathBuf {
        self.cookies.lock().unwrap().path().to_path_buf()
    }

    pub fn reload_cookies(&self) {
        self.cookies.lock().unwrap().reload();
    }

    pub fn import_cookie_string(&self, raw: &str) -> Result<usize> {
        let mut guard = self.cookies.lock().unwrap();
        let n = guard.merge_cookie_string(raw);
        if n > 0 {
            guard.save()?;
        }
        Ok(n)
    }

    pub fn save_cookies(&self) -> Result<()> {
        self.cookies.lock().unwrap().save()
    }

    async fn post_weapi(
        &self,
        url: &str,
        mut payload: Value,
        include_cookies: bool,
        extra_cookies: &[(&str, &str)],
    ) -> Result<Value> {
        let csrf = if include_cookies {
            self.cookies
                .lock()
                .unwrap()
                .get("__csrf")
                .unwrap_or_default()
        } else {
            String::new()
        };

        if let Some(obj) = payload.as_object_mut() {
            obj.entry("csrf_token".to_string())
                .or_insert_with(|| Value::String(csrf.clone()));
        }

        let (params, enc_sec_key) = weapi_encrypt(&payload.to_string());

        let mut headers = HeaderMap::new();
        headers.insert(USER_AGENT, HeaderValue::from_static(PC_UA));
        headers.insert(REFERER, HeaderValue::from_static("https://music.163.com/"));
        headers.insert(ORIGIN, HeaderValue::from_static("https://music.163.com"));
        headers.insert("Accept-Language", HeaderValue::from_static("zh-CN,zh;q=0.9,en;q=0.8"));

        if include_cookies {
            let cookie_hdr = self
                .cookies
                .lock()
                .unwrap()
                .cookie_header_for_music163(extra_cookies);
            if !cookie_hdr.is_empty() {
                if let Ok(val) = HeaderValue::from_str(&cookie_hdr) {
                    headers.insert(COOKIE, val);
                }
            }
        }

        let resp = self
            .http
            .post(url)
            .headers(headers)
            .form(&[("params", params), ("encSecKey", enc_sec_key)])
            .send()
            .await
            .with_context(|| format!("request failed: {url}"))?;

        if include_cookies {
            let set_cookies: Vec<String> = resp
                .headers()
                .get_all(reqwest::header::SET_COOKIE)
                .iter()
                .filter_map(|v| v.to_str().ok().map(ToOwned::to_owned))
                .collect();
            if !set_cookies.is_empty() {
                let mut guard = self.cookies.lock().unwrap();
                guard.merge_set_cookie_headers(set_cookies.iter().map(String::as_str));
            }
        }

        let text = resp.text().await.context("failed to read response body")?;
        let val: Value = serde_json::from_str(&text)
            .with_context(|| format!("invalid JSON from {url}: {}", &text[..text.len().min(200)]))?;
        Ok(val)
    }

    pub async fn account_info(&self) -> Result<Option<UserProfile>> {
        let val = self
            .post_weapi(
                "https://music.163.com/weapi/nuser/account/get",
                json!({}),
                true,
                &[("os", "pc")],
            )
            .await?;

        let code = val.get("code").and_then(Value::as_i64).unwrap_or(-1);
        if code != 200 {
            return Err(anyhow!("account/get returned code {code}"));
        }
        let Some(profile) = val.get("profile").filter(|v| !v.is_null()) else {
            return Ok(None);
        };
        let uid = profile.get("userId").and_then(Value::as_i64).unwrap_or(0);
        let nickname = profile
            .get("nickname")
            .and_then(Value::as_str)
            .unwrap_or("Unknown")
            .to_string();
        if uid == 0 {
            return Ok(None);
        }
        Ok(Some(UserProfile { uid, nickname }))
    }

    pub async fn user_playlists(&self, uid: i64) -> Result<Vec<Playlist>> {
        let val = self
            .post_weapi(
                "https://music.163.com/weapi/user/playlist",
                json!({
                    "uid": uid.to_string(),
                    "limit": "100",
                    "offset": "0",
                }),
                true,
                &[("os", "pc")],
            )
            .await?;

        let code = val.get("code").and_then(Value::as_i64).unwrap_or(-1);
        if code != 200 {
            return Err(anyhow!("user/playlist returned code {code}"));
        }
        let mut out = Vec::new();
        if let Some(arr) = val.get("playlist").and_then(Value::as_array) {
            for item in arr {
                let id = item.get("id").and_then(Value::as_i64).unwrap_or(0);
                let name = item
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("Untitled")
                    .to_string();
                let track_count = item.get("trackCount").and_then(Value::as_u64).unwrap_or(0);
                let creator = item
                    .pointer("/creator/nickname")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                if id != 0 {
                    out.push(Playlist {
                        id,
                        name,
                        track_count,
                        creator,
                    });
                }
            }
        }
        Ok(out)
    }

    pub async fn playlist_tracks(&self, playlist_id: i64) -> Result<Vec<Track>> {
        let val = self
            .post_weapi(
                "https://music.163.com/weapi/v6/playlist/detail",
                json!({
                    "id": playlist_id.to_string(),
                    "n": "100000",
                    "s": "8",
                }),
                true,
                &[("os", "pc")],
            )
            .await?;

        let code = val.get("code").and_then(Value::as_i64).unwrap_or(-1);
        if code != 200 {
            return Err(anyhow!("playlist/detail returned code {code}"));
        }

        // NetEase may return partial `tracks` and full `trackIds`; fetch remaining via song/detail if needed.
        let mut tracks = Vec::new();
        if let Some(arr) = val.pointer("/playlist/tracks").and_then(Value::as_array) {
            for item in arr {
                if let Some(t) = parse_short_song(item) {
                    tracks.push(t);
                }
            }
        }
        let track_ids: Vec<i64> = val
            .pointer("/playlist/trackIds")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.get("id").and_then(Value::as_i64))
                    .collect()
            })
            .unwrap_or_default();

        if track_ids.len() > tracks.len() {
            // Fetch up to 200 tracks in chunks to keep memory lean
            let limit = track_ids.len().min(200);
            let missing = &track_ids[tracks.len()..limit];
            for chunk in missing.chunks(100) {
                if let Ok(mut extra) = self.song_details(chunk).await {
                    tracks.append(&mut extra);
                }
            }
        }

        Ok(tracks)
    }

    pub async fn song_details(&self, ids: &[i64]) -> Result<Vec<Track>> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let c_arr: Vec<Value> = ids.iter().map(|id| json!({"id": id.to_string()})).collect();
        let ids_str = format!(
            "[{}]",
            ids.iter()
                .map(i64::to_string)
                .collect::<Vec<_>>()
                .join(",")
        );
        let val = self
            .post_weapi(
                "https://music.163.com/weapi/v3/song/detail",
                json!({
                    "c": serde_json::to_string(&c_arr)?,
                    "ids": ids_str,
                }),
                true,
                &[("os", "pc")],
            )
            .await?;

        let mut out = Vec::new();
        if let Some(arr) = val.get("songs").and_then(Value::as_array) {
            for item in arr {
                if let Some(t) = parse_short_song(item) {
                    out.push(t);
                }
            }
        }
        Ok(out)
    }

    pub async fn recent_songs(&self, limit: usize) -> Result<Vec<Track>> {
        let val = self
            .post_weapi(
                "https://music.163.com/weapi/play-record/song/list",
                json!({
                    "limit": limit.to_string(),
                }),
                true,
                &[("os", "pc")],
            )
            .await?;

        let code = val.get("code").and_then(Value::as_i64).unwrap_or(-1);
        if code != 200 {
            return Err(anyhow!("play-record/song/list returned code {code}"));
        }

        let mut out = Vec::new();
        if let Some(arr) = val.pointer("/data/list").and_then(Value::as_array) {
            for entry in arr {
                let rtype = entry
                    .get("resourceType")
                    .and_then(Value::as_str)
                    .unwrap_or("SONG");
                if rtype != "SONG" {
                    continue;
                }
                if let Some(song_obj) = entry.get("data") {
                    if let Some(t) = parse_short_song(song_obj) {
                        out.push(t);
                    }
                }
            }
        }
        Ok(out)
    }

    pub async fn daily_recommend(&self) -> Result<Vec<Track>> {
        let val = self
            .post_weapi(
                "https://music.163.com/weapi/v3/discovery/recommend/songs",
                json!({}),
                true,
                &[("os", "ios")],
            )
            .await?;

        let code = val.get("code").and_then(Value::as_i64).unwrap_or(-1);
        if code != 200 {
            return Err(anyhow!("recommend/songs returned code {code} (need login?)"));
        }
        let mut out = Vec::new();
        if let Some(arr) = val.pointer("/data/dailySongs").and_then(Value::as_array) {
            for item in arr {
                if let Some(t) = parse_short_song(item) {
                    out.push(t);
                }
            }
        }
        Ok(out)
    }

    pub async fn search_songs(&self, keyword: &str, limit: usize) -> Result<Vec<Track>> {
        let val = self
            .post_weapi(
                "https://music.163.com/weapi/cloudsearch/pc",
                json!({
                    "s": keyword,
                    "type": "1",
                    "limit": limit.to_string(),
                    "offset": "0",
                }),
                true,
                &[("os", "pc")],
            )
            .await?;

        let code = val.get("code").and_then(Value::as_i64).unwrap_or(-1);
        if code != 200 {
            return Err(anyhow!("cloudsearch returned code {code}"));
        }
        let mut out = Vec::new();
        if let Some(arr) = val.pointer("/result/songs").and_then(Value::as_array) {
            for item in arr {
                if let Some(t) = parse_short_song(item) {
                    out.push(t);
                }
            }
        }
        Ok(out)
    }

    pub async fn song_url(&self, song_id: i64, quality: Quality) -> Result<ResolvedAudio> {
        let val = self
            .post_weapi(
                "https://music.163.com/weapi/song/enhance/player/url/v1",
                json!({
                    "ids": format!("[{song_id}]"),
                    "level": quality.as_api_str(),
                    "encodeType": "flac",
                }),
                true,
                &[("os", "pc")],
            )
            .await?;

        let code = val.get("code").and_then(Value::as_i64).unwrap_or(-1);
        if code != 200 {
            return Err(anyhow!("song/url/v1 returned code {code}"));
        }
        let entry = val.pointer("/data/0");
        let url = entry
            .and_then(|d| d.get("url"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if url.is_empty() {
            return Err(anyhow!("无可用播放链接（可能需要 VIP 或版权受限）"));
        }

        let audio_type = entry
            .and_then(|d| d.get("type"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let level = entry
            .and_then(|d| d.get("level"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let br = entry
            .and_then(|d| d.get("br"))
            .and_then(Value::as_u64)
            .unwrap_or(0);

        let spec = if level.eq_ignore_ascii_case("hires") {
            "Hi-Res".to_string()
        } else if audio_type.eq_ignore_ascii_case("flac")
            || level.eq_ignore_ascii_case("lossless")
        {
            "FLAC".to_string()
        } else if br >= 1000 {
            format!("{}k", br / 1000)
        } else {
            quality.default_spec_label().to_string()
        };

        Ok(ResolvedAudio { url, spec })
    }

    /// Fetch synced LRC (and optional translation LRC) via `/weapi/song/lyric`.
    pub async fn song_lyric(&self, song_id: i64) -> Result<Vec<crate::lyric::LyricLine>> {
        let val = self
            .post_weapi(
                "https://music.163.com/weapi/song/lyric",
                json!({
                    "id": song_id.to_string(),
                    "lv": "-1",
                    "kv": "-1",
                    "tv": "-1",
                }),
                true,
                &[("os", "pc")],
            )
            .await?;

        let lrc = val
            .pointer("/lrc/lyric")
            .and_then(Value::as_str)
            .unwrap_or("");
        let tlyric = val
            .pointer("/tlyric/lyric")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty());

        Ok(crate::lyric::parse_lrc(lrc, tlyric))
    }

    pub async fn fetch_image_bytes(&self, url: &str) -> Result<Vec<u8>> {
        let resp = self
            .http
            .get(url)
            .header(USER_AGENT, PC_UA)
            .header(REFERER, "https://music.163.com/")
            .send()
            .await
            .with_context(|| format!("cover fetch failed: {url}"))?;
        let bytes = resp.bytes().await.context("failed to read cover bytes")?;
        Ok(bytes.to_vec())
    }

    /// Report song start (`startplay`) to NetEase so cloud "最近播放" stays in sync.
    pub async fn report_play_start(&self, song_id: i64) -> Result<()> {
        let csrf = self
            .cookies
            .lock()
            .unwrap()
            .get("__csrf")
            .unwrap_or_default();
        let logs = json!([{
            "action": "startplay",
            "json": {
                "id": song_id,
                "type": "song",
                "content": "",
                "mainsite": "1",
                "mainsiteWeb": "1",
            }
        }]);
        let url = format!("https://clientlogusf.music.163.com/weapi/feedback/weblog?csrf_token={csrf}");
        let _ = self
            .post_weapi(
                &url,
                json!({
                    "logs": logs.to_string(),
                    "csrf_token": csrf,
                }),
                true,
                &[("os", "pc")],
            )
            .await?;
        Ok(())
    }

    /// Report song end (`play`) to NetEase so cloud "最近播放" / 听歌记录 updates in real time.
    pub async fn report_play_end(&self, song_id: i64, played_secs: u64, completed: bool) -> Result<()> {
        let csrf = self
            .cookies
            .lock()
            .unwrap()
            .get("__csrf")
            .unwrap_or_default();
        let end_type = if completed { "playend" } else { "ui" };
        let logs = json!([{
            "action": "play",
            "json": {
                "type": "song",
                "wifi": 0,
                "download": 0,
                "id": song_id,
                "time": played_secs,
                "end": end_type,
                "source": "",
                "mainsite": "1",
                "mainsiteWeb": "1",
                "content": "",
            }
        }]);
        let url = format!("https://clientlogusf.music.163.com/weapi/feedback/weblog?csrf_token={csrf}");
        let _ = self
            .post_weapi(
                &url,
                json!({
                    "logs": logs.to_string(),
                    "csrf_token": csrf,
                }),
                true,
                &[("os", "pc")],
            )
            .await?;
        Ok(())
    }

    /// QR Login Step 1: obtain unikey + scannable NetEase QR URL.
    pub async fn qr_get_key(&self) -> Result<(String, String)> {
        let val = self
            .post_weapi(
                "https://music.163.com/weapi/login/qrcode/unikey",
                json!({
                    "type": 1,
                    "noCheckToken": true,
                }),
                false,
                &[],
            )
            .await?;

        let code = val.get("code").and_then(Value::as_i64).unwrap_or(-1);
        let unikey = val
            .get("unikey")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if code != 200 || unikey.is_empty() {
            return Err(anyhow!("获取二维码 unikey 失败 (code={code})"));
        }

        let sdevice = self.cookies.lock().unwrap().get("sDeviceId");
        let chain_id = generate_chain_id(sdevice.as_deref());
        let qr_url = format!("http://music.163.com/login?codekey={unikey}&chainId={chain_id}");
        Ok((unikey, qr_url))
    }

    /// QR Login Step 2: poll QR scan/confirm status. On 803, cookies are merged & saved automatically.
    pub async fn qr_check_status(&self, unikey: &str) -> Result<QrPollStatus> {
        let val = self
            .post_weapi(
                "https://music.163.com/weapi/login/qrcode/client/login",
                json!({
                    "type": 1,
                    "noCheckToken": true,
                    "key": unikey,
                }),
                true,
                &[("os", "pc"), ("NMTID", "musicfox_rs_qr")],
            )
            .await?;

        let code = val.get("code").and_then(Value::as_i64).unwrap_or(-1);
        let msg = val
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();

        match code {
            800 => Ok(QrPollStatus::Expired),
            801 => Ok(QrPollStatus::WaitingScan),
            802 => Ok(QrPollStatus::WaitingConfirm),
            803 => {
                // Persist newly acquired MUSIC_U / __csrf cookies immediately
                let _ = self.save_cookies();
                Ok(QrPollStatus::Success)
            }
            _ => Ok(QrPollStatus::Unknown(code, msg)),
        }
    }
}

fn parse_short_song(item: &Value) -> Option<Track> {
    let id = item.get("id").and_then(Value::as_i64)?;
    let name = item
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("Unknown")
        .to_string();
    let duration_ms = item
        .get("dt")
        .or_else(|| item.get("duration"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let album = item
        .pointer("/al/name")
        .or_else(|| item.pointer("/album/name"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();

    let artists_arr = item
        .get("ar")
        .or_else(|| item.get("artists"))
        .and_then(Value::as_array);
    let artist = artists_arr
        .map(|arr| {
            arr.iter()
                .filter_map(|a| a.get("name").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join(" / ")
        })
        .unwrap_or_default();

    // Reuse go-musicfox cover URL rule: al.picUrl / album.picUrl + `?param=512y512`
    let cover_url = item
        .pointer("/al/picUrl")
        .or_else(|| item.pointer("/album/picUrl"))
        .or_else(|| item.get("picUrl"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(|s| {
            let base = s.replace("http://", "https://");
            if base.contains("param=") {
                base
            } else if base.contains('?') {
                format!("{base}&param=512y512")
            } else {
                format!("{base}?param=512y512")
            }
        });

    Some(Track {
        source: TrackSource::Netease(id),
        name,
        artist,
        album,
        duration_ms,
        audio_spec: None,
        cover_url,
    })
}
