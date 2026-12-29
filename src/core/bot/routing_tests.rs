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
        Arc::new(|_| false),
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
        PlaybackCommands::default(),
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
    handle_message(
        bot,
        message("/locks"),
        state,
        audit,
        PlaybackCommands::default(),
    )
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
            handle_message(
                bot.clone(),
                msg,
                state.clone(),
                audit.clone(),
                PlaybackCommands::default(),
            )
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
    handle_callback(bot, query, state, PlaybackCommands::default())
        .await
        .unwrap();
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
        handle_message(bot, msg, state.clone(), audit, PlaybackCommands::default())
            .await
            .unwrap();
        assert_eq!(state.logger_enabled(), ok);
    }
}

async fn feedback_server() -> (MockServer, Bot, Arc<AppState>, PlaybackCommands) {
    let server = MockServer::start().await;
    let (bot, state) = setup(&server);
    state.db.set_setting(0, "logger", "false");
    state.db.nonadmin_cache.insert(-100123, true);
    Mock::given(path("/sendMessage"))
        .respond_with(|request: &wiremock::Request| {
            let body = request.body_json::<Value>().unwrap();
            let id = body["reply_parameters"]["message_id"].as_i64().unwrap();
            ResponseTemplate::new(200)
                .set_body_json(json!({"ok":true,"result":{"message_id":id+1000}}))
        })
        .mount(&server)
        .await;
    (server, bot, state, PlaybackCommands::default())
}

async fn allow_edits(server: &MockServer) {
    Mock::given(path("/editMessageText"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"ok":true, "result":{"message_id":1099}})),
        )
        .mount(server)
        .await;
}

async fn dispatch_music(
    bot: &Bot,
    state: &Arc<AppState>,
    commands: &PlaybackCommands,
    id: i32,
    text: &str,
) {
    let mut msg = message(text);
    msg.id = teloxide::types::MessageId(id);
    handle_message(
        bot.clone(),
        msg,
        state.clone(),
        AuditLog::start(state.clone()),
        commands.clone(),
    )
    .await
    .unwrap();
}

async fn wait_for_feedback(commands: &PlaybackCommands) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while !commands.idle() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("music command did not finish");
}

async fn replies(server: &MockServer) -> Vec<Value> {
    server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| matches!(r.url.path(), "/sendMessage" | "/editMessageText"))
        .map(|r| r.body_json::<Value>().unwrap())
        .collect()
}

#[tokio::test]
async fn skip_acknowledged_while_play_is_blocked_and_executed_after_enqueue() {
    let (server, bot, state, commands) = feedback_server().await;
    allow_edits(&server).await;
    crate::core::voice::tests::fake_call(&state.voice, -100123);
    // A local error response models an unavailable queued track.
    Mock::given(path("/bad.mp3"))
        .respond_with(ResponseTemplate::new(404))
        .expect(1)
        .mount(&server)
        .await;
    let lock = state.voice.transition(-100123).await;
    let play = format!("/play {}/bad.mp3", server.uri());
    tokio::time::timeout(Duration::from_secs(2), async {
        dispatch_music(&bot, &state, &commands, 1, &play).await;
        dispatch_music(&bot, &state, &commands, 2, "/skip").await;
    })
    .await
    .expect("the dispatcher must accept /skip before /play finishes");
    let pending = replies(&server).await;
    assert_eq!(pending.len(), 2);
    assert!(pending[0]["text"].as_str().unwrap().contains("Searching"));
    assert!(pending[1]["text"]
        .as_str()
        .unwrap()
        .contains("/skip received"));
    assert_eq!(pending[1]["reply_parameters"]["message_id"], 2);
    drop(lock);
    wait_for_feedback(&commands).await;
    let out = replies(&server).await;
    assert_eq!(out[2]["message_id"], 1001);
    assert!(out[2]["rich_message"]["html"]
        .as_str()
        .unwrap()
        .contains("Added to queue at #1"));
    assert_eq!(out[3]["message_id"], 1002);
    assert_eq!(out[3]["text"], state.i18n.get("en", "music_skipping"));
    assert_eq!(out[4]["text"], state.i18n.get("en", "music_skip_failed"));
    assert!(!state.voice.is_active(-100123));
}

#[tokio::test]
async fn stop_interrupts_work_and_queued_skip_cannot_restart_playback() {
    let (server, bot, state, commands) = feedback_server().await;
    allow_edits(&server).await;
    let lock = state.voice.transition(-100123).await;
    let session = state.voice.session_token(-100123);
    dispatch_music(
        &bot,
        &state,
        &commands,
        11,
        "/play https://example.invalid/test.mp3",
    )
    .await;
    dispatch_music(&bot, &state, &commands, 12, "/skip").await;
    let stop = dispatch_music(&bot, &state, &commands, 13, "/stop");
    let unblock = async {
        tokio::time::timeout(Duration::from_secs(2), session.cancelled())
            .await
            .unwrap();
        drop(lock);
    };
    tokio::join!(stop, unblock);
    wait_for_feedback(&commands).await;
    let out = replies(&server).await;
    for id in [1011, 1012] {
        assert!(
            out.iter()
                .any(|r| r["message_id"] == id
                    && r["text"] == state.i18n.get("en", "music_cancelled"))
        );
    }
    assert!(
        out.iter()
            .any(|r| r["message_id"] == 1013
                && r["text"].as_str().unwrap().contains("Playback ended"))
    );
    assert!(!state.voice.is_active(-100123));
}

#[tokio::test]
async fn deleted_progress_message_gets_a_direct_final_reply_in_hindi() {
    let (server, bot, state, commands) = feedback_server().await;
    state.db.set_lang(-100123, "hi").await.unwrap();
    Mock::given(path("/editMessageText"))
        .respond_with(ResponseTemplate::new(400).set_body_json(
            json!({"ok":false,"error_code":400,"description":"message to edit not found"}),
        ))
        .expect(1)
        .mount(&server)
        .await;
    dispatch_music(&bot, &state, &commands, 14, "/skip").await;
    wait_for_feedback(&commands).await;
    let out = replies(&server).await;
    assert_eq!(out.len(), 3);
    assert_eq!(out[0]["text"], state.i18n.get("hi", "music_skipping"));
    assert_eq!(out[1]["message_id"], 1014);
    assert_eq!(
        out[2]["text"],
        state.i18n.get("hi", "admin_nothing_playing")
    );
    assert_eq!(out[2]["reply_parameters"]["message_id"], 14);
}

#[tokio::test]
async fn failed_permission_lookup_reports_an_error_and_does_not_skip() {
    let (server, bot, state, commands) = feedback_server().await;
    allow_edits(&server).await;
    state.db.nonadmin_cache.remove(&-100123);
    crate::core::voice::tests::fake_call(&state.voice, -100123);
    Mock::given(path_regex("(?i)/getChatMember$"))
        .respond_with(
            ResponseTemplate::new(403)
                .set_body_json(json!({"ok":false,"error_code":403,"description":"Forbidden"})),
        )
        .expect(1)
        .mount(&server)
        .await;
    dispatch_music(&bot, &state, &commands, 15, "/skip@OtherBot").await;
    assert!(replies(&server).await.is_empty());
    dispatch_music(&bot, &state, &commands, 16, "/skip@AoiMusicBot").await;
    wait_for_feedback(&commands).await;
    let out = replies(&server).await;
    assert_eq!(
        out[1]["text"],
        state.i18n.get("en", "music_permission_error")
    );
    assert_eq!(state.queue.current(-100123).unwrap().id, "current");
}

#[tokio::test]
async fn play_reports_search_and_join_errors_without_deleting_progress() {
    let (server, bot, state, commands) = feedback_server().await;
    allow_edits(&server).await;
    dispatch_music(
        &bot,
        &state,
        &commands,
        17,
        "/play https://example.invalid/no-track",
    )
    .await;
    wait_for_feedback(&commands).await;
    dispatch_music(
        &bot,
        &state,
        &commands,
        18,
        "/play https://example.invalid/test.mp3",
    )
    .await;
    wait_for_feedback(&commands).await;
    let out = replies(&server).await;
    assert_eq!(out[1]["text"], state.i18n.get("en", "play_3"));
    assert_eq!(out[1]["message_id"], 1017);
    assert!(out[3]["text"].as_str().unwrap().contains("Preparing"));
    assert_eq!(out[4]["message_id"], 1018);
    assert!(out[4]["text"]
        .as_str()
        .unwrap()
        .contains("Assistant could not join"));
    assert!(server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .all(|r| r.url.path() != "/deleteMessage"));
}

#[tokio::test]
async fn skip_button_uses_its_real_chat_and_finishes_when_the_queue_is_empty() {
    let (server, bot, state, commands) = feedback_server().await;
    allow_edits(&server).await;
    crate::core::voice::tests::fake_call(&state.voice, -100123);
    crate::core::voice::tests::fake_call(&state.voice, -100456);
    Mock::given(path("/answerCallbackQuery"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"ok":true,"result":true})))
        .expect(1)
        .mount(&server)
        .await;
    let query: CallbackQuery = serde_json::from_value(json!({
        "id":"click", "chat_instance":"room", "data":"ADMIN Skip|-100456",
        "from":{"id":4321,"is_bot":false,"first_name":"Listener"},
        "message":{"message_id":90,"date":1700000000,
            "chat":{"id":-100123,"type":"supergroup","title":"Group"},
            "from":{"id":123,"is_bot":true,"first_name":"Player"},
            "rich_message":{"blocks":[]}}
    }))
    .unwrap();
    handle_callback(bot, query, state.clone(), commands.clone())
        .await
        .unwrap();
    wait_for_feedback(&commands).await;
    let out = replies(&server).await;
    assert_eq!(out[0]["text"], state.i18n.get("en", "music_skipping"));
    assert_eq!(out[1]["message_id"], 1090);
    let text = out[1]["text"].as_str().unwrap();
    assert!(text.contains("Listener") && text.contains("queue is empty"));
    assert!(!state.voice.is_active(-100123));
    assert!(state.voice.is_active(-100456));
}

#[tokio::test]
async fn bad_arguments_and_maintenance_do_not_leave_silent_commands() {
    let (server, bot, state, commands) = feedback_server().await;
    allow_edits(&server).await;
    crate::core::voice::tests::fake_call(&state.voice, -100123);
    for (id, cmd, key) in [
        (20, "/skip 0", "admin_13"),
        (21, "/seek invalid", "admin_29"),
        (22, "/playplaylist", "playlist_empty_nothing"),
    ] {
        dispatch_music(&bot, &state, &commands, id, cmd).await;
        wait_for_feedback(&commands).await;
        let out = replies(&server).await;
        let last = out.last().unwrap();
        assert_eq!(last["message_id"], 1000 + id);
        assert_eq!(last["text"], state.i18n.get("en", key));
    }
    assert_eq!(state.queue.current(-100123).unwrap().id, "current");
    state
        .db
        .maintenance_mode
        .store(true, std::sync::atomic::Ordering::Relaxed);
    dispatch_music(&bot, &state, &commands, 23, "/play test").await;
    let out = replies(&server).await;
    assert_eq!(
        out.last().unwrap()["text"],
        state.i18n.get("en", "cb_maintenance")
    );
}

#[tokio::test]
async fn failed_initial_ack_still_returns_the_outcome_and_never_repeats_the_command() {
    let server = MockServer::start().await;
    let (bot, state) = setup(&server);
    state.db.set_setting(0, "logger", "false");
    state.db.nonadmin_cache.insert(-100123, true);
    crate::core::voice::tests::fake_call(&state.voice, -100123);
    let commands = PlaybackCommands::default();
    Mock::given(path("/sendMessage"))
        .respond_with(
            ResponseTemplate::new(502)
                .set_body_json(json!({"ok":false,"error_code":502,"description":"Bad gateway"})),
        )
        .up_to_n_times(1)
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(path("/sendMessage"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"ok":true,"result":{"message_id":71}})),
        )
        .expect(1)
        .mount(&server)
        .await;
    dispatch_music(&bot, &state, &commands, 24, "/skip").await;
    wait_for_feedback(&commands).await;
    let out = replies(&server).await;
    assert_eq!(out[1]["reply_parameters"]["message_id"], 24);
    assert!(out[1]["text"].as_str().unwrap().contains("queue is empty"));
    assert!(!state.voice.is_active(-100123));
}
