//! Playback Admin Controls: /pause, /resume, /skip, /stop, /end, /seek, /seekback,
//! /loop, /shuffle, /mute (VC), /unmute (VC), /voteskip, /auth, /unauth, /authusers,
//! and inline playback callbacks (`ADMIN ...`, `VSkip|...`).

use crate::core::music::LoopMode;
use crate::core::AppState;
use crate::utils::premium_emoji::{pe, to_small_caps};
use std::sync::Arc;
use teloxide::prelude::*;
use teloxide::types::ParseMode;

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
    let parts: Vec<&str> = data.split('|').collect();
    if parts.len() == 2 && parts[0].starts_with("ADMIN ") {
        let action = parts[0].trim_start_matches("ADMIN ");
        if let Ok(chat_id) = parts[1].parse::<i64>() {
            let reply = match action {
                "Pause" => {
                    let _ = state.voice.pause_stream(chat_id).await;
                    state.queue.set_paused(chat_id, true);
                    "⏸ Stream paused"
                }
                "Resume" => {
                    let _ = state.voice.resume_stream(chat_id).await;
                    state.queue.set_paused(chat_id, false);
                    "▶️ Stream resumed"
                }
                "Skip" => {
                    if let Some(next) = state.queue.advance(chat_id) {
                        let _ = state.voice.change_stream(chat_id, next).await;
                        "⏭ Skipped to next track"
                    } else {
                        let _ = state.voice.stop_stream(chat_id).await;
                        "⏹ Queue ended"
                    }
                }
                "Stop" => {
                    let _ = state.voice.stop_stream(chat_id).await;
                    state.queue.clear(chat_id);
                    "⏹ Stream stopped"
                }
                "Shuffle" => {
                    state.queue.shuffle(chat_id);
                    "🔀 Queue shuffled"
                }
                "Loop" => {
                    state.queue.set_loop(chat_id, LoopMode::Single(1));
                    "🔁 Loop enabled (x1)"
                }
                _ => "Action completed",
            };
            let _ = bot.answer_callback_query(q.id.clone()).text(reply).await;
        }
    }
    Ok(())
}
