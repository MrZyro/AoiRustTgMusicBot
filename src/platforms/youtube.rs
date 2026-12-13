//! YouTube provider: Pure-Rust YouTube search + Aoi Network Music API (`/api/audio/{id}` & `/api/video/{id}`)
//! + legacy `/v1/link` + oEmbed metadata + optional standalone `yt-dlp` fallback (zero Python runtime required).

use crate::config::seconds_to_time;
use crate::core::media_api::AoiMusicApi;
use crate::platforms::TrackMetadata;
use anyhow::{anyhow, Result};
use regex::Regex;
use reqwest::Client;
use serde_json::Value;
use std::process::Stdio;
use tokio::process::Command;
use tracing::warn;

#[derive(Clone)]
pub struct YouTubePlatform {
    api: AoiMusicApi,
    http: Client,
    proxy_url: Option<String>,
    yt_cookies: Option<String>,
}

impl YouTubePlatform {
    pub fn new(api: AoiMusicApi, proxy_url: Option<String>, yt_cookies: Option<String>) -> Self {
        let http = Client::builder()
            .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36")
            .build()
            .unwrap_or_else(|_| Client::new());
        Self {
            api,
            http,
            proxy_url,
            yt_cookies,
        }
    }

    pub fn is_valid(&self, url: &str) -> bool {
        let re = Regex::new(r"(?i)(youtube\.com|youtu\.be|music\.youtube\.com)").unwrap();
        re.is_match(url)
    }

    pub fn extract_video_id(input: &str) -> Option<String> {
        let re = Regex::new(
            r"(?:youtube\.com/(?:watch\?v=|shorts/|embed/|live/)|youtu\.be/)([A-Za-z0-9_-]{11})",
        )
        .unwrap();
        re.captures(input)
            .and_then(|c| c.get(1))
            .map(|m| m.as_str().to_string())
    }

    pub fn extract_playlist_id(input: &str) -> Option<String> {
        let re = Regex::new(r"[?&]list=([A-Za-z0-9_-]+)").unwrap();
        re.captures(input)
            .and_then(|c| c.get(1))
            .map(|m| m.as_str().to_string())
    }

    fn parse_duration_label(label: &str) -> u64 {
        let parts: Vec<u64> = label
            .trim()
            .split(':')
            .filter_map(|p| p.parse::<u64>().ok())
            .collect();
        match parts.as_slice() {
            [m, s] => m * 60 + s,
            [h, m, s] => h * 3600 + m * 60 + s,
            _ => 0,
        }
    }

    /// Pure-Rust YouTube search via `youtube.com/results?search_query=...` (`ytInitialData` JSON).
    pub async fn search_youtube_native(&self, query: &str) -> Result<(String, String, u64)> {
        let url = format!(
            "https://www.youtube.com/results?search_query={}&hl=en",
            urlencoding::encode(query)
        );
        let html = self
            .http
            .get(&url)
            .header("Accept-Language", "en-US,en;q=0.9")
            .send()
            .await?
            .text()
            .await?;

        // Extract `var ytInitialData = {...};`
        let marker = "var ytInitialData = ";
        let json_str = if let Some(start) = html.find(marker) {
            let rest = &html[start + marker.len()..];
            let end = rest.find(";</script>").ok_or_else(|| anyhow!("missing ytInitialData end"))?;
            &rest[..end]
        } else {
            // Fallback regex for first videoRenderer videoId
            let re = Regex::new(r#""videoRenderer":\{"videoId":"([A-Za-z0-9_-]{11})""#).unwrap();
            let vid = re
                .captures(&html)
                .and_then(|c| c.get(1))
                .map(|m| m.as_str().to_string())
                .ok_or_else(|| anyhow!("no YouTube search results found"))?;
            let title = self
                .fetch_oembed_title(&format!("https://www.youtube.com/watch?v={vid}"))
                .await
                .unwrap_or_else(|_| query.to_string());
            return Ok((vid, title, 0));
        };

        let data: Value = serde_json::from_str(json_str)?;
        if let Some(found) = find_first_video_renderer(&data) {
            return Ok(found);
        }

        Err(anyhow!("no videoRenderer found in YouTube search results"))
    }

    pub async fn search_and_resolve(&self, query_or_url: &str, video: bool) -> Result<TrackMetadata> {
        let kind = if video { "video" } else { "audio" };

        // 1. If URL with known video ID, resolve directly via Aoi Music API (`/api/{audio|video}/{id}`)
        if let Some(vid) = Self::extract_video_id(query_or_url) {
            return self.resolve_by_video_id(&vid, video, None, 0).await;
        }

        // 2. Native Pure-Rust YouTube Search -> resolve videoId via Aoi Music API
        match self.search_youtube_native(query_or_url).await {
            Ok((vid, title, dur)) => {
                return self.resolve_by_video_id(&vid, video, Some(title), dur).await;
            }
            Err(e) => {
                warn!("Native YouTube search failed for `{query_or_url}`: {e}");
            }
        }

        // 3. Legacy Aoi Music API `/v1/search` fallback
        if let Ok(search_res) = self.api.search(query_or_url, 5).await {
            let first = search_res
                .get("results")
                .or_else(|| search_res.get("items"))
                .and_then(|v| v.as_array())
                .and_then(|arr| arr.first());

            if let Some(item) = first {
                let vid = item
                    .get("id")
                    .or_else(|| item.get("video_id"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("unknown")
                    .to_string();
                let title = item
                    .get("title")
                    .and_then(|v| v.as_str())
                    .unwrap_or(query_or_url)
                    .to_string();
                let dur = item.get("duration").and_then(|v| v.as_u64()).unwrap_or(0);
                let url = item
                    .get("url")
                    .and_then(|v| v.as_str())
                    .map(String::from)
                    .unwrap_or_else(|| format!("https://www.youtube.com/watch?v={vid}"));
                let stream_url = self.api.stream_url(&url, kind, None).await.ok().flatten();
                return Ok(TrackMetadata {
                    id: vid.clone(),
                    title,
                    duration_secs: dur,
                    duration_label: seconds_to_time(dur),
                    thumbnail: Some(format!("https://i.ytimg.com/vi/{vid}/hq720.jpg")),
                    source_url: url,
                    stream_url,
                    platform: "youtube",
                });
            }
        }

        // 4. Optional standalone yt-dlp binary fallback
        self.yt_dlp_fallback(&format!("ytsearch1:{query_or_url}"), video)
            .await
    }

    async fn resolve_by_video_id(
        &self,
        vid: &str,
        video: bool,
        known_title: Option<String>,
        known_dur: u64,
    ) -> Result<TrackMetadata> {
        let kind = if video { "video" } else { "audio" };
        let canonical = format!("https://www.youtube.com/watch?v={vid}");

        // Primary: www.aoinetwork.in `/api/{audio|video}/{vid}?key=...` (via `api.link`)
        match self
            .api
            .link(&canonical, kind, if video { Some(720) } else { None })
            .await
        {
            Ok(link) if link.stream_url.is_some() => {
                let title = link
                    .title
                    .filter(|t| !t.is_empty() && t != vid)
                    .or(known_title)
                    .unwrap_or_else(|| format!("YouTube Track {vid}"));
                return Ok(TrackMetadata {
                    id: vid.to_string(),
                    title,
                    duration_secs: known_dur,
                    duration_label: seconds_to_time(known_dur),
                    thumbnail: Some(format!("https://i.ytimg.com/vi/{vid}/hq720.jpg")),
                    source_url: canonical,
                    stream_url: link.stream_url,
                    platform: "youtube",
                });
            }
            Ok(_) => {
                warn!("AoiMusic API returned no stream URL for {vid}");
            }
            Err(e) => {
                warn!("AoiMusic API failed for {vid}: {e}");
            }
        }

        // Secondary: standalone yt-dlp binary if installed
        if let Ok(meta) = self.yt_dlp_fallback(&canonical, video).await {
            return Ok(meta);
        }

        // Metadata-only fallback via oEmbed so queue/UI still works cleanly
        let title = match known_title {
            Some(t) if !t.is_empty() => t,
            _ => self.fetch_oembed_title(&canonical).await.unwrap_or_else(|_| vid.to_string()),
        };

        Ok(TrackMetadata {
            id: vid.to_string(),
            title,
            duration_secs: known_dur,
            duration_label: seconds_to_time(known_dur),
            thumbnail: Some(format!("https://i.ytimg.com/vi/{vid}/hq720.jpg")),
            source_url: canonical,
            stream_url: None,
            platform: "youtube",
        })
    }

    async fn fetch_oembed_title(&self, url: &str) -> Result<String> {
        let oembed = format!(
            "https://www.youtube.com/oembed?url={}&format=json",
            urlencoding::encode(url)
        );
        let val: Value = self.http.get(oembed).send().await?.json().await?;
        val.get("title")
            .and_then(|v| v.as_str())
            .map(String::from)
            .ok_or_else(|| anyhow!("no title in oembed"))
    }

    /// Optional fallback invoking standalone native `yt-dlp` binary if available on PATH.
    async fn yt_dlp_fallback(&self, target: &str, video: bool) -> Result<TrackMetadata> {
        let fmt = if video {
            "best[height<=720]/best"
        } else {
            "bestaudio/best"
        };
        let mut cmd = Command::new("yt-dlp");
        cmd.args(["--no-playlist", "-f", fmt, "--dump-single-json", "--no-warnings"]);
        if let Some(ref proxy) = self.proxy_url {
            cmd.args(["--proxy", proxy]);
        }
        if let Some(ref cookies) = self.yt_cookies {
            if std::path::Path::new(cookies).exists() {
                cmd.args(["--cookies", cookies]);
            }
        }
        cmd.arg(target)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        let out = cmd.output().await.map_err(|e| {
            warn!("yt-dlp fallback unavailable: {e}");
            anyhow!("YouTube resolution failed via Aoi Music API and yt-dlp binary is not installed")
        })?;
        if !out.status.success() {
            return Err(anyhow!(
                "yt-dlp failed: {}",
                String::from_utf8_lossy(&out.stderr)
            ));
        }
        let v: Value = serde_json::from_slice(&out.stdout)?;
        let entry = v
            .get("entries")
            .and_then(|e| e.as_array())
            .and_then(|a| a.first())
            .unwrap_or(&v);
        let id = entry["id"].as_str().unwrap_or("yt").to_string();
        let title = entry["title"].as_str().unwrap_or("Unknown").to_string();
        let dur = entry["duration"].as_u64().unwrap_or(0);
        let stream_url = entry["url"].as_str().map(String::from);
        let source_url = entry["webpage_url"]
            .as_str()
            .map(String::from)
            .unwrap_or_else(|| format!("https://www.youtube.com/watch?v={id}"));

        Ok(TrackMetadata {
            id: id.clone(),
            title,
            duration_secs: dur,
            duration_label: seconds_to_time(dur),
            thumbnail: Some(format!("https://i.ytimg.com/vi/{id}/hq720.jpg")),
            source_url,
            stream_url,
            platform: "youtube",
        })
    }
}

fn find_first_video_renderer(val: &Value) -> Option<(String, String, u64)> {
    match val {
        Value::Object(map) => {
            if let Some(vr) = map.get("videoRenderer").and_then(|v| v.as_object()) {
                let vid = vr.get("videoId").and_then(|v| v.as_str())?.to_string();
                let title = vr
                    .get("title")
                    .and_then(|t| t.get("runs"))
                    .and_then(|r| r.as_array())
                    .and_then(|arr| arr.first())
                    .and_then(|first| first.get("text"))
                    .and_then(|t| t.as_str())
                    .unwrap_or("YouTube Track")
                    .to_string();
                let dur_label = vr
                    .get("lengthText")
                    .and_then(|l| l.get("simpleText"))
                    .and_then(|s| s.as_str())
                    .unwrap_or("0:00");
                let dur = YouTubePlatform::parse_duration_label(dur_label);
                return Some((vid, title, dur));
            }
            for v in map.values() {
                if let Some(found) = find_first_video_renderer(v) {
                    return Some(found);
                }
            }
            None
        }
        Value::Array(arr) => {
            for v in arr {
                if let Some(found) = find_first_video_renderer(v) {
                    return Some(found);
                }
            }
            None
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_youtube_video_and_playlist_ids() {
        assert_eq!(
            YouTubePlatform::extract_video_id("https://youtu.be/dQw4w9WgXcQ?t=42").as_deref(),
            Some("dQw4w9WgXcQ")
        );
        assert_eq!(
            YouTubePlatform::extract_video_id("https://www.youtube.com/watch?v=dQw4w9WgXcQ&list=PL123").as_deref(),
            Some("dQw4w9WgXcQ")
        );
        assert_eq!(
            YouTubePlatform::extract_playlist_id("https://www.youtube.com/playlist?list=PL999XYZ").as_deref(),
            Some("PL999XYZ")
        );
    }

    #[test]
    fn parses_yt_initial_data_video_renderer() {
        let sample = serde_json::json!({
            "contents": {
                "twoColumnSearchResultsRenderer": {
                    "primaryContents": {
                        "sectionListRenderer": {
                            "contents": [{
                                "itemSectionRenderer": {
                                    "contents": [{
                                        "videoRenderer": {
                                            "videoId": "dQw4w9WgXcQ",
                                            "title": { "runs": [{ "text": "Haye Mera Dil" }] },
                                            "lengthText": { "simpleText": "3:45" }
                                        }
                                    }]
                                }
                            }]
                        }
                    }
                }
            }
        });
        let found = find_first_video_renderer(&sample).unwrap();
        assert_eq!(found.0, "dQw4w9WgXcQ");
        assert_eq!(found.1, "Haye Mera Dil");
        assert_eq!(found.2, 225);
    }
}
