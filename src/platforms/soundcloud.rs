//! SoundCloud URL validation and oEmbed/stream resolver.

use crate::platforms::TrackMetadata;
use anyhow::Result;
use reqwest::Client;
use serde_json::Value;

#[derive(Clone)]
pub struct SoundCloudPlatform {
    http: Client,
}

impl SoundCloudPlatform {
    pub fn new() -> Self {
        Self { http: Client::new() }
    }

    pub fn is_valid(&self, url: &str) -> bool {
        url.contains("soundcloud.com/") || url.contains("on.soundcloud.com/")
    }

    pub async fn resolve(&self, url: &str) -> Result<TrackMetadata> {
        let oembed_url = format!(
            "https://soundcloud.com/oembed?format=json&url={}",
            urlencoding::encode(url)
        );
        let val: Value = self.http.get(oembed_url).send().await?.json().await?;
        let title = val["title"].as_str().unwrap_or("SoundCloud Track").to_string();
        let thumb = val["thumbnail_url"].as_str().map(String::from);
        Ok(TrackMetadata {
            id: url.to_string(),
            title,
            duration_secs: 0,
            duration_label: "00:00".into(),
            thumbnail: thumb,
            source_url: url.to_string(),
            stream_url: Some(url.to_string()),
            platform: "soundcloud",
        })
    }
}
