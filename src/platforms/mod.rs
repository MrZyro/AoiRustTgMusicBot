pub mod apple;
pub mod carbon;
pub mod jiosaavn;
pub mod radio;
pub mod resso;
pub mod soundcloud;
pub mod spotify;
pub mod telegram;
pub mod youtube;

use crate::core::media_api::AoiMusicApi;
use anyhow::Result;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrackMetadata {
    pub id: String,
    pub title: String,
    pub duration_secs: u64,
    pub duration_label: String,
    pub thumbnail: Option<String>,
    pub source_url: String,
    pub stream_url: Option<String>,
    pub platform: &'static str,
}

#[derive(Clone)]
pub struct Platforms {
    pub youtube: youtube::YouTubePlatform,
    pub spotify: spotify::SpotifyPlatform,
    pub apple: apple::ApplePlatform,
    pub soundcloud: soundcloud::SoundCloudPlatform,
    pub jiosaavn: jiosaavn::JioSaavnPlatform,
    pub resso: resso::RessoPlatform,
    pub telegram: telegram::TelegramPlatform,
    pub carbon: carbon::CarbonPlatform,
    pub radio: radio::RadioPlatform,
}

impl Platforms {
    pub fn new(
        media_api: AoiMusicApi,
        spotify_id: Option<String>,
        spotify_secret: Option<String>,
        proxy_url: Option<String>,
        yt_cookies: Option<String>,
        tg_audio_limit: u64,
        tg_video_limit: u64,
    ) -> Self {
        Self {
            youtube: youtube::YouTubePlatform::new(media_api, proxy_url, yt_cookies),
            spotify: spotify::SpotifyPlatform::new(spotify_id, spotify_secret),
            apple: apple::ApplePlatform::new(),
            soundcloud: soundcloud::SoundCloudPlatform::new(),
            jiosaavn: jiosaavn::JioSaavnPlatform::new(),
            resso: resso::RessoPlatform::new(),
            telegram: telegram::TelegramPlatform::new(tg_audio_limit, tg_video_limit),
            carbon: carbon::CarbonPlatform::new(),
            radio: radio::RadioPlatform::new(),
        }
    }

    /// Resolve any URL or search query across all supported platforms.
    pub async fn resolve_any(&self, input: &str, video: bool) -> Result<TrackMetadata> {
        let q = input.trim();
        if self.jiosaavn.is_valid(q) {
            return self.jiosaavn.resolve_url(q).await;
        }
        if self.spotify.is_valid(q) {
            let query = self.spotify.extract_search_query(q).await?;
            return self.youtube.search_and_resolve(&query, video).await;
        }
        if self.apple.is_valid(q) {
            let query = self.apple.extract_search_query(q).await?;
            return self.youtube.search_and_resolve(&query, video).await;
        }
        if self.resso.is_valid(q) {
            let query = self.resso.extract_search_query(q).await?;
            return self.youtube.search_and_resolve(&query, video).await;
        }
        if self.soundcloud.is_valid(q) {
            let meta = self.soundcloud.resolve(q).await?;
            return self.youtube.search_and_resolve(&meta.title, video).await;
        }
        if self.radio.is_station_or_stream(q) {
            return self.radio.resolve(q);
        }
        if (q.starts_with("http://") || q.starts_with("https://"))
            && !self.youtube.is_valid(q)
        {
            return Err(anyhow::anyhow!(
                "unsupported link — send a YouTube/Spotify/JioSaavn/SoundCloud link or a song name"
            ));
        }
        self.youtube.search_and_resolve(q, video).await
    }
}
