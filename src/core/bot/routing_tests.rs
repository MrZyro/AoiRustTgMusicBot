//! Offline dispatcher paths with only the Telegram HTTP boundary mocked.
use super::*;
use crate::config::AppConfig;
use crate::core::database::Database;
use crate::core::media_api::AoiMusicApi;
use crate::core::music::{QueueManager, QueuedTrack, StreamKind};
use crate::core::userbot::AssistantManager;
use crate::core::voice::VoiceEngine;
use crate::platforms::Platforms;
use crate::utils::{i18n::I18n, rich_msg::TgRichClient, rich_panels::PanelManager};
use serde_json::{json, Value};
use wiremock::{
    matchers::{path, path_regex},
    Mock, MockServer, ResponseTemplate,
};

fn setup(server: &MockServer) -> (Bot, Arc<AppState>) {
    let config = AppConfig::from_lookup(|key| {
        Some(
            match key {
                "BOT_TOKEN" => "123:test",
                "API_ID" => "123",
                "API_HASH" => "test",
                "MONGO_DB_URI" => "mongodb://localhost",
                "OWNER_ID" => "9876",
                "LOGGER_ID" => "-100999",
                "LOGGER_THREAD_ID" => "42",
                _ => return None,
            }
            .to_owned(),
        )
    })
    .unwrap();
    let bot = Bot::new(&config.bot_token).set_api_url(server.uri().parse().unwrap());
    let media_api = AoiMusicApi::new(server.uri(), None);
    let platforms = Platforms::new(media_api.clone(), None, None, None, None, 0, 0);
    let queue = QueueManager::new();
    let assistants = AssistantManager::from_sessions(&[]);
    let voice = VoiceEngine::new();
    voice.attach_runtime(
        assistants.clone(),
        media_api.clone(),
        queue.clone(),
        platforms.clone(),
        Arc::new(|_| true),
    );
    let state = Arc::new(AppState {
        config,
        media_api,
        platforms,
        queue,
        assistants,
        voice,
        db: Database::in_memory(),
        i18n: I18n::load("strings").unwrap(),
        tg_rich: TgRichClient::mock(server),
        panels: PanelManager::new(),
        bot_info: Default::default(),
        started_at: Instant::now(),
    });
    (bot, state)
}

fn message(text: &str) -> Message {
    serde_json::from_value(json!({
        "message_id": 99, "date": 1700000000,
        "chat": {"id":-100123, "type":"supergroup","title":"A & B"},
        "from": {"id": 4321, "is_bot":false,"first_name":"User"},
        "text": text
    }))
    .unwrap()
}

#[tokio::test]
async fn known_commands_reach_logger_without_arguments_and_toggle_is_respected() {
    let server = MockServer::start().await;
    let (bot, state) = setup(&server);
    let audit = AuditLog::start(state.clone());
    for (endpoint, count) in [("/sendRichMessage", 2), ("/sendMessage", 1)] {
        Mock::given(path(endpoint))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"ok":true, "result":{"message_id":10}})),
            )
            .expect(count)
            .mount(&server)
            .await;
    }
    handle_message(
        bot.clone(),
        message("/id secret-argument"),
        state.clone(),
        audit.clone(),
    )
    .await
    .unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        while server.received_requests().await.unwrap().len() < 2 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let requests = server.received_requests().await.unwrap();
    let log = requests[1].body_json::<Value>().unwrap();
    assert_eq!(log["chat_id"], -100999);
    assert_eq!(log["message_thread_id"], 42);
    assert!(log["text"].as_str().unwrap().contains("/id"));
    assert!(!log.to_string().contains("secret-argument"));
    state.db.set_setting(0, "logger", "false");
    assert!(!state.logger_enabled());
    handle_message(bot, message("/locks"), state, audit)
        .await
        .unwrap();
}

#[tokio::test]
async fn url_lock_is_enforced_on_edits_without_antiedit() {
    let server = MockServer::start().await;
    let (bot, state) = setup(&server);
    let msg = message("edited https://example.com/");
    let id = msg.chat.id.0;
    admin_cache().insert((id, 4321), (false, Instant::now()));
    state.db.set_lock(id, "url", true).await.unwrap();
    Mock::given(path_regex("(?i)/deleteMessage$"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"ok":true,"result":true})))
        .expect(1)
        .mount(&server)
        .await;
    handle_edited_message(bot.clone(), msg.clone(), state.clone())
        .await
        .unwrap();
    state.db.set_lock(id, "url", false).await.unwrap();
    handle_edited_message(bot, msg, state).await.unwrap();
    clear_admin_cache(id);
}

#[tokio::test]
async fn senderless_vc_end_also_clears_a_linked_channel_during_maintenance() {
    let server = MockServer::start().await;
    let (bot, state) = setup(&server);
    state
        .db
        .maintenance_mode
        .store(true, std::sync::atomic::Ordering::Relaxed);
    let audit = AuditLog::start(state.clone());
    for kind in ["supergroup", "channel"] {
        let msg: Message = serde_json::from_value(json!({
            "message_id": 1, "date": 1700000000,
            "chat":{"id":-100789, "type":kind, "title":"Test"},
            "video_chat_ended":{"duration":37}
        }))
        .unwrap();
        let mut update = Update {
            id: teloxide::types::UpdateId(42),
            kind: UpdateKind::Message(message("/play")),
        };
        assert_eq!(update_key(&update), Some(ChatId(-100123)));
        update.kind = if kind == "supergroup" {
            UpdateKind::Message(msg.clone())
        } else {
            UpdateKind::ChannelPost(msg.clone())
        };
        assert_eq!(update_key(&update), None);
        let pending = state.voice.session_token(-100789);
        state
            .queue
            .enqueue(
                -100789,
                QueuedTrack {
                    id: "one".into(),
                    title: "Track".into(),
                    stream_url: "example".into(),
                    source_url: None,
                    thumbnail: None,
                    duration_secs: 1,
                    duration_label: "1s".into(),
                    position_secs: 0,
                    kind: StreamKind::Audio,
                    requested_by: "Test".into(),
                    requested_by_id: 1,
                },
                false,
            )
            .unwrap();
        if kind == "supergroup" {
            handle_message(bot.clone(), msg, state.clone(), audit.clone())
                .await
                .unwrap();
        } else {
            handle_channel_post(msg, state.clone()).await.unwrap();
        }
        assert!(pending.is_cancelled());
        assert!(state.queue.current(-100789).is_none());
    }
}

#[tokio::test]
async fn rich_callback_without_text_keeps_the_original_chat_and_message() {
    let server = MockServer::start().await;
    let (bot, state) = setup(&server);
    let query: CallbackQuery = serde_json::from_value(json!({
        "id": "button-1", "chat_instance": "123", "data": "close",
        "from": {"id": 4321, "is_bot":false, "first_name":"User"},
        "message": {
            "message_id": 87, "date": 1700000000,
            "chat": {"id":4321, "type":"private","first_name":"User"},
            "from": {"id": 123, "is_bot":true, "first_name":"Bot"},
            "rich_message": {"blocks":[]}
        }
    }))
    .unwrap();
    for method in ["/deleteMessage", "/answerCallbackQuery"] {
        Mock::given(path(method))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({"ok":true,"result":true})),
            )
            .expect(1)
            .mount(&server)
            .await;
    }
    handle_callback(bot, query, state).await.unwrap();
    let requests = server.received_requests().await.unwrap();
    let deletion = requests[0].body_json::<Value>().unwrap();
    assert_eq!(deletion["chat_id"], 4321);
    assert_eq!(deletion["message_id"], 87);
}

#[tokio::test]
async fn logger_on_requires_a_successful_delivery_probe() {
    for ok in [false, true] {
        let server = MockServer::start().await;
        let (bot, state) = setup(&server);
        state.db.set_setting(0, "logger", "false");
        let mut msg = message("/logger on");
        msg.from.as_mut().unwrap().id = UserId(9876);
        let probe = if ok {
            ResponseTemplate::new(200).set_body_json(json!({"ok":true,"result":{"message_id":9}}))
        } else {
            ResponseTemplate::new(403)
                .set_body_json(json!({"ok":false,"error_code":403,"description":"Forbidden"}))
        };
        Mock::given(path("/sendMessage"))
            .respond_with(probe)
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(path_regex("(?i)/bot[^/]+/sendMessage$"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"ok":true, "result": message("reply")})),
            )
            .expect(1)
            .mount(&server)
            .await;
        let audit = AuditLog::start(state.clone());
        handle_message(bot, msg, state.clone(), audit)
            .await
            .unwrap();
        assert_eq!(state.logger_enabled(), ok);
    }
}
