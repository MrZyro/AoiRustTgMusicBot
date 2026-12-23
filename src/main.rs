//! AoiTgMusicBot (100% Rust Edition) — Production Entry Point.

use anyhow::Result;
use aoitgmusicbot::config::AppConfig;
use aoitgmusicbot::core::database::Database;
use aoitgmusicbot::core::media_api::AoiMusicApi;
use aoitgmusicbot::core::music::QueueManager;
use aoitgmusicbot::core::userbot::AssistantManager;
use aoitgmusicbot::core::voice::VoiceEngine;
use aoitgmusicbot::core::{AppState, BotInfo};
use aoitgmusicbot::platforms::Platforms;
use aoitgmusicbot::utils::i18n::I18n;
use aoitgmusicbot::utils::permissions::init_logging;
use aoitgmusicbot::utils::rich_msg::TgRichClient;
use aoitgmusicbot::utils::rich_panels::PanelManager;
use aoitgmusicbot::web::{serve as serve_web, WebState};
use std::sync::{Arc, RwLock};
use std::time::Instant;
use tokio_util::sync::CancellationToken;
use tracing::{info, warn};

#[tokio::main]
async fn main() -> Result<()> {
    init_logging();
    let started_at = Instant::now();
    info!("Starting AoiTgMusicBot...");

    let config = AppConfig::from_env()?;
    info!("Loaded configuration: {:?}", config);

    match VoiceEngine::verify_ffmpeg().await {
        Ok(ver) => info!("FFmpeg ready: {ver}"),
        Err(e) => warn!("FFmpeg not found on PATH ({e}); audio/video streaming requires ffmpeg"),
    }

    let i18n = I18n::load("strings").unwrap_or_else(|e| {
        warn!("Could not load strings/ directory ({e}); using built-in defaults");
        I18n::default()
    });
    info!("Loaded {} localization languages", i18n.langs.len());

    let db = Database::connect(&config.mongo_db_uri, &config.mongo_db_name).await?;
    info!("Connected to MongoDB database `{}`", config.mongo_db_name);
    // Hydrate sudo/gban/auth/autoplay/etc. caches — without this every
    // restart silently wiped them even though they were saved in Mongo.
    db.load_caches().await;

    let media_api = AoiMusicApi::new(config.media_api_url.clone(), config.media_api_key.clone());
    if media_api.check().await {
        info!("AoiMusic Media API is healthy at {}", config.media_api_url);
    } else {
        warn!("AoiMusic Media API unreachable at {} — fallback paths active", config.media_api_url);
    }

    let assistants = AssistantManager::from_sessions(&config.string_sessions);
    assistants.connect_all(config.api_id.max(0) as u32, &config.api_hash).await;
    info!(
        "Assistant pool initialized: {} total, {} connected/authorized",
        assistants.count(),
        assistants.healthy_count()
    );
    if assistants.healthy_count() == 0 {
        tracing::error!(
            "NO assistant is connected — /play will fail. Check STRING_SESSIONS / API_ID / API_HASH (session revoked?)"
        );
    }
    if config.media_api_key.is_none() {
        warn!("MEDIA_API_KEY is not set — song resolution will likely fail with 401. Set it from your aoinetwork.in dashboard.");
    }

    let mut platforms = Platforms::new(
        media_api.clone(),
        config.spotify_client_id.clone(),
        config.spotify_client_secret.clone(),
        config.proxy_url.clone(),
        config.yt_cookies.clone(),
        config.tg_audio_filesize_limit,
        config.tg_video_filesize_limit,
    );

    // Localization wiring: panels/voice follow each chat's language;
    // platforms resolve English keys (no chat context on that path).
    let i18n_arc = Arc::new(i18n.clone());
    platforms.attach_i18n(Arc::clone(&i18n_arc));

    let voice = VoiceEngine::new();
    voice.attach_i18n(Arc::clone(&i18n_arc), db.clone());
    let queue = QueueManager::new();
    let db_for_autoplay = db.clone();
    let db_for_autoend = db.clone();
    voice.attach_autoend_fn(std::sync::Arc::new(move || {
        db_for_autoend.setting_bool(0, "autoend", false)
    }));
    voice.attach_runtime(
        assistants.clone(),
        media_api.clone(),
        queue.clone(),
        platforms.clone(),
        Arc::new(move |cid| db_for_autoplay.is_autoplay(cid)),
    );

    let tg_rich = TgRichClient::new(config.bot_token.clone());
    let panels = PanelManager::new().with_i18n(i18n_arc, db.clone());

    voice.attach_player(panels.clone(), tg_rich.clone());

    // Start 18s live progress-bar ticker matching `AoiMusic/utils/rich_panels.py`
    let db_for_ticker = db.clone();
    panels.clone().spawn_live_ticker(
        tg_rich.clone(),
        queue.clone(),
        Arc::new(move |cid| db_for_ticker.is_autoplay(cid)),
    );

    let state = Arc::new(AppState {
        config: config.clone(),
        db,
        i18n,
        media_api,
        platforms,
        queue,
        assistants,
        voice: voice.clone(),
        tg_rich,
        panels,
        bot_info: Arc::new(RwLock::new(BotInfo::default())),
        started_at,
    });

    let shutdown = CancellationToken::new();

    // Start Axum health & metrics server in background
    let web_state = Arc::new(WebState {
        started_at,
        voice: voice.clone(),
    });
    let web_shutdown = shutdown.clone();
    let web_port = config.web_port;
    let web_task = tokio::spawn(async move {
        if let Err(e) = serve_web(web_port, web_state, web_shutdown).await {
            warn!("Axum web server exited with error: {e}");
        }
    });

    // Run Teloxide Bot API dispatcher (handles Ctrl+C / SIGTERM cleanly)
    let bot_res = aoitgmusicbot::core::bot::run_bot(Arc::clone(&state)).await;

    info!("Shutting down background tasks...");
    shutdown.cancel();
    let _ = web_task.await;

    bot_res
}
