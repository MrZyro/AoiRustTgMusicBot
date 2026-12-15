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

/// One metadata-only search result (no stream resolved yet).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchCandidate {
    pub id: String,
    pub title: String,
    pub duration_secs: u64,
}

/// Strip the junk YouTube titles carry ("| Instagram Viral Song",
/// "Trending Songs 2026", "(Official Video)", ...) down to the song name,
/// so related-song searches match other songs instead of only this video.
pub fn clean_song_title(title: &str) -> String {
    // Drop bracketed segments: [HD], (Official Video), {Lyrics}, ...
    let bracket_re = Regex::new(r"[\[\({][^\]\)}]*[\]\)}]").unwrap();
    let no_brackets = bracket_re.replace_all(title, " ");

    // Keep the first `|` segment with real text — later segments are
    // almost always promo junk ("Instagram Viral Song | Trending 2026").
    let mut base = no_brackets
        .split('|')
        .map(str::trim)
        .find(|s| s.chars().filter(|c| c.is_alphanumeric()).count() >= 3)
        .unwrap_or("")
        .to_string();
    if base.is_empty() {
        base = no_brackets.trim().to_string();
    }

    const JUNK_PHRASES: &[&str] = &[
        "instagram viral song",
        "viral song",
        "trending songs",
        "trending song",
        "official music video",
        "official video",
        "official audio",
        "official song",
        "full video song",
        "full song",
        "video song",
        "audio song",
        "lyrical video",
        "lyrical song",
        "lyrics video",
        "new punjabi song",
        "new hindi song",
        "new song",
        "latest song",
        "punjabi song",
        "hindi song",
        "haryanvi song",
        "bhojpuri song",
        "official",
        "lyrical",
        "lyrics",
        "full hd",
        "4k",
        "hd",
    ];
    let mut lower = base.to_lowercase();
    for phrase in JUNK_PHRASES {
        if let Some(pos) = lower.find(phrase) {
            base.replace_range(pos..pos + phrase.len(), " ");
            lower = base.to_lowercase();
        }
    }

    // Drop a trailing year left behind by e.g. "Trending Songs 2026".
    let year_re = Regex::new(r"\b(19|20)\d{2}\b").unwrap();
    let cleaned = year_re.replace_all(&base, " ");
    let cleaned = cleaned
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .trim_matches(|c: char| matches!(c, '-' | '–' | '—' | ':' | ',' | ' '))
        .to_string();

    if cleaned.chars().filter(|c| c.is_alphanumeric()).count() >= 3 {
        cleaned
    } else {
        title.trim().to_string()
    }
}

/// Comparison key for "is this the same song?" checks.
fn title_key(title: &str) -> String {
    clean_song_title(title)
        .to_lowercase()
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { ' ' })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Search queries to find songs related to `seed_title`, best first.
pub fn related_queries(seed_title: &str) -> Vec<String> {
    let cleaned = clean_song_title(seed_title);
    let mut queries = vec![format!("{cleaned} song"), format!("{cleaned} similar songs")];
    // "Artist - Song" / "Song - Artist": also search the shorter side
    // (usually the artist) for more of their songs.
    if let Some((left, right)) = cleaned.split_once(" - ") {
        let (left, right) = (left.trim(), right.trim());
        if !left.is_empty() && !right.is_empty() {
            let artistish = if left.split_whitespace().count() <= right.split_whitespace().count() {
                left
            } else {
                right
            };
            queries.push(format!("{artistish} songs"));
        }
    } else {
        // No separator: the first two words are often the hook/artist.
        let head: Vec<&str> = cleaned.split_whitespace().take(2).collect();
        if head.len() == 2 {
            queries.push(format!("{} songs", head.join(" ")));
        }
    }
    let mut seen = std::collections::HashSet::new();
    queries.retain(|q| !q.trim().is_empty() && seen.insert(q.to_lowercase()));
    queries
}

/// Keep only usable related-song candidates: no duplicates, not the seed
/// song itself (same id OR same cleaned title — re-uploads included),
/// not excluded/recent ids, and a sane single-song duration
/// (skips shorts, live streams with unknown length, and hour-long mixes).
pub fn filter_related_candidates(
    candidates: Vec<SearchCandidate>,
    seed_title: &str,
    exclude_ids: &[String],
    limit: usize,
) -> Vec<SearchCandidate> {
    let seed_key = title_key(seed_title);
    // Full (uncleaned) seed title, to also catch re-uploads titled with a
    // later `|` segment of the seed, e.g. seed "Rani Teri | Alade Teri…"
    // vs a re-upload simply titled "Alade Teri…".
    let seed_full_key = seed_title
        .to_lowercase()
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { ' ' })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let mut seen_ids = std::collections::HashSet::new();
    let mut seen_titles = std::collections::HashSet::new();
    let mut out = Vec::new();
    for cand in candidates {
        if out.len() >= limit {
            break;
        }
        if cand.id.is_empty()
            || exclude_ids.iter().any(|id| id == &cand.id)
            || !seen_ids.insert(cand.id.clone())
        {
            continue;
        }
        if !(45..=1200).contains(&cand.duration_secs) {
            continue;
        }
        let key = title_key(&cand.title);
        if key.is_empty()
            || key == seed_key
            || (seed_key.split_whitespace().count() >= 2 && key.contains(&seed_key))
            || (key.split_whitespace().count() >= 2 && seed_full_key.contains(&key))
            || !seen_titles.insert(key.clone())
        {
            continue;
        }
        if ["jukebox", "nonstop", "non stop", "mashup", "compilation", "full album"]
            .iter()
            .any(|junk| key.contains(junk))
        {
            continue;
        }
        out.push(cand);
    }
    out
}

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
            .unwrap_or_else(|_| Client::builder().timeout(std::time::Duration::from_secs(20)).connect_timeout(std::time::Duration::from_secs(10)).build().unwrap_or_else(|_| Client::new()));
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
        // watch?v= anywhere in the query (list=...&v=ID also works)
        let re = Regex::new(
            r"(?:youtube\.com/(?:watch\?[^#]*\bv=|shorts/|embed/|live/|v/)|youtu\.be/)([A-Za-z0-9_-]{11})",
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
    /// Returns up to `limit` metadata-only results in search order.
    pub async fn search_youtube_native_multi(
        &self,
        query: &str,
        limit: usize,
    ) -> Result<Vec<SearchCandidate>> {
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
            .error_for_status()?
            .text()
            .await?;

        // Extract `var ytInitialData = {...};`
        let marker = "var ytInitialData = ";
        if let Some(start) = html.find(marker) {
            let rest = &html[start + marker.len()..];
            if let Some(end) = rest.find(";</script>") {
                if let Ok(data) = serde_json::from_str::<Value>(&rest[..end]) {
                    let mut found = Vec::new();
                    collect_video_renderers(&data, &mut found);
                    if !found.is_empty() {
                        found.truncate(limit.max(1));
                        return Ok(found);
                    }
                }
            }
        }

        // Fallback: scrape videoRenderer ids straight from the HTML and
        // fetch titles via oEmbed (duration unknown -> 0).
        let re = Regex::new(r#""videoRenderer":\{"videoId":"([A-Za-z0-9_-]{11})""#).unwrap();
        let mut ids: Vec<String> = Vec::new();
        for cap in re.captures_iter(&html) {
            if let Some(m) = cap.get(1) {
                let vid = m.as_str().to_string();
                if !ids.contains(&vid) {
                    ids.push(vid);
                }
            }
            if ids.len() >= limit.max(1) {
                break;
            }
        }
        if ids.is_empty() {
            return Err(anyhow!("no YouTube search results found"));
        }
        let mut out = Vec::new();
        for vid in ids {
            let title = self
                .fetch_oembed_title(&format!("https://www.youtube.com/watch?v={vid}"))
                .await
                .unwrap_or_else(|_| query.to_string());
            out.push(SearchCandidate {
                id: vid,
                title,
                duration_secs: 0,
            });
        }
        Ok(out)
    }

    /// First-result-only search (normal /play path).
    pub async fn search_youtube_native(&self, query: &str) -> Result<(String, String, u64)> {
        let first = self
            .search_youtube_native_multi(query, 1)
            .await?
            .into_iter()
            .next()
            .ok_or_else(|| anyhow!("no videoRenderer found in YouTube search results"))?;
        Ok((first.id, first.title, first.duration_secs))
    }

    /// Metadata-only related-song candidates for autoplay/suggestions.
    /// Tries cleaned-title queries in order (plus the media-API search as
    /// a fallback) until `limit` usable, non-excluded songs are found.
    pub async fn related_candidates(
        &self,
        seed_title: &str,
        exclude_ids: &[String],
        limit: usize,
    ) -> Vec<SearchCandidate> {
        let mut all: Vec<SearchCandidate> = Vec::new();
        for query in related_queries(seed_title) {
            match self.search_youtube_native_multi(&query, 20).await {
                Ok(mut found) => all.append(&mut found),
                Err(e) => warn!("related search `{query}` failed: {e}"),
            }
            let filtered =
                filter_related_candidates(all.clone(), seed_title, exclude_ids, limit);
            if filtered.len() >= limit {
                return filtered;
            }
        }

        // Media-API search fallback (native HTML search may be blocked).
        if let Ok(search_res) = self.api.search(&clean_song_title(seed_title), 10).await {
            let items = search_res
                .get("results")
                .or_else(|| search_res.get("items"))
                .and_then(|v| v.as_array());
            if let Some(items) = items {
                for item in items {
                    let id = item
                        .get("id")
                        .or_else(|| item.get("video_id"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    let title = item
                        .get("title")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    let duration_secs = item
                        .get("duration")
                        .and_then(|v| {
                            v.as_u64()
                                .or_else(|| v.as_str().map(Self::parse_duration_label))
                        })
                        .unwrap_or(0);
                    if !id.is_empty() && !title.is_empty() {
                        all.push(SearchCandidate {
                            id,
                            title,
                            duration_secs,
                        });
                    }
                }
            }
        }
        filter_related_candidates(all, seed_title, exclude_ids, limit)
    }

    /// Resolve the first related candidate whose stream actually works.
    /// Never returns the seed/excluded song; errors when nothing usable
    /// is found so autoplay can stop instead of repeating the same track.
    pub async fn resolve_related(
        &self,
        seed_title: &str,
        exclude_ids: &[String],
    ) -> Result<TrackMetadata> {
        let candidates = self.related_candidates(seed_title, exclude_ids, 8).await;
        if candidates.is_empty() {
            return Err(anyhow!(
                "no related songs found for `{}`",
                clean_song_title(seed_title)
            ));
        }
        let mut last_err = String::new();
        for cand in candidates {
            match self
                .resolve_by_video_id(&cand.id, false, Some(cand.title.clone()), cand.duration_secs)
                .await
            {
                Ok(meta)
                    if meta
                        .stream_url
                        .as_deref()
                        .map(|u| !u.is_empty())
                        .unwrap_or(false)
                        && !exclude_ids.iter().any(|id| id == &meta.id) =>
                {
                    return Ok(meta);
                }
                Ok(_) => last_err = format!("no stream for {}", cand.id),
                Err(e) => {
                    warn!("autoplay candidate {} failed: {e}", cand.id);
                    last_err = e.to_string();
                }
            }
        }
        Err(anyhow!("no playable related song found: {last_err}"))
    }

    pub async fn search_and_resolve(&self, query_or_url: &str, video: bool) -> Result<TrackMetadata> {
        let kind = if video { "video" } else { "audio" };

        if query_or_url.contains("youtube.com/playlist") {
            return Err(anyhow!("YouTube playlist links are not supported yet — send a single video link or song name"));
        }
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
                if vid == "unknown" || stream_url.as_deref().map(|u| u.is_empty()).unwrap_or(true) {
                    warn!("AoiMusic /v1/search gave no playable stream for `{query_or_url}`");
                } else {
                return Ok(TrackMetadata {
                    id: vid.clone(),
                    title,
                    duration_secs: dur,
                    duration_label: seconds_to_time(dur),
                    thumbnail: Some(format!("https://i.ytimg.com/vi/{vid}/hqdefault.jpg")),
                    source_url: url,
                    stream_url,
                    platform: "youtube",
                });
                }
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
        let mut api_err = String::from("no stream URL returned");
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
                    thumbnail: Some(format!("https://i.ytimg.com/vi/{vid}/hqdefault.jpg")),
                    source_url: canonical,
                    stream_url: link.stream_url,
                    platform: "youtube",
                });
            }
            Ok(_) => {
                warn!("AoiMusic API returned no stream URL for {vid}");
            }
            Err(e) => {
                api_err = e.to_string();
                warn!("AoiMusic API failed for {vid}: {api_err}");
            }
        }

        // Secondary: standalone yt-dlp binary if installed
        match self.yt_dlp_fallback(&canonical, video).await {
            Ok(meta) if meta.stream_url.is_some() => return Ok(meta),
            Ok(_) => {}
            Err(e) => {
                warn!("yt-dlp fallback failed for {vid}: {e}");
                return Err(anyhow!(
                    "Stream resolution failed for `{vid}` via AoiMusic API ({api_err}) and fallback ({e})"
                ));
            }
        }

        Err(anyhow!(
            "Stream resolution failed for `{vid}` via AoiMusic API: {api_err}"
        ))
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

        let out = tokio::time::timeout(std::time::Duration::from_secs(60), cmd.output())
            .await
            .map_err(|_| anyhow!("yt-dlp timed out after 60s"))?
            .map_err(|e| {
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
        let dur = entry["duration"]
            .as_u64()
            .or_else(|| entry["duration"].as_f64().map(|d| d as u64))
            .unwrap_or(0);
        let stream_url = entry["url"]
            .as_str()
            .filter(|u| !u.is_empty())
            .map(String::from);
        if stream_url.is_none() {
            return Err(anyhow!("yt-dlp returned no stream URL"));
        }
        let source_url = entry["webpage_url"]
            .as_str()
            .map(String::from)
            .unwrap_or_else(|| format!("https://www.youtube.com/watch?v={id}"));

        Ok(TrackMetadata {
            id: id.clone(),
            title,
            duration_secs: dur,
            duration_label: seconds_to_time(dur),
            thumbnail: Some(format!("https://i.ytimg.com/vi/{id}/hqdefault.jpg")),
            source_url,
            stream_url,
            platform: "youtube",
        })
    }
}

/// Collect every `videoRenderer` in ytInitialData, in document order.
fn collect_video_renderers(val: &Value, out: &mut Vec<SearchCandidate>) {
    match val {
        Value::Object(map) => {
            if let Some(vr) = map.get("videoRenderer").and_then(|v| v.as_object()) {
                if let Some(vid) = vr.get("videoId").and_then(|v| v.as_str()) {
                    // Titles can be split across several runs — join them all.
                    let title = vr
                        .get("title")
                        .and_then(|t| t.get("runs"))
                        .and_then(|r| r.as_array())
                        .map(|runs| {
                            runs.iter()
                                .filter_map(|r| r.get("text").and_then(|t| t.as_str()))
                                .collect::<String>()
                        })
                        .filter(|t| !t.trim().is_empty())
                        .unwrap_or_else(|| "YouTube Track".to_string());
                    let dur_label = vr
                        .get("lengthText")
                        .and_then(|l| l.get("simpleText"))
                        .and_then(|s| s.as_str())
                        .unwrap_or("0:00");
                    let dur = YouTubePlatform::parse_duration_label(dur_label);
                    if !out.iter().any(|c| c.id == vid) {
                        out.push(SearchCandidate {
                            id: vid.to_string(),
                            title,
                            duration_secs: dur,
                        });
                    }
                }
            }
            for v in map.values() {
                collect_video_renderers(v, out);
            }
        }
        Value::Array(arr) => {
            for v in arr {
                collect_video_renderers(v, out);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
fn find_first_video_renderer(val: &Value) -> Option<(String, String, u64)> {
    let mut found = Vec::new();
    collect_video_renderers(val, &mut found);
    found
        .into_iter()
        .next()
        .map(|c| (c.id, c.title, c.duration_secs))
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

    #[test]
    fn cleans_promo_junk_from_titles() {
        assert_eq!(
            clean_song_title(
                "Rani Teri | Alade Teri Gutt Lameri | Instagram Viral Song | Trending Songs 2026"
            ),
            "Rani Teri"
        );
        assert_eq!(
            clean_song_title("Haye Mera Dil (Official Video) [HD]"),
            "Haye Mera Dil"
        );
        assert_eq!(
            clean_song_title("Arijit Singh - Tum Hi Ho | Official Audio"),
            "Arijit Singh - Tum Hi Ho"
        );
        assert_eq!(clean_song_title("Kesariya"), "Kesariya");
    }

    #[test]
    fn related_queries_use_cleaned_title() {
        let queries = related_queries("Rani Teri | Instagram Viral Song | Trending Songs 2026");
        assert_eq!(queries[0], "Rani Teri song");
        assert!(queries.iter().all(|q| !q.contains("Instagram")));
        assert!(queries.iter().all(|q| !q.contains("2026")));
    }

    fn cand(id: &str, title: &str, dur: u64) -> SearchCandidate {
        SearchCandidate {
            id: id.to_string(),
            title: title.to_string(),
            duration_secs: dur,
        }
    }

    #[test]
    fn filter_never_picks_the_same_song_for_autoplay() {
        // The exact bug: searching the full title returns the same song
        // first (plus a re-upload with a different id), then real options.
        let candidates = vec![
            cand("sameid00001", "Rani Teri | Instagram Viral Song", 96),
            cand("reupload001", "Rani Teri (Official Video)", 98),
            cand("recent00001", "Pehla Nasha", 200),
            cand("short000001", "Rani Teri status", 30),
            cand("mix00000001", "Punjabi Non Stop Jukebox", 3600),
            cand("segment0001", "Alade Teri Gutt Lameri", 180),
            cand("next0000001", "Teri Meri Kahani", 210),
            cand("next0000001", "Teri Meri Kahani", 210),
            cand("next0000002", "Dil Diyan Gallan", 240),
        ];
        let picked = filter_related_candidates(
            candidates,
            "Rani Teri | Alade Teri Gutt Lameri | Instagram Viral Song | Trending Songs 2026",
            &["sameid00001".to_string(), "recent00001".to_string()],
            5,
        );
        let ids: Vec<&str> = picked.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids, vec!["next0000001", "next0000002"]);
    }

    #[test]
    fn collects_all_video_renderers_in_order() {
        let sample = serde_json::json!({
            "contents": [
                { "videoRenderer": {
                    "videoId": "aaaaaaaaaaa",
                    "title": { "runs": [{ "text": "First " }, { "text": "Song" }] },
                    "lengthText": { "simpleText": "3:00" }
                }},
                { "videoRenderer": {
                    "videoId": "bbbbbbbbbbb",
                    "title": { "runs": [{ "text": "Second Song" }] },
                    "lengthText": { "simpleText": "4:10" }
                }},
                { "videoRenderer": {
                    "videoId": "aaaaaaaaaaa",
                    "title": { "runs": [{ "text": "First Song" }] },
                    "lengthText": { "simpleText": "3:00" }
                }}
            ]
        });
        let mut found = Vec::new();
        collect_video_renderers(&sample, &mut found);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].title, "First Song");
        assert_eq!(found[1].duration_secs, 250);
    }
}
