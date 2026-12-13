//! Live Radio station catalog and direct stream URL resolver.

use crate::platforms::TrackMetadata;
use anyhow::{anyhow, Result};

pub const RADIO_STATIONS: &[(&str, &str, &str)] = &[
    ("lofi", "Lofi Girl 24/7 Radio", "https://play.streamafrica.net/lofiradio"),
    ("bollywood", "Bollywood Hits 24/7", "https://stream.zeno.fm/rqqps63h4k8uv"),
    ("hindi", "Radio Mirchi Hindi", "https://eu8.fastcast4u.com/proxy/clyedupq?mp=/1"),
    ("anime", "Anime Nexus Radio", "https://radio.animenexus.mx/live"),
    ("chill", "Chillhop Radio", "https://streams.fluxfm.de/Chillhop/mp3-320/streams.fluxfm.de/"),
    ("edm", "EDM Hits Radio", "https://streams.ilovemusic.de/iloveradio2.mp3"),
];

#[derive(Clone, Default)]
pub struct RadioPlatform;

impl RadioPlatform {
    pub fn new() -> Self {
        Self
    }

    pub fn is_station_or_stream(&self, input: &str) -> bool {
        let lower = input.trim().to_ascii_lowercase();
        lower.ends_with(".m3u8")
            || lower.ends_with(".mp3")
            || lower.ends_with(".aac")
            || RADIO_STATIONS.iter().any(|(k, _, _)| *k == lower)
    }

    pub fn resolve(&self, input: &str) -> Result<TrackMetadata> {
        let lower = input.trim().to_ascii_lowercase();
        if let Some((key, name, url)) = RADIO_STATIONS.iter().find(|(k, _, _)| *k == lower) {
            return Ok(TrackMetadata {
                id: format!("radio_{key}"),
                title: (*name).to_string(),
                duration_secs: 0,
                duration_label: "LIVE".into(),
                thumbnail: None,
                source_url: (*url).to_string(),
                stream_url: Some((*url).to_string()),
                platform: "radio",
            });
        }
        if input.starts_with("http://") || input.starts_with("https://") {
            return Ok(TrackMetadata {
                id: "live_stream".into(),
                title: "Live Audio Stream".into(),
                duration_secs: 0,
                duration_label: "LIVE".into(),
                thumbnail: None,
                source_url: input.to_string(),
                stream_url: Some(input.to_string()),
                platform: "radio",
            });
        }
        Err(anyhow!("unknown radio station: {input}"))
    }

    pub fn list_stations() -> &'static [(&'static str, &'static str, &'static str)] {
        RADIO_STATIONS
    }
}
