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
    // No assistant attached in tests: join MUST fail loudly instead of
    // faking an active call (this fake success hid the "assistant never
    // joins VC" bug).
    assert!(voice.join_call(-100999, 1, track.clone()).await.is_err());
    assert!(voice.active_voice_chats().is_empty());
    // Assistant index 0 (the old /play bug) must also not fake success.
    assert!(voice.join_call(-100999, 0, track).await.is_err());
    assert!(voice.pause_stream(-100999).await.is_err());

    qm.set_loop(-100999, LoopMode::Single(1));
    assert_eq!(qm.advance(-100999).unwrap().id, "dQw4w9WgXcQ");

    let card = format_now_playing_card("Test Track", "03:32", "Tester", "Audio", None);
    assert!(card.contains("6066500426377732551"));

    let _ = voice.stop_stream(-100999).await;
    assert!(voice.active_voice_chats().is_empty());

    // Force-play replaces current instead of replaying it next.
    let mut t2 = qm.current(-100999).unwrap();
    t2.id = "force1".into();
    assert_eq!(qm.enqueue(-100999, t2, true).unwrap(), 0);
    assert_eq!(qm.list(-100999).len(), 1);
    assert_eq!(qm.current(-100999).unwrap().id, "force1");
    // Rollback after failed join removes the head track.
    assert!(qm.remove_track(-100999, "force1"));
    assert!(qm.list(-100999).is_empty());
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
