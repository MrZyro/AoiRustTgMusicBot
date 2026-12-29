//! Native Rust client for the AoiMusic Media API (`https://www.aoinetwork.in`).
//!
//! 100% behavioral parity with `AoiMusic/core/media_api.py`:
//! - `GET /api/health` (fallback `GET /health`)
//! - `POST /v1/resolve`
//! - `POST /v1/search`
//! - `POST /v1/formats`
//! - `GET /v1/link` (attaches `?key=` to `/stream/` permalinks for FFmpeg/TgCalls)
//! - `GET /warm`
//! - `POST /v1/download` (in-memory & streaming `download_to`)
//! - Shell/injection character guard on all forwarded URLs

use futures::StreamExt;
use regex::Regex;
use reqwest::{header, Client, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::Duration;
use thiserror::Error;
use tokio::io::AsyncWriteExt;
use tracing::{info, warn};


fn extract_yt_id_for_api(input: &str) -> Option<String> {
    let trimmed = input.trim();
    if trimmed.len() == 11
        && trimmed
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return Some(trimmed.to_string());
    }
    let re = Regex::new(
        r"(?:youtube\.com/(?:watch\?v=|shorts/|embed/|live/)|youtu\.be/)([A-Za-z0-9_-]{11})",
    )
    .ok()?;
    re.captures(trimmed)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().to_string())
}

pub const DEFAULT_BASE_URL: &str = "https://www.aoinetwork.in";

#[derive(Debug, Error)]
pub enum AoiMusicApiError {
    #[error("[{status} {code}] {message}")]
    Api {
        status: u16,
        code: String,
        message: String,
        error_id: Option<String>,
        payload: Option<Value>,
    },
    #[error("refusing to forward a link with injection characters")]
    InjectionRejected,
    #[error("http transport error: {0}")]
    Transport(#[source] reqwest::Error),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

// Signed stream URLs must not appear in logs or playback error messages.
impl From<reqwest::Error> for AoiMusicApiError {
    fn from(error: reqwest::Error) -> Self {
        Self::Transport(error.without_url())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LinkResponse {
    pub title: Option<String>,
    #[serde(rename = "type")]
    pub kind: Option<String>,
    pub stream_url: Option<String>,
    #[serde(skip)]
    pub duration_secs: u64,
}

/// Accept seconds or a clock string. Zero means the provider omitted the length.
pub(crate) fn parse_duration_label(label: &str) -> u64 {
    let mut parts = label.trim().split(':');
    let Some(mut total) = parts.next().and_then(|s| s.parse::<u32>().ok()) else {
        return 0;
    };
    for (index, part) in parts.enumerate() {
        let Ok(n) = part.parse::<u32>() else { return 0 };
        if index >= 2 || n >= 60 {
            return 0;
        }
        let Some(next) = total.checked_mul(60).and_then(|v| v.checked_add(n)) else {
            return 0;
        };
        total = next;
    }
    u64::from(total)
}

pub(crate) fn media_duration(item: &Value) -> u64 {
    ["duration_secs", "duration_seconds", "duration", "duration_string", "lengthSeconds"]
        .iter()
        .filter_map(|key| item.get(*key))
        .map(|v| match v {
            Value::String(label) => parse_duration_label(label),
            _ => v.as_f64().filter(|n| *n > 0.0 && *n <= u32::MAX as f64).unwrap_or(0.0) as u64,
        })
        .find(|secs| *secs > 0)
        .unwrap_or(0)
}

#[derive(Clone)]
pub struct AoiMusicApi {
    base_url: String,
    api_key: Option<String>,
    client: Client,
}

impl std::fmt::Debug for AoiMusicApi {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AoiMusicApi")
            .field("base_url", &self.base_url)
            .field("api_key", &self.api_key.as_ref().map(|_| "***"))
            .finish()
    }
}

impl AoiMusicApi {
    /// True only when `url` has the exact same scheme+host as the API base
    /// (string-prefix checks leak the key to `base.evil.com`).
    fn same_host_as_base(&self, url: &str) -> bool {
        match (reqwest::Url::parse(&self.base_url), reqwest::Url::parse(url)) {
            (Ok(b), Ok(u)) => b.scheme() == u.scheme() && b.host_str() == u.host_str(),
            _ => false,
        }
    }

    pub fn new(base_url: impl Into<String>, api_key: Option<String>) -> Self {
        let client = Client::builder()
            .timeout(Duration::from_secs(300))
            .connect_timeout(Duration::from_secs(10))
            .pool_max_idle_per_host(16)
            .build()
            .expect("reqwest client builder");

        Self {
            base_url: base_url.into().trim_end_matches('/').to_string(),
            api_key: api_key.filter(|k| !k.trim().is_empty()),
            client,
        }
    }

    pub fn guard_url(value: &str) -> Result<&str, AoiMusicApiError> {
        let re = Regex::new(r"\$\(|\$\{|`|;|\||\\|\r|\n|[\x00-\x1f\x7f<>]").unwrap();
        if re.is_match(value) {
            return Err(AoiMusicApiError::InjectionRejected);
        }
        Ok(value)
    }

    fn build_headers(&self) -> header::HeaderMap {
        let mut h = header::HeaderMap::new();
        h.insert(header::ACCEPT, header::HeaderValue::from_static("application/json"));
        if let Some(ref key) = self.api_key {
            if let Ok(val) = header::HeaderValue::from_str(key) {
                h.insert("x-api-key", val);
            }
        }
        h
    }

    fn parse_api_error(status: StatusCode, payload: Option<Value>) -> AoiMusicApiError {
        if let Some(msg) = payload
            .as_ref()
            .and_then(|v| v.get("error"))
            .and_then(|v| v.as_str())
        {
            return AoiMusicApiError::Api {
                status: status.as_u16(),
                code: payload
                    .as_ref()
                    .and_then(|v| v.get("code"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("error")
                    .to_string(),
                message: msg.to_string(),
                error_id: None,
                payload,
            };
        }
        let err = payload.as_ref().and_then(|v| v.get("error")).and_then(|v| v.as_object());
        if let Some(obj) = err {
            AoiMusicApiError::Api {
                status: status.as_u16(),
                code: obj
                    .get("code")
                    .and_then(|v| v.as_str())
                    .unwrap_or("error")
                    .to_string(),
                message: obj
                    .get("message")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
                error_id: obj
                    .get("error_id")
                    .and_then(|v| v.as_str())
                    .map(String::from),
                payload: Some(Value::Object(obj.clone())),
            }
        } else {
            AoiMusicApiError::Api {
                status: status.as_u16(),
                code: "unknown".to_string(),
                message: format!("HTTP {}", status.as_u16()),
                error_id: None,
                payload,
            }
        }
    }

    async fn json_request(
        &self,
        method: reqwest::Method,
        path: &str,
        query: Option<&[(String, String)]>,
        body: Option<Value>,
    ) -> Result<Value, AoiMusicApiError> {
        let url = format!("{}{}", self.base_url, path);
        let mut req = self
            .client
            .request(method, &url)
            .headers(self.build_headers())
            .timeout(Duration::from_secs(45));
        if let Some(q) = query {
            req = req.query(q);
        }
        if let Some(b) = body {
            req = req.json(&b);
        }
        let resp = req.send().await?;
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        let payload: Option<Value> = serde_json::from_str(&text).ok();
        if status.is_client_error() || status.is_server_error() {
            return Err(Self::parse_api_error(status, payload));
        }
        match payload {
            Some(v) => Ok(v),
            None if text.trim().is_empty() => Ok(json!({})),
            None => Err(AoiMusicApiError::Api {
                status: status.as_u16(),
                code: "NON_JSON_RESPONSE".into(),
                message: format!(
                    "MEDIA_API_URL returned non-JSON (wrong host?): {}",
                    text.chars().take(120).collect::<String>()
                ),
                error_id: None,
                payload: None,
            }),
        }
    }

    pub async fn health(&self) -> Result<Value, AoiMusicApiError> {
        // aoinetwork.in serves health at /api/health ({"ok":true,...});
        // bare /health 404s there. Keep /health as fallback for
        // self-hosted media API deployments.
        match self
            .json_request(reqwest::Method::GET, "/api/health", None, None)
            .await
        {
            Ok(v) => Ok(v),
            Err(AoiMusicApiError::Api { status: 404, .. }) => {
                self.json_request(reqwest::Method::GET, "/health", None, None)
                    .await
            }
            Err(e) => Err(e),
        }
    }

    pub async fn check(&self) -> bool {
        // Real API check only — the website homepage returning 200 used to
        // report "healthy" while every API route/key was broken.
        match self.health().await {
            Ok(data) => {
                let ok = data.get("ok").and_then(|v| v.as_bool()).unwrap_or(false)
                    || data.get("status").and_then(|v| v.as_str()) == Some("ok");
                if !ok {
                    warn!("AoiMusic API /health did not report ok: {data}");
                }
                ok
            }
            Err(e) => {
                warn!("AoiMusic API health check failed (check MEDIA_API_URL/MEDIA_API_KEY): {e}");
                false
            }
        }
    }

    /// Resolve directly via www.aoinetwork.in `/api/{audio|video}/{videoId}?key=...`
    pub async fn aoi_network_media(
        &self,
        video_id: &str,
        kind: &str,
    ) -> Result<LinkResponse, AoiMusicApiError> {
        let media_type = if kind == "video" { "video" } else { "audio" };
        let path = format!("/api/{media_type}/{}", urlencoding::encode(video_id));
        let mut params = Vec::new();
        if let Some(ref key) = self.api_key {
            params.push(("key".to_string(), key.clone()));
        }
        let val = self
            .json_request(
                reqwest::Method::GET,
                &path,
                if params.is_empty() { None } else { Some(&params) },
                None,
            )
            .await?;
        let ok = val.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
        let stream_url = val.get("url").and_then(|v| v.as_str()).map(String::from);
        let title = val.get("title").and_then(|v| v.as_str()).map(String::from);
        if !ok || stream_url.is_none() {
            let msg = val
                .get("error")
                .and_then(|v| v.as_str())
                .unwrap_or("AoiMusic API returned no stream URL")
                .to_string();
            let code = val
                .get("code")
                .and_then(|v| v.as_str())
                .unwrap_or("MEDIA_FETCH_FAILED")
                .to_string();
            return Err(AoiMusicApiError::Api {
                status: 502,
                code,
                message: msg,
                error_id: None,
                payload: Some(val),
            });
        }
        Ok(LinkResponse {
            title,
            kind: Some(media_type.to_string()),
            stream_url,
            duration_secs: media_duration(&val),
        })
    }

    pub async fn resolve(&self, url: &str) -> Result<Value, AoiMusicApiError> {
        let safe = Self::guard_url(url)?;
        self.json_request(
            reqwest::Method::POST,
            "/v1/resolve",
            None,
            Some(json!({ "url": safe })),
        )
        .await
    }

    pub async fn search(&self, query: &str, limit: usize) -> Result<Value, AoiMusicApiError> {
        self.json_request(
            reqwest::Method::POST,
            "/v1/search",
            None,
            Some(json!({ "q": query, "limit": limit })),
        )
        .await
    }

    pub async fn formats(&self, url: &str) -> Result<Value, AoiMusicApiError> {
        let safe = Self::guard_url(url)?;
        self.json_request(
            reqwest::Method::POST,
            "/v1/formats",
            None,
            Some(json!({ "url": safe })),
        )
        .await
    }

    pub async fn link(
        &self,
        url: &str,
        kind: &str,
        height: Option<u32>,
    ) -> Result<LinkResponse, AoiMusicApiError> {
        let safe = Self::guard_url(url)?;
        if let Some(vid) = extract_yt_id_for_api(safe) {
            match self.aoi_network_media(&vid, kind).await {
                Ok(res) => return Ok(res),
                Err(e) => {
                    warn!("AoiMusic /api/{kind}/{vid} failed ({e}); trying /v1/link fallback");
                }
            }
        }
        let mut params = vec![
            ("url".to_string(), safe.to_string()),
            ("type".to_string(), kind.to_string()),
        ];
        if let Some(h) = height {
            params.push(("height".to_string(), h.to_string()));
        }
        if kind == "audio" {
            params.push(("convert".to_string(), "mp3".to_string()));
        }
        let val = self
            .json_request(reqwest::Method::GET, "/v1/link", Some(&params), None)
            .await?;
        let duration_secs = media_duration(&val);
        let mut res: LinkResponse = serde_json::from_value(val).unwrap_or(LinkResponse {
            title: None,
            kind: None,
            stream_url: None,
            duration_secs: 0,
        });
        res.duration_secs = duration_secs;
        if let (Some(key), Some(su)) = (&self.api_key, &mut res.stream_url) {
            let has_key = su
                .split(['?', '&'])
                .any(|part| part.starts_with("key="));
            if su.contains("/stream/") && !has_key && self.same_host_as_base(su) {
                let sep = if su.contains('?') { '&' } else { '?' };
                su.push(sep);
                su.push_str("key=");
                su.push_str(&urlencoding::encode(key));
            }
        }
        Ok(res)
    }

    pub async fn stream_url(
        &self,
        url: &str,
        kind: &str,
        height: Option<u32>,
    ) -> Result<Option<String>, AoiMusicApiError> {
        match self.link(url, kind, height).await {
            Ok(data) => Ok(data.stream_url),
            Err(AoiMusicApiError::Api { status, code, .. })
                if matches!(status, 400 | 403 | 404) =>
            {
                warn!("AoiMusic API could not resolve {url}: {code}");
                Ok(None)
            }
            Err(e) => Err(e),
        }
    }

    pub async fn warm(
        &self,
        url: &str,
        kind: &str,
        height: Option<u32>,
    ) -> Result<Value, AoiMusicApiError> {
        let safe = Self::guard_url(url)?;
        let mut params = vec![
            ("url".to_string(), safe.to_string()),
            ("type".to_string(), kind.to_string()),
        ];
        if let Some(h) = height {
            params.push(("height".to_string(), h.to_string()));
        }
        self.json_request(reqwest::Method::GET, "/warm", Some(&params), None)
            .await
    }

    /// Stream media bytes directly to disk without buffering the full file in RAM.
    pub async fn download_to(
        &self,
        url: &str,
        path: &Path,
        kind: &str,
        convert: &str,
        height: Option<u32>,
    ) -> Result<PathBuf, AoiMusicApiError> {
        let safe = Self::guard_url(url)?;
        let mut body = json!({ "url": safe, "type": kind });
        if kind == "audio" {
            body["convert"] = json!(convert);
        }
        if let Some(h) = height {
            body["height"] = json!(h);
        }
        let resp = self
            .client
            .post(format!("{}/v1/download", self.base_url))
            .headers(self.build_headers())
            .json(&body)
            .send()
            .await?;

        let status = resp.status();
        if status.is_client_error() || status.is_server_error() {
            let payload: Option<Value> = resp.json().await.ok();
            return Err(Self::parse_api_error(status, payload));
        }

        let ctype = resp
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_ascii_lowercase();
        if ctype.starts_with("text/html") || ctype.starts_with("application/json") {
            return Err(AoiMusicApiError::Api {
                status: 502,
                code: "NON_MEDIA_RESPONSE".into(),
                message: format!("download returned {ctype}, not media"),
                error_id: None,
                payload: None,
            });
        }
        if let Some(parent) = path.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        let tmp = path.with_extension("part");
        let mut file = tokio::fs::File::create(&tmp).await?;
        let mut stream = resp.bytes_stream();
        let mut written = 0usize;
        while let Some(chunk) = stream.next().await {
            let bytes = chunk?;
            written += bytes.len();
            if written > 512 * 1024 * 1024 {
                let _ = tokio::fs::remove_file(&tmp).await;
                return Err(AoiMusicApiError::Api {
                    status: 502,
                    code: "MEDIA_TOO_LARGE".into(),
                    message: "download exceeded 512MB cap".into(),
                    error_id: None,
                    payload: None,
                });
            }
            file.write_all(&bytes).await?;
        }
        file.flush().await?;
        drop(file);
        tokio::fs::rename(&tmp, path).await?;
        info!("AoiMusic API wrote {written} bytes to {}", path.display());
        Ok(path.to_path_buf())
    }

    /// Download a resolved direct media stream URL to a local file in `dest_dir`
    /// so `tgcalls` / `ffmpeg` plays from local disk without CDN/redirect drops.
    pub async fn download_stream_to(
        &self,
        url: &str,
        dest_dir: &Path,
        file_stem: &str,
        is_video: bool,
    ) -> Result<PathBuf, AoiMusicApiError> {
        // Local files only from our own downloads dir (reply-to-media flow);
        // never hand arbitrary filesystem paths to ffmpeg.
        if !url.starts_with("http://") && !url.starts_with("https://") {
            let existing = Path::new(url);
            let canon = existing.canonicalize().map_err(|_| AoiMusicApiError::Api {
                status: 400,
                code: "BAD_STREAM_URL".into(),
                message: format!("unsupported stream URL: {url}"),
                error_id: None,
                payload: None,
            })?;
            let downloads = Path::new("downloads")
                .canonicalize()
                .unwrap_or_else(|_| PathBuf::from("downloads"));
            if canon.starts_with(&downloads) && canon.is_file() {
                return Ok(canon);
            }
            return Err(AoiMusicApiError::Api {
                status: 400,
                code: "BAD_STREAM_URL".into(),
                message: "local stream path outside downloads/ rejected".into(),
                error_id: None,
                payload: None,
            });
        }
        // Cache check BEFORE the network request (signed URLs expire).
        let safe_stem_early: String = file_stem
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' })
            .collect();
        for ext in ["mp3", "m4a", "mp4", "webm", "ogg", "aac"] {
            let candidate = dest_dir.join(format!("{safe_stem_early}.{ext}"));
            if let Ok(meta) = tokio::fs::metadata(&candidate).await {
                if meta.len() > 2048 {
                    info!("Reusing cached media file {}", candidate.display());
                    return Ok(candidate);
                }
            }
        }

        let mut req = self
            .client
            .get(url)
            .header(
                header::USER_AGENT,
                "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36",
            );
        if self.same_host_as_base(url) {
            if let Some(ref key) = self.api_key {
                if let Ok(val) = header::HeaderValue::from_str(key) {
                    req = req.header("x-api-key", val);
                }
            }
        }

        let resp = req.send().await?;
        let status = resp.status();
        let content_type = resp
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_ascii_lowercase();

        if status.is_client_error() || status.is_server_error() {
            let payload: Option<Value> = resp.json().await.ok();
            return Err(Self::parse_api_error(status, payload));
        }

        if content_type.starts_with("text/")
            || content_type.starts_with("application/json")
        {
            let body_preview = resp.text().await.unwrap_or_default();
            let snippet: String = body_preview.chars().take(180).collect();
            return Err(AoiMusicApiError::Api {
                status: 502,
                code: "NON_MEDIA_RESPONSE".to_string(),
                message: format!("Expected audio/video stream, got `{content_type}`: {snippet}"),
                error_id: None,
                payload: None,
            });
        }

        let ext = if content_type.contains("webm") {
            "webm"
        } else if content_type.contains("ogg") || content_type.contains("opus") {
            "ogg"
        } else if content_type.contains("mpeg") || content_type.contains("mp3") {
            "mp3"
        } else if content_type.contains("aac") {
            "aac"
        } else if content_type.contains("mp4") || is_video {
            "mp4"
        } else {
            "m4a"
        };

        let safe_stem: String = file_stem
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' })
            .collect();
        tokio::fs::create_dir_all(dest_dir).await?;
        let out_path = dest_dir.join(format!("{safe_stem}.{ext}"));

        // Reuse valid cached file if already downloaded and non-empty
        if let Ok(meta) = tokio::fs::metadata(&out_path).await {
            if meta.len() > 2048 {
                info!("Reusing cached media file {} ({} bytes)", out_path.display(), meta.len());
                return Ok(out_path);
            }
        }

        // A VC can end while this future is awaiting the next chunk.
        // Give each writer its own path and remove partial files on drop.
        struct PartialFile(PathBuf);
        impl Drop for PartialFile {
            fn drop(&mut self) {
                let _ = std::fs::remove_file(&self.0);
            }
        }
        let partial = PartialFile(dest_dir.join(format!("{safe_stem}.{ext}.{}.part", rand::random::<u64>())));
        let tmp_path = partial.0.as_path();
        let mut file = tokio::fs::File::create(tmp_path).await?;
        let mut stream = resp.bytes_stream();
        let mut written = 0usize;
        while let Some(chunk) = stream.next().await {
            let bytes = chunk?;
            written += bytes.len();
            if written > 512 * 1024 * 1024 {
                drop(file);
                let _ = tokio::fs::remove_file(tmp_path).await;
                return Err(AoiMusicApiError::Api {
                    status: 502,
                    code: "MEDIA_TOO_LARGE".into(),
                    message: "stream exceeded 512MB cap".into(),
                    error_id: None,
                    payload: None,
                });
            }
            file.write_all(&bytes).await?;
        }
        file.flush().await?;
        drop(file);

        if written < 1024 {
            let _ = tokio::fs::remove_file(tmp_path).await;
            return Err(AoiMusicApiError::Api {
                status: 502,
                code: "EMPTY_MEDIA_STREAM".to_string(),
                message: format!("Downloaded stream was too small ({written} bytes)"),
                error_id: None,
                payload: None,
            });
        }

        tokio::fs::rename(tmp_path, &out_path).await?;
        info!(
            "Downloaded stream ({written} bytes, content-type={content_type}) to {}",
            out_path.display()
        );
        Ok(out_path)
    }

    /// Fetch raw image bytes (e.g., cover thumbnail) with a short timeout.
    pub async fn fetch_bytes(&self, url: &str) -> Option<Vec<u8>> {
        if !url.starts_with("https://") && !url.starts_with("http://") {
            return None;
        }
        let resp = self
            .client
            .get(url)
            .timeout(Duration::from_secs(6))
            .send()
            .await
            .ok()?;
        if !resp.status().is_success() {
            return None;
        }
        let bytes = resp.bytes().await.ok()?;
        if bytes.len() > 5 * 1024 * 1024 {
            return None;
        }
        Some(bytes.to_vec())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[test]
    fn reads_media_durations() {
        assert_eq!(media_duration(&json!({"duration": 180.5})), 180);
        assert_eq!(media_duration(&json!({"duration": "180"})), 180);
        assert_eq!(media_duration(&json!({"duration": 0, "duration_string": "1:02:03"})), 3723);
        for invalid in ["LIVE", "1:60", "bad:01:02", "4294967295:00", ""] {
            assert_eq!(parse_duration_label(invalid), 0);
        }
    }

    #[test]
    fn rejects_shell_injection_urls() {
        assert!(AoiMusicApi::guard_url("https://youtu.be/dQw4w9WgXcQ").is_ok());
        assert!(AoiMusicApi::guard_url("https://youtu.be/abc;rm -rf /").is_err());
        assert!(AoiMusicApi::guard_url("https://youtu.be/$(whoami)").is_err());
    }

    #[tokio::test]
    async fn link_endpoint_signs_stream_permalink() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1/link"))
            .and(header("x-api-key", "test_key_123"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "title": "Test Song",
                "duration": "03:21",
                "type": "audio",
                "stream_url": format!("{}/stream/abc123?convert=mp3", server.uri())
            })))
            .mount(&server)
            .await;

        let api = AoiMusicApi::new(server.uri(), Some("test_key_123".to_string()));
        let res = api.link("https://youtu.be/abc123", "audio", None).await.unwrap();
        assert_eq!(res.duration_secs, 201);
        assert_eq!(res.title.as_deref(), Some("Test Song"));
        // Key is appended only for same-host stream URLs (no key leakage
        // to third-party hosts returned by the API).
        assert_eq!(
            res.stream_url.as_deref(),
            Some(format!("{}/stream/abc123?convert=mp3&key=test_key_123", server.uri()).as_str())
        );
    }
}
