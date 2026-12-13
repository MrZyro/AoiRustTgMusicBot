//! AoiTgMusicBot (100% Rust Edition) — Production Entry Point.

use anyhow::Result;
use aoitgmusicbot::config::AppConfig;
use aoitgmusicbot::core::database::Database;
use aoitgmusicbot::core::media_api::AoiMusicApi;
use aoitgmusicbot::core::music::QueueManager;
use aoitgmusicbot::core::userbot::AssistantManager;
use aoitgmusicbot::core::voice::VoiceEngine;
use aoitgmusicbot::core::AppState;
use aoitgmusicbot::platforms::Platforms;
use aoitgmusicbot::utils::i18n::I18n;
use aoitgmusicbot::utils::permissions::init_logging;
use aoitgmusicbot::web::{serve as serve_web, WebState};
use std::sync::Arc;
use std::time::Instant;
use tokio_util::sync::CancellationToken;
use tracing::{info, warn};

#[tokio::main]
async fn main() -> Result<()> {
    init_logging();
    let started_at = Instant::now();
    info!("Starting AoiTgMusicBot (100% Rust Edition)...");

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

    let media_api = AoiMusicApi::new(config.media_api_url.clone(), config.media_api_key.clone());
    if media_api.check().await {
        info!("AoiMusic Media API is healthy at {}", config.media_api_url);
    } else {
        warn!("AoiMusic Media API unreachable at {} — fallback paths active", config.media_api_url);
    }

    let assistants = AssistantManager::from_sessions(&config.string_sessions);
    assistants.connect_all(config.api_id.max(0) as u32, &config.api_hash).await;
    info!(
        "Assistant pool initialized: {} total, {} decoded/healthy",
        assistants.count(),
        assistants.healthy_count()
    );

    let platforms = Platforms::new(
        media_api.clone(),
        config.spotify_client_id.clone(),
        config.spotify_client_secret.clone(),
        config.proxy_url.clone(),
        config.yt_cookies.clone(),
        config.tg_audio_filesize_limit,
        config.tg_video_filesize_limit,
    );

    let voice = VoiceEngine::new();
    let queue = QueueManager::new();
    voice.attach_runtime(assistants.clone(), media_api.clone(), queue.clone());

    let state = Arc::new(AppState {
        config: config.clone(),
        db,
        i18n,
        media_api,
        platforms,
        queue,
        assistants,
        voice: voice.clone(),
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
