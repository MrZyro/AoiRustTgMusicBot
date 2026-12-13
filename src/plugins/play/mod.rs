//! Playback plugins: /play, /vplay, /playforce, /vplayforce, /cplay, /cvplay,
//! /channelplay, /stream, /autoplay, /playmode, /instantplay, /playlist, /playplaylist,
//! /deleteplaylist, /addplaylist.

use crate::core::music::{QueuedTrack, StreamKind};
use crate::core::AppState;
use crate::utils::premium_emoji::{escape_html, format_now_playing_card, pe, to_small_caps};
use std::sync::Arc;
use teloxide::prelude::*;
use teloxide::types::{InlineKeyboardButton, InlineKeyboardMarkup, ParseMode};

pub fn playback_controls_markup(chat_id: i64) -> InlineKeyboardMarkup {
    InlineKeyboardMarkup::new(vec![
        vec![
            InlineKeyboardButton::callback("▶️", format!("ADMIN Resume|{chat_id}")),
            InlineKeyboardButton::callback("⏸️", format!("ADMIN Pause|{chat_id}")),
            InlineKeyboardButton::callback("⏭️", format!("ADMIN Skip|{chat_id}")),
            InlineKeyboardButton::callback("⏹️", format!("ADMIN Stop|{chat_id}")),
        ],
        vec![
            InlineKeyboardButton::callback("🔀", format!("ADMIN Shuffle|{chat_id}")),
            InlineKeyboardButton::callback("🔁", format!("ADMIN Loop|{chat_id}")),
            InlineKeyboardButton::callback("📋 Queue", format!("GetQueued {chat_id}")),
            InlineKeyboardButton::callback("❌ Close", "close"),
        ],
    ])
}

pub async fn handle_play_command(
    bot: &Bot,
    msg: &Message,
    state: &Arc<AppState>,
    cmd: &str,
    args: &str,
) -> ResponseResult<()> {
    let chat_id = msg.chat.id.0;
    let target_chat_id = if cmd.starts_with('c') {
        state.db.get_cmode(chat_id).unwrap_or(chat_id)
    } else {
        chat_id
    };

    let is_video = cmd.contains("vplay");
    let force_front = cmd.contains("force");

    if args.trim().is_empty() {
        bot.send_message(
            msg.chat.id,
            format!(
                "{} <b>{}</b>\nUsage: <code>/{cmd} &lt;song name or URL&gt;</code>",
                pe("MUSIC_NOTE"),
                to_small_caps("PROVIDE A SONG OR URL")
            ),
        )
        .parse_mode(ParseMode::Html)
        .await?;
        return Ok(());
    }

    let status_msg = bot
        .send_message(
            msg.chat.id,
            format!("{} <b>{}...</b>", pe("HEADPHONES"), to_small_caps("SEARCHING")),
        )
        .parse_mode(ParseMode::Html)
        .await?;

    match state.platforms.resolve_any(args, is_video).await {
        Ok(meta) => {
            let user_name = msg
                .from
                .as_ref()
                .map(|u| u.first_name.clone())
                .unwrap_or_else(|| "User".to_string());
            let user_id = msg.from.as_ref().map(|u| u.id.0).unwrap_or(0);
            let kind = if meta.platform == "radio" {
                StreamKind::LiveRadio
            } else if is_video {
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
                requested_by: user_name.clone(),
                requested_by_id: user_id,
                position_secs: 0,
            };

            match state.queue.enqueue(target_chat_id, track.clone(), force_front) {
                Ok(0) => {
                    let assistant_idx = state
                        .assistants
                        .assign_for_chat(target_chat_id)
                        .map(|a| a.index)
                        .unwrap_or(1);
                    if let Err(e) = state
                        .voice
                        .join_call(target_chat_id, assistant_idx, track)
                        .await
                    {
                        tracing::error!("VoiceEngine join_call failed for {target_chat_id}: {e}");
                        let _ = state.queue.clear(target_chat_id);
                        let _ = bot
                            .edit_message_text(
                                msg.chat.id,
                                status_msg.id,
                                format!("{} <b>VC JOIN FAILED:</b> {}", pe("ERROR"), escape_html(&e.to_string())),
                            )
                            .parse_mode(ParseMode::Html)
                            .await;
                        return Ok(());
                    }
                    let card = format_now_playing_card(
                        &meta.title,
                        &meta.duration_label,
                        &user_name,
                        if is_video { "Video" } else { "Audio" },
                        Some(&meta.source_url),
                    );
                    let _ = bot
                        .edit_message_text(msg.chat.id, status_msg.id, card)
                        .parse_mode(ParseMode::Html)
                        .reply_markup(playback_controls_markup(target_chat_id))
                        .await;
                }
                Ok(pos) => {
                    let text = format!(
                        "{} <b>{} #{}</b>\n{} <b>{}</b> (<code>{}</code>)",
                        pe("QUEUE_LIST"),
                        to_small_caps("ADDED TO QUEUE"),
                        pos,
                        pe("MUSIC_NOTE"),
                        crate::utils::premium_emoji::escape_html(&meta.title),
                        meta.duration_label
                    );
                    let _ = bot
                        .edit_message_text(msg.chat.id, status_msg.id, text)
                        .parse_mode(ParseMode::Html)
                        .await;
                }
                Err(e) => {
                    let _ = bot
                        .edit_message_text(msg.chat.id, status_msg.id, format!("{} {e}", pe("CLOSE")))
                        .parse_mode(ParseMode::Html)
                        .await;
                }
            }
        }
        Err(e) => {
            let _ = bot
                .edit_message_text(
                    msg.chat.id,
                    status_msg.id,
                    format!("{} <b>{}:</b> <code>{e}</code>", pe("CLOSE"), to_small_caps("RESOLUTION FAILED")),
                )
                .parse_mode(ParseMode::Html)
                .await;
        }
    }
    Ok(())
}

pub async fn handle_channelplay(
    bot: &Bot,
    msg: &Message,
    state: &Arc<AppState>,
    args: &str,
) -> ResponseResult<()> {
    let chat_id = msg.chat.id.0;
    if args.trim().eq_ignore_ascii_case("disable") {
        let _ = state.db.set_cmode(chat_id, 0).await;
        bot.send_message(msg.chat.id, format!("{} Channel play disabled.", pe("CHECK_CIRCLE")))
            .parse_mode(ParseMode::Html)
            .await?;
        return Ok(());
    }
    if let Ok(ch_id) = args.trim().parse::<i64>() {
        let _ = state.db.set_cmode(chat_id, ch_id).await;
        bot.send_message(
            msg.chat.id,
            format!("{} Linked channel <code>{ch_id}</code> for /cplay.", pe("CHECK_CIRCLE")),
        )
        .parse_mode(ParseMode::Html)
        .await?;
    } else {
        bot.send_message(
            msg.chat.id,
            "Usage: <code>/channelplay &lt;channel_id|disable&gt;</code>",
        )
        .parse_mode(ParseMode::Html)
        .await?;
    }
    Ok(())
}

pub async fn handle_autoplay(
    bot: &Bot,
    msg: &Message,
    state: &Arc<AppState>,
    args: &str,
) -> ResponseResult<()> {
    let chat_id = msg.chat.id.0;
    let enabled = match args.trim().to_ascii_lowercase().as_str() {
        "on" | "enable" | "true" => true,
        "off" | "disable" | "false" => false,
        _ => !state.db.autoplay_cache.get(&chat_id).map(|v| *v).unwrap_or(false),
    };
    state.db.autoplay_cache.insert(chat_id, enabled);
    bot.send_message(
        msg.chat.id,
        format!(
            "{} <b>{}</b>: {}",
            pe("REPEAT"),
            to_small_caps("AUTOPLAY"),
            if enabled { "Enabled" } else { "Disabled" }
        ),
    )
    .parse_mode(ParseMode::Html)
    .await?;
    Ok(())
}

pub async fn handle_playmode(
    bot: &Bot,
    msg: &Message,
    state: &Arc<AppState>,
) -> ResponseResult<()> {
    let chat_id = msg.chat.id.0;
    let mode = state
        .db
        .playmode_cache
        .get(&chat_id)
        .map(|v| v.clone())
        .unwrap_or_else(|| "Direct".to_string());
    let playtype = state
        .db
        .playtype_cache
        .get(&chat_id)
        .map(|v| v.clone())
        .unwrap_or_else(|| "Everyone".to_string());
    bot.send_message(
        msg.chat.id,
        format!(
            "{} <b>{}</b>\n• Search Mode: <code>{mode}</code>\n• Play Type: <code>{playtype}</code>",
            pe("SLIDERS_EQ"),
            to_small_caps("PLAYMODE SETTINGS")
        ),
    )
    .parse_mode(ParseMode::Html)
    .await?;
    Ok(())
}
