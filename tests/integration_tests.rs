//! Integration tests for AoiTgMusicBot (Rust Edition).
//!
//! Offline tests run automatically via `cargo test`.
//! Live Telegram & MongoDB tests are marked `#[ignore]` and run with:
//! `cargo test -- --ignored` once `.env` contains live credentials.

use aoitgmusicbot::config::AppConfig;
use aoitgmusicbot::core::database::Database;
use aoitgmusicbot::core::media_api::AoiMusicApi;
use aoitgmusicbot::core::music::{LoopMode, QueueManager, QueuedTrack, StreamKind};
use aoitgmusicbot::core::voice::VoiceEngine;
use aoitgmusicbot::utils::i18n::I18n;
use aoitgmusicbot::utils::premium_emoji::{format_now_playing_card, PREMIUM_EMOJIS};

#[tokio::test]
async fn end_to_end_offline_music_pipeline() {
    let i18n = I18n::load("strings").expect("load strings");
    assert_eq!(i18n.resolve_command_key("play"), Some("PLAY_COMMAND"));
    assert_eq!(PREMIUM_EMOJIS.len(), 150);

    let qm = QueueManager::new();
    let voice = VoiceEngine::new();
    let track = QueuedTrack {
        id: "dQw4w9WgXcQ".into(),
        title: "Test Track".into(),
        duration_secs: 212,
        duration_label: "03:32".into(),
        stream_url: "https://example.com/stream.mp3".into(),
        source_url: Some("https://youtu.be/dQw4w9WgXcQ".into()),
        thumbnail: None,
        kind: StreamKind::Audio,
        requested_by: "Tester".into(),
        requested_by_id: 12345,
        position_secs: 0,
    };

    assert_eq!(qm.enqueue(-100999, track.clone(), false).unwrap(), 0);
    voice.join_call(-100999, 1, track).await.unwrap();
    assert_eq!(voice.active_voice_chats().len(), 1);

    voice.pause_stream(-100999).await.unwrap();
    voice.resume_stream(-100999).await.unwrap();
    voice.mute_stream(-100999, true).await.unwrap();
    voice.seek_stream(-100999, 45).await.unwrap();

    qm.set_loop(-100999, LoopMode::Single(1));
    assert_eq!(qm.advance(-100999).unwrap().id, "dQw4w9WgXcQ");

    let card = format_now_playing_card("Test Track", "03:32", "Tester", "Audio", None);
    assert!(card.contains("6066500426377732551"));

    voice.stop_stream(-100999).await.unwrap();
    assert!(voice.active_voice_chats().is_empty());
}

#[tokio::test]
#[ignore = "Requires live MONGO_DB_URI in .env"]
async fn live_mongodb_connectivity_and_schema() {
    let cfg = AppConfig::from_env().expect("load .env");
    let db = Database::connect(&cfg.mongo_db_uri, &cfg.mongo_db_name)
        .await
        .expect("connect to MongoDB");
    assert!(db.is_connected().await);
}

#[tokio::test]
#[ignore = "Requires live MEDIA_API_URL / MEDIA_API_KEY in .env"]
async fn live_aoi_music_api_health() {
    let cfg = AppConfig::from_env().expect("load .env");
    let api = AoiMusicApi::new(cfg.media_api_url, cfg.media_api_key);
    assert!(api.check().await);
}
