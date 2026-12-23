//! YouTube provider: Pure-Rust YouTube search + Aoi Network Music API (`/api/audio/{id}` & `/api/video/{id}`)
//! + legacy `/v1/link` + oEmbed metadata + optional standalone `yt-dlp` fallback (zero Python runtime required).

use crate::platforms::duration_label;
use crate::core::media_api::{media_duration, parse_duration_label, AoiMusicApi};
use crate::platforms::TrackMetadata;
use crate::utils::i18n::I18n;
use crate::utils::rich_msg::format_lang;
use anyhow::{anyhow, Result};
use regex::Regex;
use reqwest::Client;
use serde_json::Value;
use std::process::Stdio;
use std::sync::Arc;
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

/// Words that carry no song identity ("Official Video", "Lyrics", ...).
/// Ported from the Python bot's `AoiMusic/utils/autoplay.py`, which Raj
/// confirmed does not repeat the same song on skip/autoplay.
const IGNORE_TOKENS: &[&str] = &[
    "official",
    "music",
    "video",
    "videos",
    "audio",
    "song",
    "songs",
    "full",
    "lyrics",
    "lyric",
    "lyrical",
    "hd",
    "4k",
    "1080p",
    "hq",
    "remastered",
    "remaster",
    "visualizer",
    "visualiser",
    "version",
    "new",
    "latest",
    "hindi",
    "english",
    "punjabi",
    "haryanvi",
    "bhojpuri",
    "tamil",
    "telugu",
    "slowed",
    "reverb",
    "remix",
    "cover",
    "instrumental",
    "nightcore",
    "acoustic",
    "unplugged",
    "reprise",
    "lofi",
    "8d",
    "dj",
    "the",
    "an",
    "of",
    "and",
    "in",
    "on",
    "to",
    "from",
    "by",
    "with",
    "for",
    "ft",
    "feat",
    "featuring",
    "prod",
    "vs",
];

/// "Flavour" variants (slowed/remix/cover/...): penalised in scoring when
/// the seed song is not itself such a variant, like the Python bot.
const FLAVOUR_TOKENS: &[&str] = &[
    "slowed",
    "reverb",
    "remix",
    "cover",
    "instrumental",
    "nightcore",
    "acoustic",
    "unplugged",
    "reprise",
    "lofi",
    "8d",
    "dj",
];

fn tokenize(text: &str) -> Vec<String> {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| !t.is_empty())
        .map(str::to_string)
        .collect()
}

/// Identity tokens of a title: junk words, years and single ASCII letters
/// removed, order forgotten. "Tu Hai Kahan by AUR (Official Music Video)"
/// and "AUR - Tu hai kahan (Lyrics)" share {tu, hai, kahan, aur}.
fn key_tokens(text: &str) -> std::collections::HashSet<String> {
    tokenize(text)
        .into_iter()
        .filter(|tok| {
            !IGNORE_TOKENS.contains(&tok.as_str())
                && !(tok.len() == 4
                    && (tok.starts_with("19") || tok.starts_with("20"))
                    && tok.chars().all(|c| c.is_ascii_digit()))
                && !(tok.len() == 1 && tok.chars().all(|c| c.is_ascii_alphabetic()))
        })
        .collect()
}

fn flavour_tokens(title: &str) -> std::collections::HashSet<String> {
    tokenize(title)
        .into_iter()
        .filter(|t| FLAVOUR_TOKENS.contains(&t.as_str()))
        .collect()
}

/// Split a title into segments on `|`, ` - `, `:`, `/`, ... and pull
/// "(feat. X)" / "(from Movie)" style extras out of brackets.
fn title_segments(title: &str) -> (Vec<String>, Vec<String>) {
    let extra_re = Regex::new(
        r#"(?i)[\(\[\{]\s*(?:from|ost|feat\.?|ft\.?|featuring|with|prod\.?)\s*[:\-]?\s*["“”']?([^\)\]\}"“”]+)"#,
    )
    .unwrap();
    let extras: Vec<String> = extra_re
        .captures_iter(title)
        .filter_map(|c| c.get(1))
        .map(|m| {
            m.as_str()
                .trim_matches(|c| matches!(c, ' ' | '"' | '\'' | '“' | '”'))
                .to_string()
        })
        .filter(|s| !s.is_empty())
        .collect();
    let bracket_re = Regex::new(r"[\[\({][^\]\)}]*[\]\)}]").unwrap();
    let main = bracket_re.replace_all(title, " ");
    let sep_re = Regex::new(r"\s*[|•·~]\s*|\s+[-–—]\s+|:\s+|\s+/\s+").unwrap();
    let segs: Vec<String> = sep_re.split(&main).map(|s| s.trim().to_string()).collect();
    (segs, extras)
}

/// (all identity tokens, tokens of the guessed "song name" segment).
/// The name segment is only trusted for "Song | Movie | Artist" style
/// titles (3+ segments, or 2 segments joined by a pipe).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TitleSignature {
    pub tokens: std::collections::HashSet<String>,
    pub name_tokens: std::collections::HashSet<String>,
}

pub fn title_signature(title: &str) -> TitleSignature {
    let tokens = key_tokens(title);
    let (segs, _) = title_segments(title);
    let segs: Vec<&String> = segs.iter().filter(|s| !key_tokens(s).is_empty()).collect();
    let mut name_tokens = std::collections::HashSet::new();
    if segs.len() >= 2 && (segs.len() >= 3 || title.contains(['|', '•', '·'])) {
        name_tokens = key_tokens(segs[0]);
    }
    TitleSignature {
        tokens,
        name_tokens,
    }
}

fn distinctive(words: &std::collections::HashSet<String>) -> bool {
    words.len() >= 2 || words.iter().any(|w| w.chars().count() >= 5)
}

/// Same-song test ported from the Python bot: token-set similarity that
/// ignores word order, artist position and "(Lyrics)"/"(Official Video)"
/// style extras, so re-uploads and lyrics versions are caught, while a
/// different song by the same artist (only the artist token in common)
/// is not.
pub fn same_song_signatures(a: &TitleSignature, b: &TitleSignature) -> bool {
    let (ta, tb) = (&a.tokens, &b.tokens);
    if ta.is_empty() || tb.is_empty() {
        return false;
    }
    let common: std::collections::HashSet<&String> = ta.intersection(tb).collect();
    if common.is_empty() {
        return false;
    }
    let union = ta.union(tb).count() as f64;
    if common.len() as f64 / union >= 0.7 {
        return true;
    }
    let common_owned: std::collections::HashSet<String> =
        common.iter().map(|s| (*s).clone()).collect();
    if common.len() as f64 / ta.len().min(tb.len()) as f64 >= 0.85 && distinctive(&common_owned) {
        return true;
    }
    if !a.name_tokens.is_empty() && a.name_tokens.is_subset(tb) && distinctive(&a.name_tokens) {
        return true;
    }
    if !b.name_tokens.is_empty() && b.name_tokens.is_subset(ta) && distinctive(&b.name_tokens) {
        return true;
    }
    false
}

pub fn same_song_titles(a: &str, b: &str) -> bool {
    same_song_signatures(&title_signature(a), &title_signature(b))
}

/// Titles that are not a single song (jukebox/playlist/compilation/...),
/// ported from the Python bot's blocked-title list.
fn is_blocked_title(title: &str) -> bool {
    let lower = format!(" {} ", tokenize(title).join(" "));
    const PHRASES: &[&str] = &[
        " jukebox ",
        " juke box ",
        " non stop ",
        " nonstop ",
        " playlist ",
        " mashup ",
        " mash up ",
        " mashups ",
        " mega mix ",
        " mixtape ",
        " mix ",
        " songs ",
        " hits ",
        " collection ",
        " compilation ",
        " best of ",
        " greatest hits ",
        " karaoke ",
        " ringtone ",
        " whatsapp status ",
        " shorts ",
        " podcast ",
        " interview ",
        " reaction ",
        " reacts ",
        " review ",
        " trailer ",
        " teaser ",
        " full album ",
        " full movie ",
        " audiobook ",
        " tutorial ",
        " episode ",
        " live stream ",
        " live streaming ",
    ];
    if PHRASES.iter().any(|p| lower.contains(p)) {
        return true;
    }
    // "top 10", "2 hours", "24 7" style compilations.
    let toks = tokenize(title);
    toks.windows(2).any(|w| {
        (w[0] == "top" && w[1].chars().all(|c| c.is_ascii_digit()))
            || (w[0].chars().all(|c| c.is_ascii_digit())
                && matches!(w[1].as_str(), "hour" | "hours" | "hr" | "hrs"))
            || (w[0] == "24" && w[1] == "7")
    })
}

fn clean_query_part(text: &str) -> String {
    const JUNK: &[&str] = &[
        "official",
        "music",
        "lyrics",
        "lyric",
        "lyrical",
        "full",
        "video",
        "videos",
        "audio",
        "song",
        "hd",
        "4k",
        "1080p",
        "hq",
        "remastered",
        "visualizer",
        "visualiser",
    ];
    text.split_whitespace()
        .filter(|w| {
            let key: String = w
                .to_lowercase()
                .chars()
                .filter(|c| c.is_alphanumeric())
                .collect();
            !JUNK.contains(&key.as_str())
        })
        .collect::<Vec<_>>()
        .join(" ")
        .trim_matches(|c: char| {
            matches!(
                c,
                '-' | '–' | '—' | '|' | '•' | '·' | '~' | ':' | ',' | '.' | '"' | '\'' | ' '
            )
        })
        .to_string()
}

/// Related-song search queries, ported from the Python bot: built from
/// the artist/movie segments of the title, not from the song name itself
/// (searching the song name mostly returns the same song again).
pub fn related_queries(seed_title: &str) -> Vec<String> {
    let (segs, extras) = title_segments(seed_title);
    let mut taken: Vec<std::collections::HashSet<String>> = Vec::new();
    let mut uniq = |parts: &[String]| -> Vec<String> {
        let mut out = Vec::new();
        for part in parts {
            let part = clean_query_part(part);
            let key = key_tokens(&part);
            if !part.is_empty() && !key.is_empty() && !taken.contains(&key) {
                taken.push(key);
                out.push(part);
            }
        }
        out
    };
    let main = uniq(&segs);
    let extra = uniq(&extras);
    let others: Vec<String> = if main.len() >= 3
        || (main.len() == 2 && seed_title.contains(['|', '•', '·']))
    {
        // "Song | Movie | Artist": search the other parts, artist first.
        let mut rest: Vec<String> = main[1..].iter().rev().cloned().collect();
        if rest.len() > 3 {
            let plain: Vec<String> = rest.iter().filter(|o| !o.contains(',')).cloned().collect();
            if plain.len() >= 2 {
                rest = plain;
            }
        }
        rest.extend(extra);
        rest
    } else if main.len() == 2 {
        let mut v = main.clone();
        v.extend(extra);
        v
    } else if !extra.is_empty() {
        extra
    } else {
        main
    };
    others
        .into_iter()
        .take(3)
        .map(|part| format!("{part} song -jukebox -nonstop -mashup -playlist"))
        .collect()
}

/// Where a related candidate came from; YouTube Mix (YouTube's own
/// related list) outranks plain search, like the Python bot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RelatedSource {
    Mix,
    Search,
    Fallback,
}

struct RelatedInput {
    cand: SearchCandidate,
    source: RelatedSource,
    rank: usize,
    qbonus: f64,
}

/// Filter + score + rank related candidates (Python `_pick_best` /
/// `_pick_top_k`): rejects the seed song and its variants, anything
/// same-song as the excluded (recent/queued) titles, blocked titles and
/// non-song durations (60s–600s); dedupes same-song variants among the
/// picks themselves.
fn rank_related_candidates(
    inputs: Vec<RelatedInput>,
    seed_title: &str,
    exclude_ids: &[String],
    exclude_titles: &[String],
    limit: usize,
) -> Vec<SearchCandidate> {
    let seed_sig = title_signature(seed_title);
    let seed_flavour = flavour_tokens(seed_title);
    let history_sigs: Vec<TitleSignature> =
        exclude_titles.iter().map(|t| title_signature(t)).collect();
    let mut seen_ids: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut scored: Vec<(f64, SearchCandidate, TitleSignature)> = Vec::new();
    for input in inputs {
        let cand = input.cand;
        if cand.id.is_empty()
            || exclude_ids.iter().any(|id| id == &cand.id)
            || !seen_ids.insert(cand.id.clone())
        {
            continue;
        }
        if !(60..=600).contains(&cand.duration_secs) || is_blocked_title(&cand.title) {
            continue;
        }
        let sig = title_signature(&cand.title);
        if sig.tokens.is_empty()
            || same_song_signatures(&sig, &seed_sig)
            || history_sigs.iter().any(|h| same_song_signatures(&sig, h))
        {
            continue;
        }
        let common = sig.tokens.intersection(&seed_sig.tokens).count().min(4) as f64;
        let mut score = common * 1.5;
        score += match input.source {
            RelatedSource::Mix => 8.0 - input.rank.min(28) as f64 * 0.25,
            _ => 3.0 - input.rank.min(14) as f64 * 0.2 + input.qbonus,
        };
        let flav = flavour_tokens(&cand.title);
        score += flav.intersection(&seed_flavour).count() as f64
            - 2.0 * flav.difference(&seed_flavour).count() as f64;
        if (120..=420).contains(&cand.duration_secs) {
            score += 0.5;
        }
        scored.push((score, cand, sig));
    }
    scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    let mut out: Vec<SearchCandidate> = Vec::new();
    let mut chosen_sigs: Vec<TitleSignature> = Vec::new();
    for (_, cand, sig) in scored {
        if out.len() >= limit {
            break;
        }
        if chosen_sigs.iter().any(|s| same_song_signatures(&sig, s)) {
            continue;
        }
        chosen_sigs.push(sig);
        out.push(cand);
    }
    out
}

/// Keep only usable related-song candidates from one plain search batch:
/// no duplicates, not the seed song or its variants (lyrics/re-upload/
/// word-order changes included), not same-song as excluded titles.
pub fn filter_related_candidates(
    candidates: Vec<SearchCandidate>,
    seed_title: &str,
    exclude_ids: &[String],
    exclude_titles: &[String],
    limit: usize,
) -> Vec<SearchCandidate> {
    let inputs = candidates
        .into_iter()
        .enumerate()
        .map(|(rank, cand)| RelatedInput {
            cand,
            source: RelatedSource::Search,
            rank,
            qbonus: 0.0,
        })
        .collect();
    rank_related_candidates(inputs, seed_title, exclude_ids, exclude_titles, limit)
}

#[derive(Clone)]
pub struct YouTubePlatform {
    api: AoiMusicApi,
    http: Client,
    proxy_url: Option<String>,
    yt_cookies: Option<String>,
    /// Wired via `Platforms::attach_i18n` (main). Resolve calls carry
    /// no chat/lang, so user-visible errors use the English keys with
    /// built-in defaults until plugin callers pass a language.
    i18n: Option<Arc<I18n>>,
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
            i18n: None,
        }
    }

    pub fn attach_i18n(&mut self, i18n: Arc<I18n>) {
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

    fn trf(&self, key: &str, default: &str, args: &[&str]) -> String {
        format_lang(&self.tr(key, default), args)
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
            return Err(anyhow!(self.tr("yt_no_search_results", "no YouTube search results found")));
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

    /// YouTube Mix (`RD<video_id>`) — YouTube's own related-songs list,
    /// the Python bot's primary autoplay/suggestions source. Scraped
    /// from the watch page's `ytInitialData` playlist panel.
    pub async fn fetch_mix_candidates(&self, video_id: &str) -> Result<Vec<SearchCandidate>> {
        let url = format!("https://www.youtube.com/watch?v={video_id}&list=RD{video_id}&hl=en");
        let html = self
            .http
            .get(&url)
            .header("Accept-Language", "en-US,en;q=0.9")
            .send()
            .await?
            .error_for_status()?
            .text()
            .await?;
        let marker = "var ytInitialData = ";
        let start = html
            .find(marker)
            .ok_or_else(|| anyhow!("no ytInitialData in watch page"))?;
        let rest = &html[start + marker.len()..];
        let end = rest
            .find(";</script>")
            .ok_or_else(|| anyhow!("unterminated ytInitialData"))?;
        let data: Value = serde_json::from_str(&rest[..end])?;
        let mut found = Vec::new();
        collect_playlist_renderers(&data, &mut found);
        Ok(found)
    }

    /// Metadata-only related-song candidates for autoplay/suggestions,
    /// following the Python bot's order: 1) YouTube Mix of the seed
    /// video, 2) artist/movie segment searches, 3) media-API search,
    /// 4) trending fallback searches. The seed song and its variants
    /// (lyrics/re-upload/word-order) are never returned.
    pub async fn related_candidates(
        &self,
        seed_title: &str,
        seed_id: Option<&str>,
        exclude_ids: &[String],
        exclude_titles: &[String],
        limit: usize,
        autoplay: bool,
    ) -> Vec<SearchCandidate> {
        let mut inputs: Vec<RelatedInput> = Vec::new();
        let push_batch = |inputs: &mut Vec<RelatedInput>,
                              batch: Vec<SearchCandidate>,
                              source: RelatedSource,
                              qbonus: f64| {
            for (rank, cand) in batch.into_iter().enumerate() {
                if !inputs.iter().any(|i| i.cand.id == cand.id) {
                    inputs.push(RelatedInput {
                        cand,
                        source,
                        rank,
                        qbonus,
                    });
                }
            }
        };
        let ranked = |inputs: &Vec<RelatedInput>| {
            // rank_related_candidates consumes; clone the cheap fields.
            let cloned: Vec<RelatedInput> = inputs
                .iter()
                .map(|i| RelatedInput {
                    cand: i.cand.clone(),
                    source: i.source,
                    rank: i.rank,
                    qbonus: i.qbonus,
                })
                .collect();
            rank_related_candidates(cloned, seed_title, exclude_ids, exclude_titles, limit)
        };
        let enough = |picks: &Vec<SearchCandidate>| {
            if autoplay {
                !picks.is_empty()
            } else {
                picks.len() >= limit
            }
        };

        // 1) YouTube Mix of the seed video.
        if let Some(vid) = seed_id.filter(|id| {
            id.len() == 11
                && id
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        }) {
            match self.fetch_mix_candidates(vid).await {
                Ok(found) => push_batch(&mut inputs, found, RelatedSource::Mix, 0.0),
                Err(e) => warn!("youtube mix for {vid} failed: {e}"),
            }
            let picks = ranked(&inputs);
            if enough(&picks) {
                return picks;
            }
        }

        // 2) Artist/movie segment searches.
        for (i, query) in related_queries(seed_title).into_iter().enumerate() {
            match self.search_youtube_native_multi(&query, 15).await {
                Ok(found) => push_batch(
                    &mut inputs,
                    found,
                    RelatedSource::Search,
                    (1.5 - 0.5 * i as f64).max(0.0),
                ),
                Err(e) => warn!("related search `{query}` failed: {e}"),
            }
        }
        let picks = ranked(&inputs);
        if enough(&picks) {
            return picks;
        }

        // 3) Media-API search fallback (native HTML search may be blocked).
        if let Ok(search_res) = self.api.search(&clean_song_title(seed_title), 10).await {
            let items = search_res
                .get("results")
                .or_else(|| search_res.get("items"))
                .and_then(|v| v.as_array());
            if let Some(items) = items {
                let mut batch = Vec::new();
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
                    let duration_secs = media_duration(item);
                    if !id.is_empty() && !title.is_empty() {
                        batch.push(SearchCandidate {
                            id,
                            title,
                            duration_secs,
                        });
                    }
                }
                push_batch(&mut inputs, batch, RelatedSource::Search, 0.0);
            }
        }
        let picks = ranked(&inputs);
        if enough(&picks) {
            return picks;
        }

        // 4) Trending fallback (not related, but better than silence /
        // repeating the same song), shuffled like the Python bot.
        use chrono::Datelike;
        use rand::seq::SliceRandom;
        let year = chrono::Utc::now().year();
        let mut fallback = vec![
            format!("new hindi song {year}"),
            "bollywood hit song".to_string(),
            "romantic hindi song".to_string(),
            "latest bollywood song".to_string(),
        ];
        fallback.shuffle(&mut rand::thread_rng());
        for chunk in fallback.chunks(2) {
            for query in chunk {
                match self.search_youtube_native_multi(query, 15).await {
                    Ok(found) => push_batch(&mut inputs, found, RelatedSource::Fallback, 0.0),
                    Err(e) => warn!("fallback search `{query}` failed: {e}"),
                }
            }
            let picks = ranked(&inputs);
            if enough(&picks) {
                return picks;
            }
        }
        ranked(&inputs)
    }

    /// Resolve a related candidate whose stream actually works. The
    /// pick is randomised among the top 3 scored candidates (Python
    /// `_pick_best`) so autoplay does not always take the same next
    /// song; if a stream fails the rest are tried in ranked order.
    /// Never returns the seed/excluded song or a same-song variant.
    pub async fn resolve_related(
        &self,
        seed_title: &str,
        seed_id: Option<&str>,
        exclude_ids: &[String],
        exclude_titles: &[String],
    ) -> Result<TrackMetadata> {
        let mut candidates = self
            .related_candidates(seed_title, seed_id, exclude_ids, exclude_titles, 8, true)
            .await;
        if candidates.is_empty() {
            return Err(anyhow!(
                "no related songs found for `{}`",
                clean_song_title(seed_title)
            ));
        }
        {
            use rand::seq::SliceRandom;
            let top = candidates.len().min(3);
            candidates[..top].shuffle(&mut rand::thread_rng());
        }
        let mut last_err = String::new();
        for cand in candidates {
            match self
                .resolve_by_video_id(
                    &cand.id,
                    false,
                    Some(cand.title.clone()),
                    cand.duration_secs,
                )
                .await
            {
                Ok(meta)
                    if meta
                        .stream_url
                        .as_deref()
                        .map(|u| !u.is_empty())
                        .unwrap_or(false)
                        && !exclude_ids.iter().any(|id| id == &meta.id)
                        && !same_song_titles(&meta.title, seed_title)
                        && !exclude_titles
                            .iter()
                            .any(|t| same_song_titles(&meta.title, t)) =>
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

    pub async fn search_and_resolve(
        &self,
        query_or_url: &str,
        video: bool,
    ) -> Result<TrackMetadata> {
        let kind = if video { "video" } else { "audio" };

        if query_or_url.contains("youtube.com/playlist") {
            return Err(anyhow!(self.tr(
                "yt_playlist_unsupported",
                "YouTube playlist links are not supported yet — send a single video link or song name",
            )));
        }
        // 1. If URL with known video ID, resolve directly via Aoi Music API (`/api/{audio|video}/{id}`)
        if let Some(vid) = Self::extract_video_id(query_or_url) {
            return self.resolve_by_video_id(&vid, video, None, 0).await;
        }

        // 2. Native Pure-Rust YouTube Search -> resolve videoId via Aoi Music API
        match self.search_youtube_native(query_or_url).await {
            Ok((vid, title, dur)) => {
                return self
                    .resolve_by_video_id(&vid, video, Some(title), dur)
                    .await;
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
                let mut dur = media_duration(item);
                let url = item
                    .get("url")
                    .and_then(|v| v.as_str())
                    .map(String::from)
                    .unwrap_or_else(|| format!("https://www.youtube.com/watch?v={vid}"));
                let stream_url = self.api.link(&url, kind, None).await.ok().and_then(|link| {
                    if dur == 0 {
                        dur = link.duration_secs;
                    }
                    link.stream_url
                });
                if vid == "unknown" || stream_url.as_deref().map(|u| u.is_empty()).unwrap_or(true) {
                    warn!("AoiMusic /v1/search gave no playable stream for `{query_or_url}`");
                } else {
                    return Ok(TrackMetadata {
                        id: vid.clone(),
                        title,
                        duration_secs: dur,
                        duration_label: duration_label(dur),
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
        let mut api_err = self.tr("yt_no_stream_url_returned", "no stream URL returned");
        match self
            .api
            .link(&canonical, kind, if video { Some(720) } else { None })
            .await
        {
            Ok(link) if link.stream_url.is_some() => {
                let dur = if known_dur > 0 { known_dur } else { link.duration_secs };
                let title = link
                    .title
                    .filter(|t| !t.is_empty() && t != vid)
                    .or(known_title)
                    .unwrap_or_else(|| self.trf("yt_track_fallback_title", "YouTube Track {0}", &[vid]));
                return Ok(TrackMetadata {
                    id: vid.to_string(),
                    title,
                    duration_secs: dur,
                    duration_label: duration_label(dur),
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
                return Err(anyhow!(self.trf(
                    "yt_stream_resolution_failed",
                    "Stream resolution failed for `{0}` via AoiMusic API ({1}) and fallback ({2})",
                    &[vid, &api_err, &e.to_string()],
                )));
            }
        }

        Err(anyhow!(self.trf(
            "yt_stream_resolution_failed_api",
            "Stream resolution failed for `{0}` via AoiMusic API: {1}",
            &[vid, &api_err],
        )))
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
        cmd.args([
            "--no-playlist",
            "-f",
            fmt,
            "--dump-single-json",
            "--no-warnings",
        ]);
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
            .map_err(|_| anyhow!(self.tr("yt_dlp_timeout", "yt-dlp timed out after 60s")))?
            .map_err(|e| {
            warn!("yt-dlp fallback unavailable: {e}");
            anyhow!(self.tr(
                "yt_resolution_failed_no_ytdlp",
                "YouTube resolution failed via Aoi Music API and yt-dlp binary is not installed",
            ))
        })?;
        if !out.status.success() {
            return Err(anyhow!(self.trf(
                "yt_dlp_failed",
                "yt-dlp failed: {0}",
                &[&String::from_utf8_lossy(&out.stderr)],
            )));
        }
        let v: Value = serde_json::from_slice(&out.stdout)?;
        let entry = v
            .get("entries")
            .and_then(|e| e.as_array())
            .and_then(|a| a.first())
            .unwrap_or(&v);
        let id = entry["id"].as_str().unwrap_or("yt").to_string();
        let title = entry["title"]
            .as_str()
            .map(|t| t.to_string())
            .unwrap_or_else(|| self.tr("yt_unknown_title", "Unknown"));
        let dur = media_duration(entry);
        let stream_url = entry["url"]
            .as_str()
            .filter(|u| !u.is_empty())
            .map(String::from);
        if stream_url.is_none() {
            return Err(anyhow!(self.tr("yt_dlp_no_stream_url", "yt-dlp returned no stream URL")));
        }
        let source_url = entry["webpage_url"]
            .as_str()
            .map(String::from)
            .unwrap_or_else(|| format!("https://www.youtube.com/watch?v={id}"));

        Ok(TrackMetadata {
            id: id.clone(),
            title,
            duration_secs: dur,
            duration_label: duration_label(dur),
            thumbnail: Some(format!("https://i.ytimg.com/vi/{id}/hqdefault.jpg")),
            source_url,
            stream_url,
            platform: "youtube",
        })
    }
}

/// Text of a YouTube `simpleText`/`runs` node.
fn yt_text(node: Option<&Value>) -> String {
    let Some(node) = node else {
        return String::new();
    };
    if let Some(s) = node.get("simpleText").and_then(|v| v.as_str()) {
        return s.to_string();
    }
    node.get("runs")
        .and_then(|r| r.as_array())
        .map(|runs| {
            runs.iter()
                .filter_map(|r| r.get("text").and_then(|t| t.as_str()))
                .collect::<String>()
        })
        .unwrap_or_default()
}

/// Collect every `playlistPanelVideoRenderer` (YouTube Mix panel) in
/// ytInitialData, in document order.
fn collect_playlist_renderers(val: &Value, out: &mut Vec<SearchCandidate>) {
    match val {
        Value::Object(map) => {
            if let Some(vr) = map
                .get("playlistPanelVideoRenderer")
                .and_then(|v| v.as_object())
            {
                if let Some(vid) = vr.get("videoId").and_then(|v| v.as_str()) {
                    let title = yt_text(vr.get("title"));
                    let dur = parse_duration_label(&yt_text(vr.get("lengthText")));
                    if !title.trim().is_empty() && !out.iter().any(|c| c.id == vid) {
                        out.push(SearchCandidate {
                            id: vid.to_string(),
                            title,
                            duration_secs: dur,
                        });
                    }
                }
            }
            for v in map.values() {
                collect_playlist_renderers(v, out);
            }
        }
        Value::Array(arr) => {
            for v in arr {
                collect_playlist_renderers(v, out);
            }
        }
        _ => {}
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
                    let dur = parse_duration_label(dur_label);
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

    #[tokio::test]
    async fn direct_link_uses_duration_from_stream_response() {
        use wiremock::{matchers::path, Mock, MockServer, ResponseTemplate};
        let server = MockServer::start().await;
        Mock::given(path("/api/audio/abcdefghijk"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "ok": true, "url": "https://example.org/song", "duration": "03:45"
            })))
            .mount(&server)
            .await;
        let yt = YouTubePlatform::new(AoiMusicApi::new(server.uri(), None), None, None);
        let track = yt.search_and_resolve("https://youtu.be/abcdefghijk", false).await.unwrap();
        assert_eq!(track.duration_secs, 225);
        assert_eq!(track.duration_label, "03:45");
        assert_eq!(duration_label(0), "--:--");
    }

    #[test]
    fn extracts_youtube_video_and_playlist_ids() {
        assert_eq!(
            YouTubePlatform::extract_video_id("https://youtu.be/dQw4w9WgXcQ?t=42").as_deref(),
            Some("dQw4w9WgXcQ")
        );
        assert_eq!(
            YouTubePlatform::extract_video_id(
                "https://www.youtube.com/watch?v=dQw4w9WgXcQ&list=PL123"
            )
            .as_deref(),
            Some("dQw4w9WgXcQ")
        );
        assert_eq!(
            YouTubePlatform::extract_playlist_id("https://www.youtube.com/playlist?list=PL999XYZ")
                .as_deref(),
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
    fn related_queries_use_artist_movie_segments() {
        // Python `_build_queries`: "Song | Movie | Artist" searches the
        // artist/movie parts, not the song name itself.
        let queries = related_queries("Tum Hi Ho | Aashiqui 2 | Arijit Singh");
        assert_eq!(
            queries[0],
            "Arijit Singh song -jukebox -nonstop -mashup -playlist"
        );
        assert!(queries.iter().any(|q| q.starts_with("Aashiqui 2 song")));
        assert!(queries.iter().all(|q| !q.starts_with("Tum Hi Ho")));
    }

    #[test]
    fn same_song_catches_lyrics_and_word_order_variants() {
        // Raj's live bug (2026-12-15): skipping this song autoplayed
        // its lyrics version — different id, artist first, "(Lyrics)".
        assert!(same_song_titles(
            "Tu Hai Kahan by AUR | تو ہے کہاں (Official Music Video)",
            "AUR - Tu hai kahan (Lyrics)"
        ));
        assert!(same_song_titles(
            "AUR - Tu hai kahan (Lyrics)",
            "Tu Hai Kahan by AUR | تو ہے کہاں (Official Music Video)"
        ));
        // Same artist, different song: only "aur" in common, keep it.
        assert!(!same_song_titles(
            "Tu Hai Kahan by AUR | تو ہے کہاں (Official Music Video)",
            "Shikayat by AUR | شکایت (Official Music Video)"
        ));
        assert!(!same_song_titles(
            "Tu Hai Kahan by AUR",
            "Afusic - Pal Pal (Official Music Video)"
        ));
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
            &[],
            5,
        );
        let ids: Vec<&str> = picked.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids, vec!["next0000001", "next0000002"]);
    }

    #[test]
    fn filter_rejects_lyrics_variant_and_dedupes_suggestions() {
        // Autoplay pick + SUGGEST list for Raj's exact live case: the
        // lyrics version must not appear, a same-artist different song
        // must, and two variants of one suggestion collapse to one.
        let candidates = vec![
            cand("lyrics00001", "AUR - Tu hai kahan (Lyrics)", 264),
            cand(
                "sameid00002",
                "Tu Hai Kahan by AUR (Official Music Video)",
                264,
            ),
            cand(
                "palpal00001",
                "Afusic - Pal Pal (Official Music Video)",
                148,
            ),
            cand("palpal00002", "Pal Pal - Afusic (Lyrics)", 150),
            cand(
                "shikayat001",
                "Shikayat by AUR | شکایت (Official Music Video)",
                273,
            ),
            cand("oldvar00001", "Finding Her - Kushagra (Lyrics)", 213),
        ];
        let picked = filter_related_candidates(
            candidates,
            "Tu Hai Kahan by AUR | تو ہے کہاں (Official Music Video)",
            &["sameid00002".to_string()],
            // Finding Her was played earlier; its lyrics variant is out.
            &["Finding Her (Jana Mere Sawalon Ka Manzar Tu) : Kushagra | Vanshika".to_string()],
            5,
        );
        let ids: Vec<&str> = picked.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids.len(), 2);
        assert!(ids.contains(&"shikayat001"));
        assert!(ids.iter().filter(|id| id.starts_with("palpal")).count() == 1);
    }

    #[test]
    fn collects_mix_playlist_renderers() {
        let sample = serde_json::json!({
            "contents": [
                { "playlistPanelVideoRenderer": {
                    "videoId": "aaaaaaaaaaa",
                    "title": { "simpleText": "Tu Hai Kahan by AUR" },
                    "lengthText": { "simpleText": "4:24" }
                }},
                { "playlistPanelVideoWrapperRenderer": { "primaryRenderer": {
                    "playlistPanelVideoRenderer": {
                        "videoId": "bbbbbbbbbbb",
                        "title": { "runs": [{ "text": "Afusic - Pal Pal" }] },
                        "lengthText": { "simpleText": "2:28" }
                    }
                }}}
            ]
        });
        let mut found = Vec::new();
        collect_playlist_renderers(&sample, &mut found);
        assert_eq!(found.len(), 2);
        assert_eq!(found[1].title, "Afusic - Pal Pal");
        assert_eq!(found[1].duration_secs, 148);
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
