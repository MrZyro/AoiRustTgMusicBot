//! SoundCloud URL validation and oEmbed/stream resolver.

use crate::platforms::TrackMetadata;
use anyhow::{anyhow, Result};
use reqwest::Client;
use serde_json::Value;

#[derive(Clone)]
pub struct SoundCloudPlatform {
    http: Client,
}

impl SoundCloudPlatform {
    pub fn new() -> Self {
        Self { http: Client::builder().timeout(std::time::Duration::from_secs(20)).connect_timeout(std::time::Duration::from_secs(10)).build().unwrap_or_else(|_| Client::new()) }
    }

    pub fn is_valid(&self, url: &str) -> bool {
        url.contains("soundcloud.com/") || url.contains("on.soundcloud.com/")
    }

    pub async fn resolve(&self, url: &str) -> Result<TrackMetadata> {
        let oembed_url = format!(
            "https://soundcloud.com/oembed?format=json&url={}",
            urlencoding::encode(url)
        );
        let val: Value = self
            .http
            .get(oembed_url)
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        let title = val["title"]
            .as_str()
            .filter(|t| !t.is_empty())
            .ok_or_else(|| anyhow!("SoundCloud track not found"))?
            .to_string();
        let thumb = val["thumbnail_url"].as_str().map(String::from);
        Ok(TrackMetadata {
            id: url.to_string(),
            title,
            duration_secs: 0,
            duration_label: super::duration_label(0),
            thumbnail: thumb,
            source_url: url.to_string(),
            // oEmbed gives no direct stream. Returning the webpage URL here
            // fed an HTML page to ffmpeg and killed playback; caller
            // resolves the title via YouTube instead.
            stream_url: None,
            platform: "soundcloud",
        })
    }
}
