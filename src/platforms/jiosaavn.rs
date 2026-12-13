//! Native JioSaavn API provider (`https://www.jiosaavn.com/api.php`).

use crate::config::seconds_to_time;
use crate::platforms::TrackMetadata;
use anyhow::{anyhow, Result};
use reqwest::Client;
use serde_json::Value;

#[derive(Clone)]
pub struct JioSaavnPlatform {
    http: Client,
}

impl JioSaavnPlatform {
    pub fn new() -> Self {
        Self {
            http: Client::new(),
        }
    }

    pub fn is_valid(&self, url: &str) -> bool {
        url.contains("jiosaavn.com/") || url.contains("saavn.com/")
    }

    pub async fn search(&self, query: &str) -> Result<Vec<TrackMetadata>> {
        let resp: Value = self
            .http
            .get("https://www.jiosaavn.com/api.php")
            .query(&[
                ("__call", "search.getResults"),
                ("_format", "json"),
                ("_marker", "0"),
                ("cc", "in"),
                ("q", query),
                ("n", "5"),
            ])
            .send()
            .await?
            .json()
            .await?;

        let mut out = Vec::new();
        if let Some(arr) = resp.get("results").and_then(|v| v.as_array()) {
            for item in arr {
                let id = item["id"].as_str().unwrap_or("saavn").to_string();
                let title = item["song"]
                    .as_str()
                    .or_else(|| item["title"].as_str())
                    .unwrap_or("Unknown")
                    .to_string();
                let dur = item["duration"]
                    .as_str()
                    .and_then(|s| s.parse::<u64>().ok())
                    .unwrap_or(0);
                let url = item["perma_url"].as_str().unwrap_or("").to_string();
                let thumb = item["image"].as_str().map(|s| s.replace("150x150", "500x500"));
                let stream = item["media_preview_url"]
                    .as_str()
                    .map(|s| s.replace("preview.saavncdn.com", "aac.saavncdn.com").replace("_96_p.mp4", "_320.mp4"));
                out.push(TrackMetadata {
                    id,
                    title,
                    duration_secs: dur,
                    duration_label: seconds_to_time(dur),
                    thumbnail: thumb,
                    source_url: url,
                    stream_url: stream,
                    platform: "jiosaavn",
                });
            }
        }
        Ok(out)
    }

    pub async fn resolve_url(&self, url: &str) -> Result<TrackMetadata> {
        let token = url
            .trim_end_matches('/')
            .rsplit('/')
            .next()
            .ok_or_else(|| anyhow!("invalid JioSaavn URL"))?;
        let resp: Value = self
            .http
            .get("https://www.jiosaavn.com/api.php")
            .query(&[
                ("__call", "webapi.get"),
                ("token", token),
                ("type", "song"),
                ("_format", "json"),
            ])
            .send()
            .await?
            .json()
            .await?;

        let song = resp
            .get("songs")
            .and_then(|v| v.as_array())
            .and_then(|a| a.first())
            .ok_or_else(|| anyhow!("JioSaavn song not found"))?;
        let id = song["id"].as_str().unwrap_or(token).to_string();
        let title = song["song"].as_str().unwrap_or("JioSaavn Track").to_string();
        let dur = song["duration"]
            .as_str()
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(0);
        let stream = song["media_preview_url"]
            .as_str()
            .map(|s| s.replace("preview.saavncdn.com", "aac.saavncdn.com").replace("_96_p.mp4", "_320.mp4"));
        Ok(TrackMetadata {
            id,
            title,
            duration_secs: dur,
            duration_label: seconds_to_time(dur),
            thumbnail: song["image"].as_str().map(String::from),
            source_url: url.to_string(),
            stream_url: stream,
            platform: "jiosaavn",
        })
    }
}
