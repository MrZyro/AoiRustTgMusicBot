//! Native Rust client for the AoiMusic Media API (`https://host-repository.vercel.app`).
//!
//! 100% behavioral parity with `AoiMusic/core/media_api.py`:
//! - `GET /health`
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
    Transport(#[from] reqwest::Error),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LinkResponse {
    pub title: Option<String>,
    #[serde(rename = "type")]
    pub kind: Option<String>,
    pub stream_url: Option<String>,
}

#[derive(Debug, Clone)]
pub struct AoiMusicApi {
    base_url: String,
    api_key: Option<String>,
    client: Client,
}

impl AoiMusicApi {
    pub fn new(base_url: impl Into<String>, api_key: Option<String>) -> Self {
        let client = Client::builder()
            .timeout(Duration::from_secs(300))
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
        let mut req = self.client.request(method, &url).headers(self.build_headers());
        if let Some(q) = query {
            req = req.query(q);
        }
        if let Some(b) = body {
            req = req.json(&b);
        }
        let resp = req.send().await?;
        let status = resp.status();
        let payload: Option<Value> = resp.json().await.ok();
        if status.is_client_error() || status.is_server_error() {
            return Err(Self::parse_api_error(status, payload));
        }
        Ok(payload.unwrap_or_else(|| json!({})))
    }

    pub async fn health(&self) -> Result<Value, AoiMusicApiError> {
        self.json_request(reqwest::Method::GET, "/health", None, None).await
    }

    pub async fn check(&self) -> bool {
        if let Ok(data) = self.health().await {
            if data.get("ok").and_then(|v| v.as_bool()).unwrap_or(false) {
                return true;
            }
        }
        // www.aoinetwork.in Next.js host check (returns 200 on /)
        let root_url = format!("{}/", self.base_url);
        match self.client.get(&root_url).send().await {
            Ok(resp) if resp.status().is_success() => true,
            Ok(resp) => {
                warn!("AoiMusic API check returned HTTP {}", resp.status().as_u16());
                false
            }
            Err(e) => {
                warn!("AoiMusic API unreachable: {e}");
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
            if let Ok(res) = self.aoi_network_media(&vid, kind).await {
                return Ok(res);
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
        let mut res: LinkResponse = serde_json::from_value(val).unwrap_or(LinkResponse {
            title: None,
            kind: None,
            stream_url: None,
        });
        if let (Some(ref key), Some(ref mut su)) = (&self.api_key, &mut res.stream_url) {
            if su.contains("/stream/") && !su.contains("key=") {
                let sep = if su.contains('?') { '&' } else { '?' };
                su.push(sep);
                su.push_str("key=");
                su.push_str(key);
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

        if let Some(parent) = path.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        let mut file = tokio::fs::File::create(path).await?;
        let mut stream = resp.bytes_stream();
        let mut written = 0usize;
        while let Some(chunk) = stream.next().await {
            let bytes = chunk?;
            file.write_all(&bytes).await?;
            written += bytes.len();
        }
        file.flush().await?;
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
        let existing = Path::new(url);
        if existing.exists() && existing.is_file() {
            return Ok(existing.to_path_buf());
        }

        let mut req = self
            .client
            .get(url)
            .header(
                header::USER_AGENT,
                "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36",
            );
        if url.starts_with(&self.base_url) {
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

        if content_type.starts_with("text/html") || content_type.starts_with("application/json") {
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

        let tmp_path = dest_dir.join(format!("{safe_stem}.{ext}.part"));
        let mut file = tokio::fs::File::create(&tmp_path).await?;
        let mut stream = resp.bytes_stream();
        let mut written = 0usize;
        while let Some(chunk) = stream.next().await {
            let bytes = chunk?;
            file.write_all(&bytes).await?;
            written += bytes.len();
        }
        file.flush().await?;
        drop(file);

        if written < 1024 {
            let _ = tokio::fs::remove_file(&tmp_path).await;
            return Err(AoiMusicApiError::Api {
                status: 502,
                code: "EMPTY_MEDIA_STREAM".to_string(),
                message: format!("Downloaded stream was too small ({written} bytes)"),
                error_id: None,
                payload: None,
            });
        }

        tokio::fs::rename(&tmp_path, &out_path).await?;
        info!(
            "Downloaded stream ({written} bytes, content-type={content_type}) to {}",
            out_path.display()
        );
        Ok(out_path)
    }

    /// Fetch raw image bytes (e.g., cover thumbnail) with a short timeout.
    pub async fn fetch_bytes(&self, url: &str) -> Option<Vec<u8>> {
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
        resp.bytes().await.ok().map(|b| b.to_vec())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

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
                "type": "audio",
                "stream_url": "https://host-repository.vercel.app/stream/abc123?convert=mp3"
            })))
            .mount(&server)
            .await;

        let api = AoiMusicApi::new(server.uri(), Some("test_key_123".to_string()));
        let res = api.link("https://youtu.be/abc123", "audio", None).await.unwrap();
        assert_eq!(res.title.as_deref(), Some("Test Song"));
        assert_eq!(
            res.stream_url.as_deref(),
            Some("https://host-repository.vercel.app/stream/abc123?convert=mp3&key=test_key_123")
        );
    }
}
