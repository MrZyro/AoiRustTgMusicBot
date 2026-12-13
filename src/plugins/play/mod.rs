//! Music & Video playback commands (`/play`, `/vplay`, `/playforce`, `/vplayforce`,
//! `/cplay`, `/cvplay`, `/stream`, `/channelplay`, `/autoplay`, `/playmode`)
//! and Autoplay / Suggestions callbacks — 1:1 parity with `AoiTgMusicBot-main`.

use crate::core::music::{QueuedTrack, StreamKind};
use crate::core::AppState;
use crate::utils::inline;
use crate::utils::premium_emoji::{escape_html, pe};
use crate::utils::rich_msg::{format_lang, pbtn, rich_md, BtnStyle, RichKeyboard};
use std::sync::Arc;
use teloxide::prelude::*;
use tracing::warn;

pub async fn handle_play_command(
    _bot: &Bot,
    msg: &Message,
    state: &Arc<AppState>,
    cmd: &str,
    args: &str,
) -> ResponseResult<()> {
    let chat_id = msg.chat.id.0;
    let lang = state.db.get_lang(chat_id).await;
    let target_chat = if cmd.starts_with('c') {
        match state.db.get_cmode(chat_id) {
            Some(cid) => cid,
            None => {
                let text = rich_md(&state.i18n.get(&lang, "cplay_4"));
                let _ = state
                    .tg_rich
                    .send_message(chat_id, &text, None, Some(msg.id.0), true)
                    .await;
                return Ok(());
            }
        }
    } else {
        chat_id
    };

    let video = cmd.contains("vplay");
    let force = cmd.contains("force");
    let is_live = cmd.contains("stream");

    let query = args.trim();
    if query.is_empty() {
        let text = rich_md(&state.i18n.get(&lang, "play_2"));
        let _ = state
            .tg_rich
            .send_message(chat_id, &text, None, Some(msg.id.0), true)
            .await;
        return Ok(());
    }

    let searching_txt = format!(
        "{} {}",
        pe("LOADING"),
        rich_md(&state.i18n.get(&lang, "play_1"))
    );
    let status_msg_id = state
        .tg_rich
        .send_message(chat_id, &searching_txt, None, Some(msg.id.0), true)
        .await
        .ok();

    let requester = msg
        .from
        .as_ref()
        .map(|u| u.full_name())
        .unwrap_or_else(|| "User".to_string());
    let requester_id = msg.from.as_ref().map(|u| u.id.0).unwrap_or(0);

    let resolved = if is_live {
        Ok(crate::platforms::TrackMetadata {
            id: format!("live_{}", rand::random::<u32>()),
            title: "Live Stream".into(),
            duration_secs: 0,
            duration_label: "LIVE".into(),
            stream_url: Some(query.to_string()),
            source_url: query.to_string(),
            thumbnail: None,
            platform: "Live",
        })
    } else {
        state.platforms.resolve_any(query, video).await
    };

    let meta = match resolved {
        Ok(m) => m,
        Err(e) => {
            warn!("Track resolution failed for `{query}`: {e}");
            let err_txt = rich_md(&state.i18n.get(&lang, "play_3"));
            if let Some(mid) = status_msg_id {
                let _ = state
                    .tg_rich
                    .edit_message(chat_id, mid, &err_txt, None, Some(false))
                    .await;
            } else {
                let _ = state
                    .tg_rich
                    .send_message(chat_id, &err_txt, None, Some(msg.id.0), true)
                    .await;
            }
            return Ok(());
        }
    };

    let kind = if is_live {
        StreamKind::LiveRadio
    } else if video {
        StreamKind::Video
    } else {
        StreamKind::Audio
    };

    let track = QueuedTrack {
        id: meta.id.clone(),
        title: meta.title.clone(),
        duration_secs: meta.duration_secs,
        duration_label: meta.duration_label.clone(),
        stream_url: meta.stream_url.clone().unwrap_or_else(|| meta.source_url.clone()),
        source_url: Some(meta.source_url.clone()),
        thumbnail: meta.thumbnail.clone(),
        kind,
        requested_by: requester.clone(),
        requested_by_id: requester_id,
        position_secs: 0,
    };

    let position = match state.queue.enqueue(target_chat, track.clone(), force) {
        Ok(pos) => pos,
        Err(e) => {
            let txt = format!("{} {}", pe("WARNING"), escape_html(e));
            if let Some(mid) = status_msg_id {
                let _ = state
                    .tg_rich
                    .edit_message(chat_id, mid, &txt, None, Some(false))
                    .await;
            }
            return Ok(());
        }
    };

    if let Some(mid) = status_msg_id {
        let _ = state.tg_rich.delete_message(chat_id, mid).await;
    }

    let autoplay = state.db.is_autoplay(target_chat);
    if position == 0 {
        let _ = state.voice.join_call(target_chat, 0, track.clone()).await;
        let _ = state
            .panels
            .spawn_now_playing(&state.tg_rich, &state.queue, target_chat, &track, autoplay)
            .await;
    } else {
        let tpl = state.i18n.get(&lang, "queue_4");
        let queued_text = rich_md(&format_lang(
            &tpl,
            &[
                &position.to_string(),
                &escape_html(&track.title),
                &escape_html(&track.duration_label),
                &escape_html(&requester),
            ],
        ));
        let kb = vec![vec![pbtn("ᴄʟᴏsᴇ", "close", Some(BtnStyle::Danger), Some("CLOSE"))]];
        let _ = state
            .tg_rich
            .send_message(chat_id, &queued_text, Some(&kb), Some(msg.id.0), true)
            .await;
        // Refresh the active Now Playing card so "Up Next" updates immediately
        state
            .panels
            .refresh_panel(&state.tg_rich, &state.queue, target_chat, autoplay)
            .await;
    }

    Ok(())
}

pub async fn handle_channelplay(
    _bot: &Bot,
    msg: &Message,
    state: &Arc<AppState>,
    args: &str,
) -> ResponseResult<()> {
    let chat_id = msg.chat.id.0;
    let lang = state.db.get_lang(chat_id).await;
    let arg = args.trim();
    if arg.eq_ignore_ascii_case("disable") {
        state.db.cplay_cache.remove(&chat_id);
        let text = rich_md(&state.i18n.get(&lang, "cplay_7"));
        let _ = state
            .tg_rich
            .send_message(chat_id, &text, None, Some(msg.id.0), true)
            .await;
        return Ok(());
    }
    if let Ok(cid) = arg.parse::<i64>() {
        let _ = state.db.set_cmode(chat_id, cid).await;
        let text = format!(
            "{} <b>ᴄʜᴀɴɴᴇʟ ᴘʟᴀʏ</b>\n\nLinked channel: <code>{cid}</code>",
            pe("CHECK_CIRCLE")
        );
        let _ = state
            .tg_rich
            .send_message(chat_id, &text, None, Some(msg.id.0), true)
            .await;
    } else {
        let text = rich_md(&state.i18n.get(&lang, "cplay_1"));
        let _ = state
            .tg_rich
            .send_message(chat_id, &text, None, Some(msg.id.0), true)
            .await;
    }
    Ok(())
}

pub async fn handle_autoplay(
    _bot: &Bot,
    msg: &Message,
    state: &Arc<AppState>,
    args: &str,
) -> ResponseResult<()> {
    let chat_id = msg.chat.id.0;
    let arg = args.trim().to_ascii_lowercase();
    let enabled = match arg.as_str() {
        "on" | "enable" | "true" | "1" => {
            state.db.autoplay_cache.insert(chat_id, true);
            true
        }
        "off" | "disable" | "false" | "0" => {
            state.db.autoplay_cache.insert(chat_id, false);
            false
        }
        _ => state.db.is_autoplay(chat_id),
    };

    let status_lbl = if enabled { "ᴇɴᴀʙʟᴇᴅ" } else { "ᴅɪsᴀʙʟᴇᴅ" };
    let text = format!(
        "<blockquote>{} <b>ᴀᴜᴛᴏᴘʟᴀʏ</b>\n\n\
         {} <b>sᴛᴀᴛᴜs :</b> <code>{status_lbl}</code>\n\
         <i>ᴡʜᴇɴ ᴇɴᴀʙʟᴇᴅ, sɪᴍɪʟᴀʀ sᴏɴɢs ᴡɪʟʟ ᴀᴜᴛᴏᴍᴀᴛɪᴄᴀʟʟʏ ǫᴜᴇᴜᴇ ᴡʜᴇɴ ᴛʜᴇ ᴄᴜʀʀᴇɴᴛ ǫᴜᴇᴜᴇ ᴇɴᴅs.</i></blockquote>",
        pe("SPARKLES_AI"),
        pe(if enabled { "CHECK_CIRCLE" } else { "BAN_BLOCK" }),
    );
    let kb = inline::autoplay_markup(chat_id, enabled);
    let _ = state
        .tg_rich
        .send_message(chat_id, &text, Some(&kb), Some(msg.id.0), true)
        .await;
    state
        .panels
        .refresh_panel(&state.tg_rich, &state.queue, chat_id, enabled)
        .await;
    Ok(())
}

pub async fn handle_playmode(
    _bot: &Bot,
    msg: &Message,
    state: &Arc<AppState>,
) -> ResponseResult<()> {
    let chat_id = msg.chat.id.0;
    let lang = state.db.get_lang(chat_id).await;
    let chat_title = msg.chat.title().unwrap_or("Group");
    let tpl = state.i18n.get(&lang, "playmode_1");
    let text = rich_md(&format_lang(&tpl, &[&escape_html(chat_title)]));
    let kb = inline::playmode_users_markup(
        &state.i18n,
        &lang,
        state.db.is_direct_playmode(chat_id),
        state.db.is_nonadmin_chat(chat_id),
        state.db.is_playtype_everyone(chat_id),
    );
    let _ = state
        .tg_rich
        .send_message(chat_id, &text, Some(&kb), Some(msg.id.0), true)
        .await;
    Ok(())
}

/// Handle `AutoplayToggle|{chat_id}`, `GetSuggestions|{chat_id}`, and `play_{vidid}` callbacks.
pub async fn handle_play_callback(
    _bot: &Bot,
    q: &CallbackQuery,
    state: &Arc<AppState>,
    data: &str,
) -> ResponseResult<bool> {
    let Some(msg) = q.regular_message() else {
        return Ok(false);
    };
    let msg_chat_id = msg.chat.id.0;
    let msg_id = msg.id.0;

    if let Some(cid_str) = data.strip_prefix("AutoplayToggle|") {
        let chat_id = cid_str.parse::<i64>().unwrap_or(msg_chat_id);
        let enabled = state.db.toggle_autoplay(chat_id);
        let alert = if enabled {
            "✨ Autoplay Enabled!"
        } else {
            "🚫 Autoplay Disabled!"
        };
        let _ = state.tg_rich.answer_callback(&q.id.0, Some(alert), false).await;

        // If triggered from a Now Playing panel, refresh panel; otherwise refresh /autoplay card
        let is_np_panel = state
            .panels
            .active
            .get(&chat_id)
            .map(|p| p.message_id == msg_id)
            .unwrap_or(false);

        if is_np_panel {
            state
                .panels
                .refresh_panel(&state.tg_rich, &state.queue, chat_id, enabled)
                .await;
        } else {
            let status_lbl = if enabled { "ᴇɴᴀʙʟᴇᴅ" } else { "ᴅɪsᴀʙʟᴇᴅ" };
            let text = format!(
                "<blockquote>{} <b>ᴀᴜᴛᴏᴘʟᴀʏ</b>\n\n\
                 {} <b>sᴛᴀᴛᴜs :</b> <code>{status_lbl}</code>\n\
                 <i>ᴡʜᴇɴ ᴇɴᴀʙʟᴇᴅ, sɪᴍɪʟᴀʀ sᴏɴɢs ᴡɪʟʟ ᴀᴜᴛᴏᴍᴀᴛɪᴄᴀʟʟʏ ǫᴜᴇᴜᴇ ᴡʜᴇɴ ᴛʜᴇ ᴄᴜʀʀᴇɴᴛ ǫᴜᴇᴜᴇ ᴇɴᴅs.</i></blockquote>",
                pe("SPARKLES_AI"),
                pe(if enabled { "CHECK_CIRCLE" } else { "BAN_BLOCK" }),
            );
            let kb = inline::autoplay_markup(chat_id, enabled);
            let _ = state
                .tg_rich
                .edit_message(msg_chat_id, msg_id, &text, Some(&kb), None)
                .await;
        }
        return Ok(true);
    }

    if let Some(cid_str) = data.strip_prefix("GetSuggestions|") {
        let chat_id = cid_str.parse::<i64>().unwrap_or(msg_chat_id);
        let _ = state
            .tg_rich
            .answer_callback(&q.id.0, Some("✨ Fetching song suggestions..."), false)
            .await;

        let seed_title = state
            .queue
            .current(chat_id)
            .map(|t| t.title)
            .unwrap_or_else(|| "trending music".to_string());

        let mut kb: RichKeyboard = Vec::new();
        let mut lines = vec![format!(
            "<blockquote>{} <b>sᴏɴɢ sᴜɢɢᴇsᴛɪᴏɴs</b>\n<i>ʙᴀsᴇᴅ ᴏɴ : {}</i></blockquote>\n",
            pe("SPARKLES_AI"),
            escape_html(&seed_title)
        )];

        if let Ok(meta) = state
            .platforms
            .resolve_any(&format!("{seed_title} mix"), false)
            .await
        {
            lines.push(format!(
                "• {} <code>[{}]</code>",
                escape_html(&meta.title),
                escape_html(&meta.duration_label)
            ));
            kb.push(vec![pbtn(
                format!("▶ {}", meta.title.chars().take(28).collect::<String>()),
                format!("play_{}", meta.id),
                Some(BtnStyle::Primary),
                Some("PLAY"),
            )]);
        } else {
            lines.push("<i>No suggestions available right now — use /play &lt;song&gt;.</i>".into());
        }
        kb.push(vec![pbtn("ᴄʟᴏsᴇ", "close", Some(BtnStyle::Danger), Some("CLOSE"))]);

        let _ = state
            .tg_rich
            .send_message(msg_chat_id, &lines.join("\n"), Some(&kb), None, true)
            .await;
        return Ok(true);
    }

    if let Some(vidid) = data.strip_prefix("play_") {
        let _ = state
            .tg_rich
            .answer_callback(&q.id.0, Some("🎵 Queuing suggested track..."), false)
            .await;
        let query = if vidid.starts_with("http") {
            vidid.to_string()
        } else {
            format!("https://www.youtube.com/watch?v={vidid}")
        };
        if let Ok(meta) = state.platforms.resolve_any(&query, false).await {
            let track = QueuedTrack {
                id: meta.id.clone(),
                title: meta.title.clone(),
                duration_secs: meta.duration_secs,
                duration_label: meta.duration_label.clone(),
                stream_url: meta.stream_url.clone().unwrap_or_else(|| meta.source_url.clone()),
                source_url: Some(meta.source_url.clone()),
                thumbnail: meta.thumbnail.clone(),
                kind: StreamKind::Audio,
                requested_by: q.from.full_name(),
                requested_by_id: q.from.id.0,
                position_secs: 0,
            };
            if let Ok(pos) = state.queue.enqueue(msg_chat_id, track.clone(), false) {
                let autoplay = state.db.is_autoplay(msg_chat_id);
                if pos == 0 {
                    let _ = state.voice.join_call(msg_chat_id, 0, track.clone()).await;
                    let _ = state
                        .panels
                        .spawn_now_playing(&state.tg_rich, &state.queue, msg_chat_id, &track, autoplay)
                        .await;
                } else {
                    state
                        .panels
                        .refresh_panel(&state.tg_rich, &state.queue, msg_chat_id, autoplay)
                        .await;
                }
            }
        }
        return Ok(true);
    }

    Ok(false)
}

/// Compatibility Teloxide keyboard for `VoiceEngine` auto-advance notifications.
pub fn playback_controls_markup(chat_id: i64) -> teloxide::types::InlineKeyboardMarkup {
    use teloxide::types::{InlineKeyboardButton, InlineKeyboardMarkup};
    InlineKeyboardMarkup::new(vec![
        vec![
            InlineKeyboardButton::callback("⏸️", format!("ADMIN Pp|{chat_id}")),
            InlineKeyboardButton::callback("🔁", format!("ADMIN Replay|{chat_id}")),
            InlineKeyboardButton::callback("⏭️", format!("ADMIN Skip|{chat_id}")),
            InlineKeyboardButton::callback("⏹️", format!("ADMIN Stop|{chat_id}")),
        ],
        vec![InlineKeyboardButton::callback("ᴄʟᴏsᴇ", "close")],
    ])
}
