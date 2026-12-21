//! Playback admin controls (`/pause`, `/resume`, `/skip`, `/stop`, `/shuffle`,
//! `/loop`, `/seek`, `/seekback`, `/vcmute`, `/vcunmute`, `/voteskip`, `/auth`,
//! `/unauth`, `/authusers`) and Now Playing callbacks (`ADMIN ...`, `PanelMarkup`,
//! `MainMarkup`, `Pages`, `VSkip`, `GetTimer`, `add_playlist`) — 1:1 parity with `AoiTgMusicBot-main`.

use crate::core::music::LoopMode;
use crate::core::AppState;
use crate::utils::premium_emoji::{escape_html, pe};
use crate::utils::rich_msg::{format_lang, rich_md};
use crate::utils::rich_panels::fmt_secs;
use std::sync::Arc;
use teloxide::prelude::*;

/// i18n shortcut: `state.i18n.get(lang, key)`.
fn tr(state: &Arc<AppState>, lang: &str, key: &str) -> String {
    state.i18n.get(lang, key)
}

/// i18n shortcut with `{0}`/`{1}` placeholders via `format_lang`.
fn trf(state: &Arc<AppState>, lang: &str, key: &str, args: &[&str]) -> String {
    format_lang(&state.i18n.get(lang, key), args)
}

pub async fn handle_admin_music_command(
    bot: &Bot,
    msg: &Message,
    state: &Arc<AppState>,
    cmd: &str,
    args: &str,
) -> ResponseResult<()> {
    let chat_id = msg.chat.id.0;
    let lang = state.db.get_lang(chat_id).await;
    let target_chat = if cmd.starts_with('c') {
        state.db.get_cmode(chat_id).unwrap_or(chat_id)
    } else {
        chat_id
    };
    let user_name = msg
        .from
        .as_ref()
        .map(|u| u.full_name())
        .unwrap_or_else(|| tr(state, &lang, "admin_default_name"));
    let autoplay = state.db.is_autoplay(target_chat);

    // Permission gate — previously ANY member could pause/skip/stop and
    // even /auth themselves into permanent playback control.
    let uid = msg.from.as_ref().map(|u| u.id.0).unwrap_or(0);
    let base_cmd = cmd.trim_start_matches('c');
    // /activevoice etc. are sudo-only in Python even though they live in
    // this handler; /reboot needs a chat admin (Python: can_manage_video_chats).
    // Exact cmd match: there is no /creboot.
    let sudo_only = matches!(
        cmd,
        "activevoice" | "activevc" | "activevideo" | "activevd" | "ac"
    );
    let allowed = match cmd {
        "activevoice" | "activevc" | "activevideo" | "activevd" | "ac" => {
            state.is_owner_or_sudo(uid)
        }
        "reboot" => state.can_moderate(bot, chat_id, uid).await,
        _ => match base_cmd {
            "voteskip" | "authusers" => true,
            "auth" | "unauth" => state.can_moderate(bot, target_chat, uid).await,
            _ => state.can_control_playback(bot, target_chat, uid).await,
        },
    };
    if !allowed {
        let text = if sudo_only {
            tr(state, &lang, "sudo_only")
        } else {
            tr(state, &lang, "admin_playback_only")
        };
        let _ = state
            .tg_rich
            .send_message(chat_id, &text, None, Some(msg.id.0), true)
            .await;
        return Ok(());
    }

    match base_cmd {
        "pause" => {
            if let Err(e) = state.voice.pause_stream(target_chat).await {
                let _ = state.tg_rich.send_message(chat_id, &trf(state, &lang, "admin_error", &[&escape_html(&e.to_string())]), None, Some(msg.id.0), true).await;
                return Ok(());
            }
            state.queue.set_paused(target_chat, true);
            let text = rich_md(&format_lang(
                &state.i18n.get(&lang, "admin_2"),
                &[&escape_html(&user_name)],
            ));
            let _ = state
                .tg_rich
                .send_message(chat_id, &text, None, Some(msg.id.0), true)
                .await;
            state
                .panels
                .refresh_panel(&state.tg_rich, &state.queue, target_chat, autoplay)
                .await;
        }
        "resume" => {
            if let Err(e) = state.voice.resume_stream(target_chat).await {
                let _ = state.tg_rich.send_message(chat_id, &trf(state, &lang, "admin_error", &[&escape_html(&e.to_string())]), None, Some(msg.id.0), true).await;
                return Ok(());
            }
            state.queue.set_paused(target_chat, false);
            let text = rich_md(&format_lang(
                &state.i18n.get(&lang, "admin_4"),
                &[&escape_html(&user_name)],
            ));
            let _ = state
                .tg_rich
                .send_message(chat_id, &text, None, Some(msg.id.0), true)
                .await;
            state
                .panels
                .refresh_panel(&state.tg_rich, &state.queue, target_chat, autoplay)
                .await;
        }
        "skip" => {
            let count = args.trim().parse::<usize>().unwrap_or(1).max(1);
            let seed = state.queue.current(target_chat);
            let mut next = state.queue.skip_n(target_chat, count);
            let mut started: Option<crate::core::music::QueuedTrack> = None;
            while let Some(track) = next.take() {
                match crate::plugins::play::start_playback(bot, state, target_chat, &track).await {
                    Ok(()) => { started = Some(track); break; }
                    Err(e) => {
                        tracing::warn!("skip: track failed in {target_chat}: {e}");
                        state.queue.remove_track(target_chat, &track.id);
                        next = state.queue.current(target_chat);
                    }
                }
            }
            // Skipping the last track with autoplay ON brings a similar
            // song instead of ending the session.
            if started.is_none() && autoplay {
                if let Some(seed) = seed {
                    if let Some(track) = state
                        .platforms
                        .autoplay_next(&state.queue, target_chat, &seed)
                        .await
                    {
                        match crate::plugins::play::start_playback(bot, state, target_chat, &track).await {
                            Ok(()) => started = Some(track),
                            Err(e) => {
                                tracing::warn!("skip autoplay failed in {target_chat}: {e}");
                                state.queue.remove_track(target_chat, &track.id);
                            }
                        }
                    }
                }
            }
            if let Some(track) = started {
                let _ = state
                    .panels
                    .spawn_now_playing(&state.tg_rich, &state.queue, target_chat, &track, autoplay)
                    .await;
            } else {
                let _ = state.voice.stop_stream(target_chat).await;
                let text = rich_md(&format_lang(
                    &state.i18n.get(&lang, "admin_6"),
                    &[&escape_html(&user_name)],
                ));
                let _ = state
                    .tg_rich
                    .send_message(chat_id, &text, None, Some(msg.id.0), true)
                    .await;
            }
        }
        "stop" | "end" => {
            state.queue.clear(target_chat);
            let _ = state.voice.stop_stream(target_chat).await;
            if let Some((_, old)) = state.panels.active.remove(&target_chat) {
                let _ = state.tg_rich.delete_message(target_chat, old.message_id).await;
            }
            let text = rich_md(&format_lang(
                &state.i18n.get(&lang, "admin_9"),
                &[&escape_html(&user_name)],
            ));
            let _ = state
                .tg_rich
                .send_message(chat_id, &text, None, Some(msg.id.0), true)
                .await;
        }
        "shuffle" => {
            let count = state.queue.shuffle(target_chat);
            let text = rich_md(&format_lang(
                &state.i18n.get(&lang, "admin_16"),
                &[&escape_html(&user_name)],
            ));
            let _ = state
                .tg_rich
                .send_message(
                    chat_id,
                    &format!("{text} ({count})"),
                    None,
                    Some(msg.id.0),
                    true,
                )
                .await;
            state
                .panels
                .refresh_panel(&state.tg_rich, &state.queue, target_chat, autoplay)
                .await;
        }
        "loop" => {
            let arg = args.trim().to_ascii_lowercase();
            let mode = match arg.as_str() {
                "disable" | "off" | "0" => LoopMode::Off,
                "enable" | "queue" | "all" => LoopMode::Queue,
                n => match n.parse::<u32>() {
                    Ok(v) if (1..=10).contains(&v) => LoopMode::Single(v),
                    _ => LoopMode::Queue,
                },
            };
            state.queue.set_loop(target_chat, mode);
            let text = format!(
                "{} {}",
                pe("REPEAT"),
                trf(
                    state,
                    &lang,
                    "admin_loop_mode",
                    &[&format!("{mode:?}"), &escape_html(&user_name)]
                )
            );
            let _ = state
                .tg_rich
                .send_message(chat_id, &text, None, Some(msg.id.0), true)
                .await;
        }
        "seek" | "seekback" => {
            let secs = args.trim().parse::<i64>().unwrap_or(10);
            let delta = if cmd.contains("back") { -secs.abs() } else { secs.abs() };
            let text = match state.queue.seek(target_chat, delta) {
                Some(pos) => {
                    // Actually seek the stream (was only moving a counter).
                    match state.voice.seek_stream(target_chat, pos).await {
                        Ok(()) => format!(
                            "{} {}",
                            pe("FORWARD_ARROW"),
                            trf(
                                state,
                                &lang,
                                "admin_seeked",
                                &[&fmt_secs(pos), &escape_html(&user_name)]
                            )
                        ),
                        Err(e) => {
                            trf(state, &lang, "admin_seek_failed", &[&escape_html(&e.to_string())])
                        }
                    }
                }
                // admin_23 is the shuffle-success text with a {0} slot;
                // seek with nothing playing is admin_30.
                None => rich_md(&state.i18n.get(&lang, "admin_30")),
            };
            let _ = state
                .tg_rich
                .send_message(chat_id, &text, None, Some(msg.id.0), true)
                .await;
            state
                .panels
                .refresh_panel(&state.tg_rich, &state.queue, target_chat, autoplay)
                .await;
        }
        "vcmute" | "mute" => {
            if let Err(e) = state.voice.mute_stream(target_chat, true).await {
                let _ = state.tg_rich.send_message(chat_id, &trf(state, &lang, "admin_error", &[&escape_html(&e.to_string())]), None, Some(msg.id.0), true).await;
                return Ok(());
            }
            state.queue.set_muted(target_chat, true);
            let text = rich_md(&format_lang(
                &state.i18n.get(&lang, "admin_10"),
                &[&escape_html(&user_name)],
            ));
            let _ = state
                .tg_rich
                .send_message(chat_id, &text, None, Some(msg.id.0), true)
                .await;
        }
        "vcunmute" | "unmute" => {
            if let Err(e) = state.voice.mute_stream(target_chat, false).await {
                let _ = state.tg_rich.send_message(chat_id, &trf(state, &lang, "admin_error", &[&escape_html(&e.to_string())]), None, Some(msg.id.0), true).await;
                return Ok(());
            }
            state.queue.set_muted(target_chat, false);
            let text = rich_md(&format_lang(
                &state.i18n.get(&lang, "admin_12"),
                &[&escape_html(&user_name)],
            ));
            let _ = state
                .tg_rich
                .send_message(chat_id, &text, None, Some(msg.id.0), true)
                .await;
        }
        "voteskip" => {
            let uid = msg.from.as_ref().map(|u| u.id.0).unwrap_or(0);
            let required = state.config.vote_skip_limit.max(1);
            let (count, passed) = state.queue.vote_skip(target_chat, uid, required);
            if passed {
                let seed = state.queue.current(target_chat);
                let mut next = state.queue.advance(target_chat);
                if next.is_none() && autoplay {
                    if let Some(seed) = seed {
                        next = state
                            .platforms
                            .autoplay_next(&state.queue, target_chat, &seed)
                            .await;
                    }
                }
                if let Some(track) = next {
                    let _ = crate::plugins::play::start_playback(bot, state, target_chat, &track).await;
                    let _ = state
                        .panels
                        .spawn_now_playing(&state.tg_rich, &state.queue, target_chat, &track, autoplay)
                        .await;
                } else {
                    let _ = state.voice.stop_stream(target_chat).await;
                    let _ = state
                        .tg_rich
                        .send_message(
                            chat_id,
                            &format!("{} {}", pe("CHECK_CIRCLE"), trf(state, &lang, "admin_voteskip_passed_ended", &[&count.to_string(), &required.to_string()])),
                            None,
                            Some(msg.id.0),
                            true,
                        )
                        .await;
                }
            } else {
                let _ = state
                    .tg_rich
                    .send_message(
                        chat_id,
                        &format!("{} {}", pe("USERS_GROUP"), trf(state, &lang, "admin_voteskip_recorded", &[&count.to_string(), &required.to_string()])),
                        None,
                        Some(msg.id.0),
                        true,
                    )
                    .await;
            }
        }
        "auth" => {
            if let Some(target_uid) = msg
                .reply_to_message()
                .and_then(|r| r.from.as_ref())
                .map(|u| u.id.0)
                .or_else(|| args.trim().parse::<u64>().ok())
            {
                if let Err(e) = state.db.add_auth_user(chat_id, target_uid).await {
                    let _ = state.tg_rich.send_message(chat_id, &trf(state, &lang, "admin_auth_save_failed", &[&escape_html(&e.to_string())]), None, Some(msg.id.0), true).await;
                    return Ok(());
                }
                let _ = state
                    .tg_rich
                    .send_message(
                        chat_id,
                        &format!("{} {}", pe("CHECK_CIRCLE"), trf(state, &lang, "admin_auth_added", &[&target_uid.to_string()])),
                        None,
                        Some(msg.id.0),
                        true,
                    )
                    .await;
            } else {
                let text = rich_md(&state.i18n.get(&lang, "general_1"));
                let _ = state
                    .tg_rich
                    .send_message(chat_id, &text, None, Some(msg.id.0), true)
                    .await;
            }
        }
        "unauth" => {
            if let Some(target_uid) = msg
                .reply_to_message()
                .and_then(|r| r.from.as_ref())
                .map(|u| u.id.0)
                .or_else(|| args.trim().parse::<u64>().ok())
            {
                let _ = state.db.remove_auth_user(chat_id, target_uid).await;
                let _ = state
                    .tg_rich
                    .send_message(
                        chat_id,
                        &format!("{} {}", pe("CHECK_CIRCLE"), trf(state, &lang, "admin_auth_removed", &[&target_uid.to_string()])),
                        None,
                        Some(msg.id.0),
                        true,
                    )
                    .await;
            }
        }
        "authusers" => {
            let users: Vec<String> = state
                .db
                .auth_users_cache
                .get(&chat_id)
                .map(|s| s.iter().map(|id| format!("• <code>{id}</code>")).collect())
                .unwrap_or_default();
            let title = tr(state, &lang, "admin_auth_users_title");
            let text = if users.is_empty() {
                format!(
                    "{} {title}\n\n{}",
                    pe("SHIELD_ADMIN"),
                    tr(state, &lang, "admin_no_auth_users")
                )
            } else {
                format!("{} {title}\n\n{}", pe("SHIELD_ADMIN"), users.join("\n"))
            };
            let _ = state
                .tg_rich
                .send_message(chat_id, &text, None, Some(msg.id.0), true)
                .await;
        }
        // Chat-level reboot (Python sudo/heroku.py): stop this chat's
        // stream, clear its queue and make the assistant leave, so the
        // next /play rejoins fresh. Does NOT restart the process.
        // Linked channel (channelplay) is rebooted too, like Python.
        "reboot" if cmd == "reboot" => {
            let mut targets = vec![chat_id];
            if let Some(linked) = state.db.get_cmode(chat_id) {
                if linked != chat_id {
                    targets.push(linked);
                }
            }
            for target in &targets {
                state.queue.clear(*target);
                let _ = state.voice.stop_stream(*target).await;
                if let Some((_, old)) = state.panels.active.remove(target) {
                    let _ = state.tg_rich.delete_message(*target, old.message_id).await;
                }
            }
            let text = format!(
                "{} {}",
                pe("CHECK_CIRCLE"),
                trf(state, &lang, "admin_rebooted", &[&escape_html(&user_name)])
            );
            let _ = state
                .tg_rich
                .send_message(chat_id, &text, None, Some(msg.id.0), true)
                .await;
        }
        "activevoice" | "activevc" | "activevideo" | "activevd" | "ac" => {
            let video_only = matches!(cmd, "activevideo" | "activevd" | "ac");
            let mut calls = if video_only {
                state.voice.active_video_chats()
            } else {
                state.voice.active_voice_chats()
            };
            calls.sort_by_key(|c| c.chat_id);
            let title = if video_only {
                tr(state, &lang, "admin_active_video_title")
            } else {
                tr(state, &lang, "admin_active_voice_title")
            };
            let text = if calls.is_empty() {
                format!(
                    "{} <b>{title}</b>\n\n{}",
                    pe("SHIELD_ADMIN"),
                    trf(
                        state,
                        &lang,
                        "admin_no_active_chats",
                        &[&tr(
                            state,
                            &lang,
                            if video_only { "admin_video" } else { "admin_voice" }
                        )]
                    )
                )
            } else {
                let total = calls.len();
                let lines: Vec<String> = calls
                    .iter()
                    .take(50)
                    .map(|c| {
                        trf(
                            state,
                            &lang,
                            "admin_active_chat_line",
                            &[
                                &c.chat_id.to_string(),
                                &escape_html(&c.current_track.title),
                                &c.assistant_index.to_string(),
                                &format!("{:?}", c.status),
                                &if c.is_video {
                                    tr(state, &lang, "admin_video_suffix")
                                } else {
                                    String::new()
                                },
                            ],
                        )
                    })
                    .collect();
                let more = if total > 50 {
                    trf(state, &lang, "admin_more_chats", &[&(total - 50).to_string()])
                } else {
                    String::new()
                };
                format!(
                    "{} <b>{title}</b> ({total})\n\n{}{more}",
                    pe("SHIELD_ADMIN"),
                    lines.join("\n")
                )
            };
            let _ = state
                .tg_rich
                .send_message(chat_id, &text, None, Some(msg.id.0), true)
                .await;
        }
        _ => {}
    }
    Ok(())
}

/// Handle all Now Playing panel & playback admin callbacks:
/// `GetTimer`, `PanelMarkup`, `MainMarkup`, `Pages Back|...`, `Pages Forw|...`,
/// `ADMIN ...`, `VSkip|...`, `add_playlist ...`.
pub async fn handle_admin_callback(
    bot: &Bot,
    q: &CallbackQuery,
    state: &Arc<AppState>,
    data: &str,
) -> ResponseResult<()> {
    let Some(msg) = q.regular_message() else {
        return Ok(());
    };
    let msg_chat_id = msg.chat.id.0;
    let lang = state.db.get_lang(msg_chat_id).await;
    let msg_id = msg.id.0;
    let user_name = q.from.full_name();

    if data == "GetTimer" {
        if let Some(track) = state.queue.current(msg_chat_id) {
            let _ = state
                .tg_rich
                .answer_callback(
                    &q.id.0,
                    Some(&format!(
                        "⏱ {} / {}",
                        fmt_secs(track.position_secs),
                        track.duration_label
                    )),
                    false,
                )
                .await;
        } else {
            let _ = state
                .tg_rich
                .answer_callback(&q.id.0, Some(&tr(state, &lang, "admin_nothing_playing")), false)
                .await;
        }
        return Ok(());
    }

    if let Some(rest) = data.strip_prefix("PanelMarkup ") {
        let mut parts = rest.split('|');
        let vidid = parts.next().unwrap_or("");
        let chat_id = msg_chat_id;
        state
            .panels
            .show_menu(&state.tg_rich, &state.queue, chat_id, msg_id, vidid, 0)
            .await;
        let _ = state.tg_rich.answer_callback(&q.id.0, None, false).await;
        return Ok(());
    }

    if let Some(rest) = data.strip_prefix("MainMarkup ") {
        let mut parts = rest.split('|');
        let vidid = parts.next().unwrap_or("");
        let chat_id = msg_chat_id;
        let autoplay = state.db.is_autoplay(chat_id);
        state
            .panels
            .show_main(&state.tg_rich, &state.queue, chat_id, msg_id, vidid, autoplay)
            .await;
        let _ = state.tg_rich.answer_callback(&q.id.0, None, false).await;
        return Ok(());
    }

    if let Some(rest) = data.strip_prefix("Pages ") {
        let parts: Vec<&str> = rest.split('|').collect();
        if parts.len() >= 4 {
            let dir = parts[0];
            let cur_page = parts[1].parse::<u8>().unwrap_or(0);
            let vidid = parts[2];
            let chat_id = msg_chat_id;
            let next_page = if dir.eq_ignore_ascii_case("Back") {
                (cur_page + 2) % 3
            } else {
                (cur_page + 1) % 3
            };
            state
                .panels
                .show_menu(&state.tg_rich, &state.queue, chat_id, msg_id, vidid, next_page)
                .await;
        }
        let _ = state.tg_rich.answer_callback(&q.id.0, None, false).await;
        return Ok(());
    }

    if let Some(vidid) = data.strip_prefix("add_playlist ") {
        let title = state
            .queue
            .current(msg_chat_id)
            .map(|t| t.title)
            .unwrap_or_else(|| vidid.to_string());
        let added = state
            .db
            .add_to_playlist(q.from.id.0, vidid.to_string(), title.clone());
        let msg_txt = if added {
            trf(state, &lang, "admin_playlist_added", &[&title])
        } else {
            tr(state, &lang, "admin_playlist_already")
        };
        let _ = state
            .tg_rich
            .answer_callback(&q.id.0, Some(&msg_txt), false)
            .await;
        return Ok(());
    }

    if let Some(_cid_str) = data.strip_prefix("VSkip|") {
        let chat_id = msg_chat_id;
        let required = state.config.vote_skip_limit.max(1);
        let (count, passed) = state.queue.vote_skip(chat_id, q.from.id.0, required);
        let autoplay = state.db.is_autoplay(chat_id);
        if passed {
            let _ = state
                .tg_rich
                .answer_callback(&q.id.0, Some(&tr(state, &lang, "admin_voteskip_passed")), false)
                .await;
            let seed = state.queue.current(chat_id);
            let mut next = state.queue.advance(chat_id);
            if next.is_none() && autoplay {
                if let Some(seed) = seed {
                    next = state
                        .platforms
                        .autoplay_next(&state.queue, chat_id, &seed)
                        .await;
                }
            }
            if let Some(next) = next {
                let _ = crate::plugins::play::start_playback(bot, state, chat_id, &next).await;
                let _ = state
                    .panels
                    .spawn_now_playing(&state.tg_rich, &state.queue, chat_id, &next, autoplay)
                    .await;
            } else {
                let _ = state.voice.stop_stream(chat_id).await;
            }
        } else {
            let _ = state
                .tg_rich
                .answer_callback(
                    &q.id.0,
                    Some(&trf(state, &lang, "admin_voteskip_count", &[&count.to_string(), &required.to_string()])),
                    false,
                )
                .await;
        }
        return Ok(());
    }

    // `ADMIN <action>|<chat_id>` — embedded chat id is NEVER trusted
    // (cross-chat spoofing); the panel's own chat is authoritative.
    if let Some(rest) = data.strip_prefix("ADMIN ") {
        let mut parts = rest.split('|');
        let action = parts.next().unwrap_or("");
        let chat_id = msg_chat_id;
        if !state.can_control_playback(bot, chat_id, q.from.id.0).await {
            let _ = state
                .tg_rich
                .answer_callback(&q.id.0, Some(&tr(state, &lang, "admin_playback_only_alert")), true)
                .await;
            return Ok(());
        }
        let autoplay = state.db.is_autoplay(chat_id);

        match action {
            "Pp" => {
                let paused = !state.queue.is_paused(chat_id);
                state.queue.set_paused(chat_id, paused);
                if paused {
                    let _ = state.voice.pause_stream(chat_id).await;
                } else {
                    let _ = state.voice.resume_stream(chat_id).await;
                }
                let alert = if paused {
                    trf(state, &lang, "admin_paused_by", &[&user_name])
                } else {
                    trf(state, &lang, "admin_resumed_by", &[&user_name])
                };
                let _ = state.tg_rich.answer_callback(&q.id.0, Some(&alert), false).await;
                state
                    .panels
                    .refresh_panel(&state.tg_rich, &state.queue, chat_id, autoplay)
                    .await;
            }
            "Pause" => {
                state.queue.set_paused(chat_id, true);
                let _ = state.voice.pause_stream(chat_id).await;
                let _ = state
                    .tg_rich
                    .answer_callback(&q.id.0, Some(&tr(state, &lang, "admin_paused")), false)
                    .await;
                state
                    .panels
                    .refresh_panel(&state.tg_rich, &state.queue, chat_id, autoplay)
                    .await;
            }
            "Resume" => {
                state.queue.set_paused(chat_id, false);
                let _ = state.voice.resume_stream(chat_id).await;
                let _ = state
                    .tg_rich
                    .answer_callback(&q.id.0, Some(&tr(state, &lang, "admin_resumed")), false)
                    .await;
                state
                    .panels
                    .refresh_panel(&state.tg_rich, &state.queue, chat_id, autoplay)
                    .await;
            }
            "Replay" => {
                if let Some(track) = state.queue.replay_current(chat_id) {
                    let _ = crate::plugins::play::start_playback(bot, state, chat_id, &track).await;
                    let _ = state
                        .tg_rich
                        .answer_callback(&q.id.0, Some(&tr(state, &lang, "admin_replaying")), false)
                        .await;
                    state
                        .panels
                        .refresh_panel(&state.tg_rich, &state.queue, chat_id, autoplay)
                        .await;
                } else {
                    let _ = state
                        .tg_rich
                        .answer_callback(&q.id.0, Some(&tr(state, &lang, "admin_nothing_to_replay")), false)
                        .await;
                }
            }
            "Skip" => {
                let _ = state
                    .tg_rich
                    .answer_callback(&q.id.0, Some(&tr(state, &lang, "admin_skipped")), false)
                    .await;
                let seed = state.queue.current(chat_id);
                let mut next = state.queue.advance(chat_id);
                if next.is_none() && autoplay {
                    if let Some(seed) = seed {
                        next = state
                            .platforms
                            .autoplay_next(&state.queue, chat_id, &seed)
                            .await;
                    }
                }
                if let Some(next) = next {
                    let _ = crate::plugins::play::start_playback(bot, state, chat_id, &next).await;
                    let _ = state
                        .panels
                        .spawn_now_playing(&state.tg_rich, &state.queue, chat_id, &next, autoplay)
                        .await;
                } else {
                    let _ = state.voice.stop_stream(chat_id).await;
                    if let Some((_, old)) = state.panels.active.remove(&chat_id) {
                        let _ = state.tg_rich.delete_message(chat_id, old.message_id).await;
                    }
                }
            }
            "Stop" => {
                state.queue.clear(chat_id);
                let _ = state.voice.stop_stream(chat_id).await;
                if let Some((_, old)) = state.panels.active.remove(&chat_id) {
                    let _ = state.tg_rich.delete_message(chat_id, old.message_id).await;
                }
                let _ = state
                    .tg_rich
                    .answer_callback(&q.id.0, Some(&tr(state, &lang, "admin_stopped")), false)
                    .await;
            }
            "Mute" => {
                let _ = state.voice.mute_stream(chat_id, true).await;
                state.queue.set_muted(chat_id, true);
                let _ = state
                    .tg_rich
                    .answer_callback(&q.id.0, Some(&tr(state, &lang, "admin_muted")), false)
                    .await;
            }
            "Unmute" => {
                let _ = state.voice.mute_stream(chat_id, false).await;
                state.queue.set_muted(chat_id, false);
                let _ = state
                    .tg_rich
                    .answer_callback(&q.id.0, Some(&tr(state, &lang, "admin_unmuted")), false)
                    .await;
            }
            "Shuffle" => {
                let n = state.queue.shuffle(chat_id);
                let _ = state
                    .tg_rich
                    .answer_callback(&q.id.0, Some(&trf(state, &lang, "admin_shuffled", &[&n.to_string()])), false)
                    .await;
                state
                    .panels
                    .refresh_panel(&state.tg_rich, &state.queue, chat_id, autoplay)
                    .await;
            }
            "Loop" => {
                let next_mode = match state.queue.loop_mode(chat_id) {
                    LoopMode::Off => LoopMode::Queue,
                    LoopMode::Queue => LoopMode::Single(1),
                    LoopMode::Single(_) => LoopMode::Off,
                };
                state.queue.set_loop(chat_id, next_mode);
                let _ = state
                    .tg_rich
                    .answer_callback(&q.id.0, Some(&trf(state, &lang, "admin_loop_alert", &[&format!("{next_mode:?}")])), false)
                    .await;
            }
            "1" => {
                let pos = state.queue.seek(chat_id, -10).unwrap_or(0);
                let _ = state.voice.seek_stream(chat_id, pos).await;
                let _ = state
                    .tg_rich
                    .answer_callback(&q.id.0, Some(&trf(state, &lang, "admin_seek_back_10", &[&fmt_secs(pos)])), false)
                    .await;
                state
                    .panels
                    .refresh_panel(&state.tg_rich, &state.queue, chat_id, autoplay)
                    .await;
            }
            "2" => {
                let pos = state.queue.seek(chat_id, 10).unwrap_or(0);
                let _ = state.voice.seek_stream(chat_id, pos).await;
                let _ = state
                    .tg_rich
                    .answer_callback(&q.id.0, Some(&trf(state, &lang, "admin_seek_fwd_10", &[&fmt_secs(pos)])), false)
                    .await;
                state
                    .panels
                    .refresh_panel(&state.tg_rich, &state.queue, chat_id, autoplay)
                    .await;
            }
            "3" => {
                let pos = state.queue.seek(chat_id, -30).unwrap_or(0);
                let _ = state.voice.seek_stream(chat_id, pos).await;
                let _ = state
                    .tg_rich
                    .answer_callback(&q.id.0, Some(&trf(state, &lang, "admin_seek_back_30", &[&fmt_secs(pos)])), false)
                    .await;
                state
                    .panels
                    .refresh_panel(&state.tg_rich, &state.queue, chat_id, autoplay)
                    .await;
            }
            "4" => {
                let pos = state.queue.seek(chat_id, 30).unwrap_or(0);
                let _ = state.voice.seek_stream(chat_id, pos).await;
                let _ = state
                    .tg_rich
                    .answer_callback(&q.id.0, Some(&trf(state, &lang, "admin_seek_fwd_30", &[&fmt_secs(pos)])), false)
                    .await;
                state
                    .panels
                    .refresh_panel(&state.tg_rich, &state.queue, chat_id, autoplay)
                    .await;
            }
            _ => {
                let _ = state.tg_rich.answer_callback(&q.id.0, None, false).await;
            }
        }
        return Ok(());
    }

    let _ = state.tg_rich.answer_callback(&q.id.0, None, false).await;
    Ok(())
}
