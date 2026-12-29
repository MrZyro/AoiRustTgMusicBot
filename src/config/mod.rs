//! Centralized environment-based configuration for AoiTgMusicBot (Rust Edition).
//!
//! Preserves 100% compatibility with every environment variable defined in
//! `config/config.py`, `.env.example`, and `sample.env`.

use std::env;
use std::fmt;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("missing required environment variable: {0}")]
    Missing(&'static str),
    #[error("invalid integer for environment variable {0}: {1}")]
    InvalidInt(&'static str, String),
    #[error("invalid URL for {0} (must start with http:// or https://): {1}")]
    InvalidUrl(&'static str, String),
    #[error("neither MONGO_DB_URI nor TEMP_MONGO_DB_URI is set")]
    MissingMongoUri,
}

#[derive(Clone)]
pub struct AppConfig {
    // --- Telegram Credentials (Required) ---
    pub api_id: i32,
    pub api_hash: String,
    pub bot_token: String,

    // --- Database ---
    pub mongo_db_uri: String,
    pub mongo_db_name: String,

    // --- Owner & Logging ---
    pub logger_id: i64,
    pub logger_thread_id: Option<i32>,
    pub owner_ids: Vec<u64>,

    // --- Assistant String Sessions ---
    pub string_sessions: Vec<String>,
    pub assistant_workers: usize,
    pub assistant_max_transmissions: usize,

    // --- Playback & Limits ---
    pub duration_limit_min: u64,
    pub duration_limit_secs: u64,
    pub song_download_duration_min: u64,
    pub song_download_duration_secs: u64,
    pub cleanmode_delete_mins: u64,
    pub video_stream_limit: usize,
    pub server_playlist_limit: usize,
    pub playlist_fetch_limit: usize,
    pub tg_audio_filesize_limit: u64,
    pub tg_video_filesize_limit: u64,
    pub youtube_download_edit_sleep: u64,
    pub telegram_download_edit_sleep: u64,

    // --- Instant Play, Media API & Cookies ---
    pub instant_play: bool,
    pub vote_skip_limit: usize,
    pub proxy_url: Option<String>,
    pub yt_cookies: Option<String>,
    pub media_api_url: String,
    pub media_api_key: Option<String>,
    pub live_api_url: Option<String>,
    pub live_api_key: Option<String>,

    // --- Voice Chat Timed Lyrics ---
    pub vc_lyrics: bool,
    pub vc_lyrics_title: bool,
    pub vc_lyrics_message: bool,
    pub vc_lyrics_notes: bool,
    pub vc_lyrics_notes_sec: u64,
    pub vc_lyrics_gap_sec: u64,
    pub vc_lyrics_min_sec: u64,
    pub vc_lyrics_lang: String,

    // --- Spotify API ---
    pub spotify_client_id: Option<String>,
    pub spotify_client_secret: Option<String>,

    // --- Bot Behavior & Modes ---
    pub private_bot_mode: bool,
    pub set_cmds: bool,
    pub auto_leaving_assistant: bool,
    pub auto_leave_assistant_time: u64,
    pub extra_plugins: bool,
    pub extra_plugins_repo: Option<String>,
    pub extra_plugins_folder: String,

    // --- Links & Repository ---
    pub support_channel: String,
    pub support_group: String,
    pub privacy_link: String,
    pub github_repo: String,
    pub upstream_repo: String,
    pub upstream_branch: String,
    pub git_token: Option<String>,

    // --- Aoi Hosting Platform API ---
    pub aoi_hosting_url: String,
    pub aoi_hosting_api_key: Option<String>,
    pub aoi_hosting_app_name: Option<String>,

    // --- Legacy Hosting / Systemd ---
    pub heroku_api_key: Option<String>,
    pub heroku_app_name: Option<String>,
    pub service_name: Option<String>,

    // --- Web Server ---
    pub web_port: u16,

    // --- Default Media Image URLs ---
    pub start_img_url: String,
    pub ping_img_url: String,
    pub playlist_img_url: String,
    pub global_img_url: String,
    pub stats_img_url: String,
    pub telegram_audio_url: String,
    pub telegram_video_url: String,
    pub stream_img_url: String,
    pub soundcloud_img_url: String,
    pub youtube_img_url: String,
    pub spotify_artist_img_url: String,
    pub spotify_album_img_url: String,
    pub spotify_playlist_img_url: String,
}

/// Custom Debug implementation that redacts all credentials and tokens.
impl fmt::Debug for AppConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AppConfig")
            .field("api_id", &self.api_id)
            .field("api_hash", &"[REDACTED]")
            .field("bot_token", &"[REDACTED]")
            .field("mongo_db_uri", &"[REDACTED]")
            .field("mongo_db_name", &self.mongo_db_name)
            .field("logger_id", &self.logger_id)
            .field("owner_ids", &self.owner_ids)
            .field("string_sessions_count", &self.string_sessions.len())
            .field("media_api_url", &self.media_api_url)
            .field("media_api_key_set", &self.media_api_key.is_some())
            .field("web_port", &self.web_port)
            .finish()
    }
}

impl AppConfig {
    /// Load configuration from `.env` (if present) and process environment variables.
    pub fn from_env() -> Result<Self, ConfigError> {
        let _ = dotenvy::dotenv();
        Self::from_lookup(|k| env::var(k).ok())
    }

    /// Deterministic loader accepting a custom env lookup function (ideal for unit tests).
    pub fn from_lookup<F>(get: F) -> Result<Self, ConfigError>
    where
        F: Fn(&str) -> Option<String>,
    {
        let get_str = |k: &str| -> String { get(k).unwrap_or_default().trim().to_string() };
        let get_opt = |k: &str| -> Option<String> {
            let v = get_str(k);
            if v.is_empty() { None } else { Some(v) }
        };
        let get_bool = |k: &str, default: bool| -> bool {
            match get_str(k).to_ascii_lowercase().as_str() {
                "true" | "1" | "yes" | "on" => true,
                "false" | "0" | "no" | "off" => false,
                _ => default,
            }
        };
        let get_u64 = |k: &str, default: u64| -> u64 {
            get_str(k).parse::<u64>().unwrap_or(default)
        };
        let get_usize = |k: &str, default: usize| -> usize {
            get_str(k).parse::<usize>().unwrap_or(default)
        };

        let api_id_raw = get_str("API_ID");
        if api_id_raw.is_empty() {
            return Err(ConfigError::Missing("API_ID"));
        }
        let api_id = api_id_raw
            .parse::<i32>()
            .map_err(|_| ConfigError::InvalidInt("API_ID", api_id_raw))?;

        let api_hash = get_str("API_HASH");
        if api_hash.is_empty() || api_hash.to_ascii_lowercase().contains("your_") {
            return Err(ConfigError::Missing("API_HASH (real value from my.telegram.org, not the .env.example placeholder)"));
        }

        let bot_token = get_opt("BOT_TOKEN")
            .or_else(|| get_opt("TOKEN"))
            .ok_or(ConfigError::Missing("BOT_TOKEN"))?;

        if bot_token.to_ascii_lowercase().contains("your_") || !bot_token.contains(':') {
            return Err(ConfigError::Missing("BOT_TOKEN (real token from @BotFather, format 123456:ABC...)"));
        }

        let (mongo_db_uri, mongo_db_name) = if let Some(uri) =
            get_opt("MONGO_DB_URI").or_else(|| get_opt("MONGO_URI"))
        {
            let db_name = get_opt("DB_NAME").or_else(|| get_opt("MONGO_DB_NAME")).unwrap_or_else(|| "queen".to_string());
            (uri, db_name)
        } else if let Some(temp_uri) = get_opt("TEMP_MONGO_DB_URI") {
            let bot_id = bot_token.split(':').next().unwrap_or("");
            let ns = if bot_id.is_empty() {
                "aoimusic_bot".to_string()
            } else {
                format!("aoimusic_{bot_id}")
            };
            (temp_uri, ns)
        } else {
            return Err(ConfigError::MissingMongoUri);
        };

        let logger_id = get_str("LOGGER_ID").parse::<i64>().unwrap_or(0);
        let logger_thread_id = get_opt("LOGGER_THREAD_ID").map(|raw| {
            raw.parse::<i32>().ok().filter(|id| *id > 0)
                .ok_or(ConfigError::InvalidInt("LOGGER_THREAD_ID", raw))
        }).transpose()?;
        let owner_ids = parse_u64_list(&get_str("OWNER_ID"));

        // Preserve STRING_SESSIONS (comma-separated) + fallback STRING_SESSION..STRING_SESSION5 + STRING1..2
        let is_placeholder = |v: &str| {
            let l = v.to_ascii_lowercase();
            l.contains("your_") || l.contains("placeholder") || v.len() < 50
        };
        let mut string_sessions: Vec<String> = get_str("STRING_SESSIONS")
            .split(|c: char| c == ',' || c.is_whitespace())
            .map(|s| s.trim().trim_matches('"').trim_matches('\'').to_string())
            .filter(|s| !s.is_empty() && !is_placeholder(s))
            .collect();
        string_sessions.sort();
        string_sessions.dedup();
        if string_sessions.is_empty() {
            for key in [
                "STRING_SESSION",
                "STRING_SESSION1",
                "STRING_SESSION2",
                "STRING_SESSION3",
                "STRING_SESSION4",
                "STRING_SESSION5",
                "STRING1",
                "STRING2",
            ] {
                if let Some(s) = get_opt(key) {
                    if !is_placeholder(&s) && !string_sessions.contains(&s) {
                        string_sessions.push(s);
                    }
                }
            }
        }

        // DURATION_LIMIT is MINUTES. Old templates shipped 5400 (seconds for
        // 90 min), which silently became a 90-HOUR limit; normalize that.
        let normalize_mins = |v: u64| -> u64 {
            if v >= 1000 { (v / 60).max(1) } else if v == 0 { 90 } else { v }
        };
        let duration_limit_min = normalize_mins(get_u64("DURATION_LIMIT", 90));
        let song_download_duration_min =
            normalize_mins(get_u64("SONG_DOWNLOAD_DURATION_LIMIT", 90));

        let support_channel = get_opt("SUPPORT_CHANNEL")
            .unwrap_or_else(|| "https://t.me/aoinetwork".to_string());
        let support_group = get_opt("SUPPORT_GROUP")
            .unwrap_or_else(|| "https://t.me/aoidevchat".to_string());
        let github_repo = get_opt("GITHUB_REPO")
            .unwrap_or_else(|| "https://github.com/TEAMAOI/AoiTgMuiscBot".to_string());
        let upstream_repo = get_opt("UPSTREAM_REPO").unwrap_or_else(|| github_repo.clone());

        // Cosmetic links must never kill startup: accept @name, t.me/name and
        // owner/repo slugs (the `start` script uses GITHUB_REPO as a slug).
        let normalize_link = |url: &str, github: bool| -> String {
            let u = url.trim();
            if u.starts_with("http://") || u.starts_with("https://") {
                u.to_string()
            } else if let Some(name) = u.strip_prefix('@') {
                format!("https://t.me/{name}")
            } else if github && u.matches('/').count() == 1 && !u.contains('.') {
                format!("https://github.com/{u}")
            } else if u.starts_with("t.me/") || u.starts_with("github.com/") {
                format!("https://{u}")
            } else {
                u.to_string()
            }
        };
        let support_channel = normalize_link(&support_channel, false);
        let support_group = normalize_link(&support_group, false);
        let github_repo = normalize_link(&github_repo, true);
        let upstream_repo = normalize_link(&upstream_repo, true);

        if string_sessions.is_empty() {
            tracing::warn!("STRING_SESSIONS is empty/invalid — assistant CANNOT join voice chats. Set a Pyrogram v2 string session.");
        }
        if owner_ids.is_empty() {
            tracing::warn!("OWNER_ID is empty — owner/sudo commands will be unavailable.");
        }
        if logger_id == 0 {
            tracing::warn!("LOGGER_ID is not set (0) — log group messages disabled.");
        }

        Ok(Self {
            api_id,
            api_hash,
            bot_token,
            mongo_db_uri,
            mongo_db_name,
            logger_id,
            logger_thread_id,
            owner_ids,
            string_sessions,
            assistant_workers: get_usize("ASSISTANT_WORKERS", 4).max(1),
            assistant_max_transmissions: get_usize("ASSISTANT_MAX_TRANSMISSIONS", 2).max(1),
            duration_limit_min,
            duration_limit_secs: duration_limit_min.saturating_mul(60),
            song_download_duration_min,
            song_download_duration_secs: song_download_duration_min.saturating_mul(60),
            cleanmode_delete_mins: get_u64("CLEANMODE_MINS", 5),
            video_stream_limit: get_usize("VIDEO_STREAM_LIMIT", 5),
            server_playlist_limit: get_usize("SERVER_PLAYLIST_LIMIT", 235),
            playlist_fetch_limit: get_usize("PLAYLIST_FETCH_LIMIT", 255),
            tg_audio_filesize_limit: get_u64("TG_AUDIO_FILESIZE_LIMIT", 1_073_741_824),
            tg_video_filesize_limit: get_u64("TG_VIDEO_FILESIZE_LIMIT", 1_073_741_824),
            youtube_download_edit_sleep: get_u64("YOUTUBE_EDIT_SLEEP", 3),
            telegram_download_edit_sleep: get_u64("TELEGRAM_EDIT_SLEEP", 5),
            instant_play: get_bool("INSTANT_PLAY", true),
            vote_skip_limit: get_usize("VOTE_SKIP_LIMIT", 3).max(1),
            proxy_url: get_opt("PROXY_URL"),
            yt_cookies: get_opt("YT_COOKIES"),
            media_api_url: get_opt("MEDIA_API_URL")
                .unwrap_or_else(|| "https://www.aoinetwork.in".to_string())
                .trim_end_matches('/')
                .to_string(),
            media_api_key: get_opt("MEDIA_API_KEY").filter(|k| !k.to_ascii_lowercase().contains("your_") && k != "aoi_music_..."),
            live_api_url: get_opt("LIVE_API_URL"),
            live_api_key: get_opt("LIVE_API_KEY"),
            vc_lyrics: get_bool("VC_LYRICS", true),
            vc_lyrics_title: get_bool("VC_LYRICS_TITLE", true),
            vc_lyrics_message: get_bool("VC_LYRICS_MESSAGE", false),
            vc_lyrics_notes: get_bool("VC_LYRICS_NOTES", true),
            vc_lyrics_notes_sec: get_u64("VC_LYRICS_NOTES_SEC", 30),
            vc_lyrics_gap_sec: get_u64("VC_LYRICS_GAP_SEC", 8),
            vc_lyrics_min_sec: get_u64("VC_LYRICS_MIN_SEC", 2),
            vc_lyrics_lang: get_opt("VC_LYRICS_LANG")
                .unwrap_or_else(|| "auto".to_string())
                .to_ascii_lowercase(),
            spotify_client_id: get_opt("SPOTIFY_CLIENT_ID"),
            spotify_client_secret: get_opt("SPOTIFY_CLIENT_SECRET"),
            private_bot_mode: get_bool("PRIVATE_BOT_MODE", false),
            set_cmds: get_bool("SET_CMDS", true),
            auto_leaving_assistant: get_bool("AUTO_LEAVING_ASSISTANT", false),
            auto_leave_assistant_time: get_u64("ASSISTANT_LEAVE_TIME", 5800),
            extra_plugins: get_bool("EXTRA_PLUGINS", false),
            extra_plugins_repo: get_opt("EXTRA_PLUGINS_REPO"),
            extra_plugins_folder: get_opt("EXTRA_PLUGINS_FOLDER")
                .unwrap_or_else(|| "plugins".to_string()),
            support_channel,
            support_group,
            privacy_link: get_opt("PRIVACY_LINK")
                .unwrap_or_else(|| "https://telegra.ph".to_string()),
            github_repo,
            upstream_repo,
            upstream_branch: get_opt("UPSTREAM_BRANCH").unwrap_or_else(|| "main".to_string()),
            git_token: get_opt("GIT_TOKEN"),
            aoi_hosting_url: get_opt("AOI_HOSTING_URL")
                .unwrap_or_else(|| "https://www.aoinetwork.in".to_string())
                .trim_end_matches('/')
                .to_string(),
            aoi_hosting_api_key: get_opt("AOI_HOSTING_API_KEY"),
            aoi_hosting_app_name: get_opt("AOI_HOSTING_APP_NAME"),
            heroku_api_key: get_opt("HEROKU_API_KEY"),
            heroku_app_name: get_opt("HEROKU_APP_NAME"),
            service_name: get_opt("SERVICE_NAME"),
            web_port: get_str("PORT").parse::<u16>().unwrap_or(8080),
            start_img_url: get_opt("START_IMG_URL").unwrap_or_else(|| {
                "https://i.ibb.co/VrbBW39/file-00000000fc9c8208a9c65e000748c4d3.png".to_string()
            }),
            ping_img_url: get_opt("PING_IMG_URL").unwrap_or_else(|| {
                "https://i.ibb.co/VrbBW39/file-00000000fc9c8208a9c65e000748c4d3.png".to_string()
            }),
            playlist_img_url: get_opt("PLAYLIST_IMG_URL").unwrap_or_else(|| {
                "https://i.ibb.co/VrbBW39/file-00000000fc9c8208a9c65e000748c4d3.png".to_string()
            }),
            global_img_url: get_opt("GLOBAL_IMG_URL").unwrap_or_else(|| {
                "https://i.ibb.co/VrbBW39/file-00000000fc9c8208a9c65e000748c4d3.png".to_string()
            }),
            stats_img_url: get_opt("STATS_IMG_URL").unwrap_or_else(|| {
                "https://i.ibb.co/VrbBW39/file-00000000fc9c8208a9c65e000748c4d3.png".to_string()
            }),
            telegram_audio_url: get_opt("TELEGRAM_AUDIO_URL").unwrap_or_else(|| {
                "https://te.legra.ph/file/3d130381bf5945c139023.jpg".to_string()
            }),
            telegram_video_url: get_opt("TELEGRAM_VIDEO_URL").unwrap_or_else(|| {
                "https://te.legra.ph/file/d3663021fb51e14a84aa9.jpg".to_string()
            }),
            stream_img_url: get_opt("STREAM_IMG_URL").unwrap_or_else(|| {
                "https://te.legra.ph/file/248e6858de3f2e37393c1.jpg".to_string()
            }),
            soundcloud_img_url: get_opt("SOUNDCLOUD_IMG_URL").unwrap_or_else(|| {
                "https://te.legra.ph/file/1b78431fe8de0e497c188.jpg".to_string()
            }),
            youtube_img_url: get_opt("YOUTUBE_IMG_URL").unwrap_or_else(|| {
                "https://te.legra.ph/file/98622051acad1988886be.jpg".to_string()
            }),
            spotify_artist_img_url: get_opt("SPOTIFY_ARTIST_IMG_URL").unwrap_or_else(|| {
                "https://te.legra.ph/file/c03f25028fa248401d519.jpg".to_string()
            }),
            spotify_album_img_url: get_opt("SPOTIFY_ALBUM_IMG_URL").unwrap_or_else(|| {
                "https://te.legra.ph/file/9fe24bde84b1d31f685a9.jpg".to_string()
            }),
            spotify_playlist_img_url: get_opt("SPOTIFY_PLAYLIST_IMG_URL").unwrap_or_else(|| {
                "https://te.legra.ph/file/7345db59ab5d2c5cb142a.jpg".to_string()
            }),
        })
    }

    pub fn is_owner(&self, user_id: u64) -> bool {
        self.owner_ids.contains(&user_id)
    }
}

pub fn parse_u64_list(raw: &str) -> Vec<u64> {
    raw.replace(',', " ")
        .split_whitespace()
        .filter_map(|s| s.parse::<u64>().ok())
        .collect()
}

pub fn time_to_seconds(time_str: &str) -> u64 {
    time_str
        .split(':')
        .rev()
        .enumerate()
        .filter_map(|(i, part)| part.trim().parse::<u64>().ok().map(|v| v * 60u64.pow(i as u32)))
        .sum()
}

pub fn seconds_to_time(seconds: u64) -> String {
    let hours = seconds / 3600;
    let mins = (seconds % 3600) / 60;
    let secs = seconds % 60;
    if hours > 0 {
        format!("{hours:02}:{mins:02}:{secs:02}")
    } else {
        format!("{mins:02}:{secs:02}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn loads_all_env_vars_and_redacts_secrets() {
        let mut map = HashMap::new();
        map.insert("API_ID", "123456");
        map.insert("API_HASH", "super_secret_hash");
        map.insert("BOT_TOKEN", "99999:AA_SECRET_TOKEN");
        map.insert("MONGO_DB_URI", "mongodb://localhost:27017");
        map.insert("OWNER_ID", "111, 222 333");
        map.insert("LOGGER_ID", "-1001234567890");
        map.insert("LOGGER_THREAD_ID", "78");
        map.insert("STRING_SESSIONS", "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA, BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB");
        map.insert("MEDIA_API_KEY", "aoi_music_secret");

        let cfg = AppConfig::from_lookup(|k| map.get(k).map(|v| (*v).to_string())).unwrap();
        assert_eq!(cfg.api_id, 123456);
        assert_eq!(cfg.logger_thread_id, Some(78));
        assert_eq!(cfg.mongo_db_name, "queen");
        assert_eq!(cfg.owner_ids, vec![111, 222, 333]);
        assert_eq!(cfg.string_sessions.len(), 2);
        assert_eq!(cfg.duration_limit_min, 90);
        assert_eq!(cfg.duration_limit_secs, 5400);
        assert_eq!(cfg.media_api_url, "https://www.aoinetwork.in");

        let dbg = format!("{cfg:?}");
        assert!(!dbg.contains("super_secret_hash"));
        assert!(!dbg.contains("AA_SECRET_TOKEN"));
        assert!(!dbg.contains("aoi_music_secret"));
    }

    #[test]
    fn time_conversion_roundtrip() {
        assert_eq!(time_to_seconds("03:45"), 225);
        assert_eq!(time_to_seconds("1:02:03"), 3723);
        assert_eq!(seconds_to_time(225), "03:45");
        assert_eq!(seconds_to_time(3723), "01:02:03");
    }
}
