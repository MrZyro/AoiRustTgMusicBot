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
use crate::core::music::{QueueManager, QueuedTrack, StreamKind};
use crate::utils::i18n::I18n;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use tracing::{info, warn};

/// A missing media duration is distinct from zero elapsed playback time.
pub fn duration_label(seconds: u64) -> String {
    if seconds == 0 {
        "--:--".into()
    } else {
        crate::config::seconds_to_time(seconds)
    }
}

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
    /// Wired from main (`attach_i18n`). NOTE: the resolve path gets no
    /// chat_id/lang from its plugin callers, so user-visible platform
    /// errors resolve through the English keys for now; passing lang
    /// into `resolve_any` (plugin call sites) would localize them.
    i18n: Option<Arc<I18n>>,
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
            i18n: None,
        }
    }

    pub fn attach_i18n(&mut self, i18n: Arc<I18n>) {
        self.youtube.attach_i18n(Arc::clone(&i18n));
        self.i18n = Some(i18n);
    }

    fn tr(&self, key: &str, default: &str) -> String {
        match &self.i18n {
            Some(i18n) => {
                let v = i18n.get("en", key);
                if v == key {
                    default.to_string()
                } else {
                    v
                }
            }
            None => default.to_string(),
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
            return Err(anyhow::anyhow!(self.tr(
                "platform_unsupported_link",
                "unsupported link — send a YouTube/Spotify/JioSaavn/SoundCloud link or a song name",
            )));
        }
        self.youtube.search_and_resolve(q, video).await
    }

    /// Metadata-only song suggestions related to `seed_title`
    /// (current/queued/recent ids in `exclude_ids` are never suggested).
    pub async fn related_suggestions(
        &self,
        seed_title: &str,
        seed_id: Option<&str>,
        exclude_ids: &[String],
        exclude_titles: &[String],
        limit: usize,
    ) -> Vec<youtube::SearchCandidate> {
        self.youtube
            .related_candidates(seed_title, seed_id, exclude_ids, exclude_titles, limit, false)
            .await
    }

    /// Autoplay: find a related song that is NOT the seed/recent/queued
    /// tracks, resolve its stream, enqueue it and return it.
    /// Returns None when nothing usable is found — the caller then stops
    /// gracefully instead of replaying the same song.
    pub async fn autoplay_next(
        &self,
        queue: &QueueManager,
        chat_id: i64,
        seed: &QueuedTrack,
    ) -> Option<QueuedTrack> {
        let mut exclude_ids = queue.recent_ids(chat_id);
        exclude_ids.extend(queue.list(chat_id).into_iter().map(|t| t.id));
        exclude_ids.push(seed.id.clone());
        // Title history catches same-song variants (lyrics/re-upload)
        // of recently played and queued tracks, like the Python bot.
        let mut exclude_titles = queue.recent_titles(chat_id);
        exclude_titles.extend(queue.list(chat_id).into_iter().map(|t| t.title));

        let meta = match self
            .youtube
            .resolve_related(&seed.title, Some(&seed.id), &exclude_ids, &exclude_titles)
            .await
        {
            Ok(meta) => meta,
            Err(e) => {
                warn!("autoplay: no related song for chat {chat_id} after `{}`: {e}", seed.title);
                return None;
            }
        };
        let stream_url = meta.stream_url.clone().filter(|u| !u.is_empty())?;
        let track = QueuedTrack {
            id: meta.id.clone(),
            title: meta.title.clone(),
            duration_secs: meta.duration_secs,
            duration_label: meta.duration_label.clone(),
            stream_url,
            source_url: Some(meta.source_url.clone()),
            thumbnail: meta.thumbnail.clone(),
            kind: StreamKind::Audio,
            requested_by: self.tr("autoplay_requested_by", "Autoplay"),
            requested_by_id: 0,
            position_secs: 0,
        };
        match queue.enqueue(chat_id, track.clone(), false) {
            Ok(_) => {
                // Record the pick immediately (Python `_finalize`) so a
                // later autoplay/suggest round cannot repeat it.
                queue.record_recent_track(chat_id, &track);
                info!(
                    "autoplay: queued `{}` in chat {chat_id} after `{}`",
                    track.title, seed.title
                );
                Some(track)
            }
            Err(e) => {
                warn!("autoplay: enqueue failed in chat {chat_id}: {e}");
                None
            }
        }
    }
}
