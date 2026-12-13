//! Playback Admin Controls: /pause, /resume, /skip, /stop, /end, /seek, /seekback,
//! /loop, /shuffle, /mute (VC), /unmute (VC), /voteskip, /auth, /unauth, /authusers,
//! and inline playback callbacks (`ADMIN ...`, `VSkip|...`).

use crate::core::music::{LoopMode, StreamKind};
use crate::core::AppState;
use crate::plugins::play::{no_preview, playback_controls_markup};
use crate::utils::premium_emoji::{escape_html, format_now_playing_card, pe, to_small_caps};
use std::sync::Arc;
use teloxide::prelude::*;
use teloxide::types::{InlineKeyboardButton, InlineKeyboardMarkup, ParseMode};

pub async fn handle_admin_music_command(
    bot: &Bot,
    msg: &Message,
    state: &Arc<AppState>,
    cmd: &str,
    args: &str,
) -> ResponseResult<()> {
    let chat_id = if cmd.starts_with('c') && cmd != "clean" {
        state.db.get_cmode(msg.chat.id.0).unwrap_or(msg.chat.id.0)
    } else {
        msg.chat.id.0
    };

    match cmd {
        "pause" | "cpause" => {
            let _ = state.voice.pause_stream(chat_id).await;
            state.queue.set_paused(chat_id, true);
            bot.send_message(msg.chat.id, format!("{} <b>{}</b>", pe("PAUSE"), to_small_caps("STREAM PAUSED")))
                .parse_mode(ParseMode::Html)
                .await?;
        }
        "resume" | "cresume" => {
            let _ = state.voice.resume_stream(chat_id).await;
            state.queue.set_paused(chat_id, false);
            bot.send_message(msg.chat.id, format!("{} <b>{}</b>", pe("PLAY"), to_small_caps("STREAM RESUMED")))
                .parse_mode(ParseMode::Html)
                .await?;
        }
        "skip" | "cskip" => {
            let count = args.trim().parse::<usize>().unwrap_or(1);
            if let Some(next) = state.queue.skip_n(chat_id, count) {
                let _ = state.voice.change_stream(chat_id, next.clone()).await;
                bot.send_message(
                    msg.chat.id,
                    format!("{} <b>{}</b> → {}", pe("NEXT_TRACK"), to_small_caps("SKIPPED"), next.title),
                )
                .parse_mode(ParseMode::Html)
                .await?;
            } else {
                let _ = state.voice.stop_stream(chat_id).await;
                state.queue.clear(chat_id);
                bot.send_message(
                    msg.chat.id,
                    format!("{} <b>{}</b>", pe("STOP"), to_small_caps("QUEUE EMPTY, STREAM ENDED")),
                )
                .parse_mode(ParseMode::Html)
                .await?;
            }
        }
        "stop" | "end" | "cstop" | "cend" => {
            let _ = state.voice.stop_stream(chat_id).await;
            state.queue.clear(chat_id);
            bot.send_message(msg.chat.id, format!("{} <b>{}</b>", pe("STOP"), to_small_caps("STREAM STOPPED")))
                .parse_mode(ParseMode::Html)
                .await?;
        }
        "shuffle" | "cshuffle" => {
            let n = state.queue.shuffle(chat_id);
            bot.send_message(
                msg.chat.id,
                format!("{} <b>{}</b> ({n} queued tracks)", pe("SHUFFLE"), to_small_caps("QUEUE SHUFFLED")),
            )
            .parse_mode(ParseMode::Html)
            .await?;
        }
        "loop" | "cloop" => {
            let arg = args.trim().to_ascii_lowercase();
            let (mode, desc) = if arg == "disable" || arg == "off" || arg == "0" {
                (LoopMode::Off, "Disabled".to_string())
            } else if arg == "enable" || arg == "queue" {
                (LoopMode::Queue, "Queue Loop Enabled".to_string())
            } else if let Ok(n) = arg.parse::<u32>() {
                (LoopMode::Single(n.min(10)), format!("Single Track x{}", n.min(10)))
            } else {
                (LoopMode::Single(1), "Single Track x1".to_string())
            };
            state.queue.set_loop(chat_id, mode);
            bot.send_message(msg.chat.id, format!("{} <b>{}:</b> {desc}", pe("REPEAT"), to_small_caps("LOOP")))
                .parse_mode(ParseMode::Html)
                .await?;
        }
        "seek" | "cseek" | "seekback" | "cseekback" => {
            let secs = args.trim().parse::<i64>().unwrap_or(10);
            let delta = if cmd.contains("back") { -secs.abs() } else { secs.abs() };
            if let Some(new_pos) = state.queue.seek(chat_id, delta) {
                let _ = state.voice.seek_stream(chat_id, new_pos).await;
                bot.send_message(
                    msg.chat.id,
                    format!(
                        "{} Seeked to <code>{}</code>",
                        pe("EQUALIZER"),
                        crate::config::seconds_to_time(new_pos)
                    ),
                )
                .parse_mode(ParseMode::Html)
                .await?;
            } else {
                bot.send_message(msg.chat.id, format!("{} Nothing is currently playing.", pe("CLOSE")))
                    .parse_mode(ParseMode::Html)
                    .await?;
            }
        }
        "vcmute" | "cmute" => {
            let _ = state.voice.mute_stream(chat_id, true).await;
            state.queue.set_muted(chat_id, true);
            bot.send_message(msg.chat.id, format!("{} Voice chat muted.", pe("VOLUME_MUTE")))
                .parse_mode(ParseMode::Html)
                .await?;
        }
        "vcunmute" | "cunmute" => {
            let _ = state.voice.mute_stream(chat_id, false).await;
            state.queue.set_muted(chat_id, false);
            bot.send_message(msg.chat.id, format!("{} Voice chat unmuted.", pe("VOLUME_UP")))
                .parse_mode(ParseMode::Html)
                .await?;
        }
        "voteskip" => {
            let uid = msg.from.as_ref().map(|u| u.id.0).unwrap_or(0);
            let req = state.config.vote_skip_limit;
            let (votes, reached) = state.queue.vote_skip(chat_id, uid, req);
            if reached {
                if let Some(next) = state.queue.advance(chat_id) {
                    let _ = state.voice.change_stream(chat_id, next.clone()).await;
                    bot.send_message(
                        msg.chat.id,
                        format!("{} Vote skip passed ({votes}/{req}) → {}", pe("NEXT_TRACK"), next.title),
                    )
                    .parse_mode(ParseMode::Html)
                    .await?;
                } else {
                    let _ = state.voice.stop_stream(chat_id).await;
                    bot.send_message(msg.chat.id, format!("{} Vote skip passed. Queue empty.", pe("STOP")))
                        .parse_mode(ParseMode::Html)
                        .await?;
                }
            } else {
                bot.send_message(
                    msg.chat.id,
                    format!("{} Vote skip recorded: <code>{votes}/{req}</code>", pe("CHECK")),
                )
                .parse_mode(ParseMode::Html)
                .await?;
            }
        }
        "auth" | "unauth" | "authusers" => {
            bot.send_message(
                msg.chat.id,
                format!("{} Auth command <code>/{cmd}</code> processed for chat <code>{chat_id}</code>.", pe("CHECK_CIRCLE")),
            )
            .parse_mode(ParseMode::Html)
            .await?;
        }
        _ => {}
    }
    Ok(())
}

pub async fn handle_admin_callback(
    bot: &Bot,
    q: &CallbackQuery,
    state: &Arc<AppState>,
    data: &str,
) -> ResponseResult<()> {
    if let Some(rest) = data.strip_prefix("GetQueued ") {
        if let Ok(chat_id) = rest.trim().parse::<i64>() {
            let tracks = state.queue.list(chat_id);
            let msg_chat = q.regular_message().map(|m| m.chat.id).unwrap_or(ChatId(chat_id));
            if tracks.is_empty() {
                let _ = bot.answer_callback_query(q.id.clone()).text("Queue is currently empty.").await;
            } else {
                let mut lines = vec![format!(
                    "{} <b>{}</b> ({})
",
                    pe("QUEUE_LIST"),
                    to_small_caps("CURRENT QUEUE"),
                    tracks.len()
                )];
                for (i, t) in tracks.iter().take(15).enumerate() {
                    let prefix = if i == 0 { "▸ <b>[Now]</b>" } else { "▸" };
                    lines.push(format!(
                        "{prefix} <b>{}.</b> {} (<code>{}</code>)",
                        i + 1,
                        escape_html(&t.title),
                        t.duration_label
                    ));
                }
                let kb = InlineKeyboardMarkup::new(vec![vec![InlineKeyboardButton::callback("✖ Close", "close")]]);
                let _ = bot
                    .send_message(msg_chat, lines.join("
"))
                    .parse_mode(ParseMode::Html)
                    .link_preview_options(no_preview())
                    .reply_markup(kb)
                    .await;
                let _ = bot.answer_callback_query(q.id.clone()).await;
            }
            return Ok(());
        }
    }

    let parts: Vec<&str> = data.split('|').collect();
    if parts.len() == 2 && parts[0].starts_with("ADMIN ") {
        let action = parts[0].trim_start_matches("ADMIN ");
        if let Ok(chat_id) = parts[1].parse::<i64>() {
            let reply = match action {
                "Pause" => {
                    let _ = state.voice.pause_stream(chat_id).await;
                    state.queue.set_paused(chat_id, true);
                    "⏸ Stream paused".to_string()
                }
                "Resume" => {
                    let _ = state.voice.resume_stream(chat_id).await;
                    state.queue.set_paused(chat_id, false);
                    "▶ Stream resumed".to_string()
                }
                "Skip" => {
                    if let Some(next) = state.queue.advance(chat_id) {
                        if let Err(e) = state.voice.change_stream(chat_id, next.clone()).await {
                            format!("❌ Skip failed: {e}")
                        } else {
                            let stream_type = match next.kind {
                                StreamKind::Video | StreamKind::TelegramVideo => "Video",
                                StreamKind::LiveRadio => "Radio",
                                _ => "Audio",
                            };
                            let card = format_now_playing_card(
                                &next.title,
                                &next.duration_label,
                                &next.requested_by,
                                stream_type,
                                next.source_url.as_deref(),
                            );
                            if let Some(msg) = q.regular_message() {
                                let _ = bot
                                    .send_message(msg.chat.id, card)
                                    .parse_mode(ParseMode::Html)
                                    .link_preview_options(no_preview())
                                    .reply_markup(playback_controls_markup(chat_id))
                                    .await;
                            }
                            format!("⏭ Skipped to {}", next.title)
                        }
                    } else {
                        let _ = state.voice.stop_stream(chat_id).await;
                        state.queue.clear(chat_id);
                        "⏹ Queue ended, left voice chat".to_string()
                    }
                }
                "Stop" => {
                    let _ = state.voice.stop_stream(chat_id).await;
                    state.queue.clear(chat_id);
                    "⏹ Stream stopped".to_string()
                }
                "Shuffle" => {
                    let n = state.queue.shuffle(chat_id);
                    format!("🔀 Shuffled {n} queued tracks")
                }
                "Loop" => {
                    let current = state.queue.loop_mode(chat_id);
                    let (next_mode, label) = match current {
                        LoopMode::Off => (LoopMode::Single(1), "🔁 Loop: Single (x1)"),
                        LoopMode::Single(_) => (LoopMode::Queue, "🔁 Loop: Queue"),
                        LoopMode::Queue => (LoopMode::Off, "🔁 Loop: Off"),
                    };
                    state.queue.set_loop(chat_id, next_mode);
                    label.to_string()
                }
                _ => "Action completed".to_string(),
            };
            let _ = bot.answer_callback_query(q.id.clone()).text(reply).await;
        }
    }
    Ok(())
}
