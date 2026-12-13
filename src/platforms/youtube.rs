//! YouTube provider: Aoi Music API primary path + oEmbed metadata + cookies/proxy/PO-token
//! support + optional standalone external `yt-dlp` binary fallback (zero Python runtime required).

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
        Self {
            api,
            http: Client::new(),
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

    pub async fn search_and_resolve(&self, query_or_url: &str, video: bool) -> Result<TrackMetadata> {
        let kind = if video { "video" } else { "audio" };

        // 1. If URL with known video ID, resolve directly via Aoi Music API
        if let Some(vid) = Self::extract_video_id(query_or_url) {
            let canonical = format!("https://www.youtube.com/watch?v={vid}");
            if let Ok(link) = self.api.link(&canonical, kind, if video { Some(720) } else { None }).await {
                if let Some(su) = link.stream_url {
                    let title = link.title.unwrap_or_else(|| format!("YouTube Track {vid}"));
                    return Ok(TrackMetadata {
                        id: vid.clone(),
                        title,
                        duration_secs: 0,
                        duration_label: "00:00".into(),
                        thumbnail: Some(format!("https://i.ytimg.com/vi/{vid}/hq720.jpg")),
                        source_url: canonical,
                        stream_url: Some(su),
                        platform: "youtube",
                    });
                }
            }
            // Fallback to standalone yt-dlp binary if present
            if let Ok(meta) = self.yt_dlp_fallback(&canonical, video).await {
                return Ok(meta);
            }
            // Fallback to oEmbed metadata
            let title = self.fetch_oembed_title(&canonical).await.unwrap_or(vid.clone());
            return Ok(TrackMetadata {
                id: vid.clone(),
                title,
                duration_secs: 0,
                duration_label: "00:00".into(),
                thumbnail: Some(format!("https://i.ytimg.com/vi/{vid}/hq720.jpg")),
                source_url: canonical,
                stream_url: None,
                platform: "youtube",
            });
        }

        // 2. Text search via Aoi Music API `/v1/search`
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
                let dur = item
                    .get("duration")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0);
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

        // 3. Optional standalone yt-dlp binary fallback
        self.yt_dlp_fallback(&format!("ytsearch1:{query_or_url}"), video)
            .await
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
}
