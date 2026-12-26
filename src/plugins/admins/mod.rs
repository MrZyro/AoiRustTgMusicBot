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

/// Explicit skips bypass repeat mode. Publish a new panel only after playback starts.
async fn skip_tracks(
    bot: &Bot,
    state: &Arc<AppState>,
    chat_id: i64,
    count: usize,
    autoplay: bool,
) -> bool {
    let seed = state.queue.current(chat_id);
    let mut next = state.queue.skip_n(chat_id, count);
    let mut started: Option<crate::core::music::QueuedTrack> = None;
    while let Some(track) = next.take() {
        match crate::plugins::play::start_playback(bot, state, chat_id, &track).await {
            Ok(()) => { started = Some(track); break; }
            Err(e) => {
                tracing::warn!("skip: track failed in {chat_id}: {e}");
                state.queue.remove_track(chat_id, &track.id);
                next = state.queue.current(chat_id);
            }
        }
    }
    // Skipping the last track with autoplay ON brings a similar
    // song instead of ending the session.
    if started.is_none() && autoplay {
        if let Some(mut seed) = seed {
            // One broken autoplay pick (e.g. media API 502/403 on
            // download) must not end the session: fetch a fresh
            // autoplay track seeded by the failed one (so it is
            // excluded) and retry, bounded like auto-advance.
            for _ in 0..10 {
                let Some(track) = state
                    .platforms
                    .autoplay_next(&state.queue, chat_id, &seed)
                    .await
                else {
                    break;
                };
                match crate::plugins::play::start_playback(bot, state, chat_id, &track).await {
                    Ok(()) => {
                        started = Some(track);
                        break;
                    }
                    Err(e) => {
                        // Voice chat ended / assistant no longer in
                        // the call: no other track can stream either.
                        let msg = e.to_string();
                        tracing::warn!("skip autoplay failed in {chat_id}: {e}");
                        state.queue.remove_track(chat_id, &track.id);
                        if msg.contains("GROUPCALL_FORBIDDEN")
                            || msg.contains("GROUPCALL_INVALID")
                        {
                            break;
                        }
                        seed = track;
                    }
                }
            }
        }
    }
    if let Some(track) = started {
        let _ = state
            .panels
            .spawn_now_playing(&state.tg_rich, &state.queue, chat_id, &track, autoplay)
            .await;
    } else {
        let _ = state.voice.stop_stream(chat_id).await;
        return false;
    }
    true
}

async fn seek_track(state: &AppState, chat_id: i64, delta: i64) -> anyhow::Result<Option<u64>> {
    let Some(track) = state.queue.current(chat_id) else { return Ok(None) };
    let pos = track.seek_target(delta);
    state.voice.seek_stream(chat_id, pos).await?;
    Ok(state.queue.commit_position(chat_id, &track.id, pos, false).then_some(pos))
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
            if !skip_tracks(bot, state, target_chat, count, autoplay).await {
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
            let secs = args.trim().parse::<i64>().unwrap_or(10).saturating_abs();
            let delta = if cmd.contains("back") { -secs } else { secs };
            let text = match seek_track(state, target_chat, delta).await {
                Ok(Some(pos)) => format!(
                    "{} {}",
                    pe("FORWARD_ARROW"),
                    trf(state, &lang, "admin_seeked", &[&fmt_secs(pos), &escape_html(&user_name)])
                ),
                Ok(None) => rich_md(&state.i18n.get(&lang, "admin_30")),
                Err(e) => trf(state, &lang, "admin_seek_failed", &[&escape_html(&e.to_string())]),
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
                if !skip_tracks(bot, state, target_chat, 1, autoplay).await {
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

    let page = if data.starts_with("PanelMarkup ") {
        Some(Some(0))
    } else if data.starts_with("MainMarkup ") {
        Some(None)
    } else if let Some(rest) = data.strip_prefix("Pages ") {
        let mut parts = rest.split('|');
        let dir = parts.next();
        let current = parts.next().and_then(|v| v.parse::<u8>().ok()).unwrap_or(0) % 3;
        let step = if dir == Some("Back") { 2 } else { 1 };
        Some(Some((current + step) % 3))
    } else {
        None
    };
    if let Some(page) = page {
        let _ = state.tg_rich.answer_callback(&q.id.0, None, false).await;
        state.panels.set_page(
            &state.tg_rich, &state.queue, msg_chat_id, msg_id, page,
            state.db.is_autoplay(msg_chat_id),
        ).await;
        return Ok(());
    }

    if let Some(id) = data.strip_prefix("add_playlist ") {
        let current = state.queue.current(msg_chat_id);
        let vidid = if id.is_empty() {
            current.as_ref().map(|t| t.id.as_str()).unwrap_or_default()
        } else {
            id
        };
        let title = current.as_ref().map(|t| t.title.as_str()).unwrap_or(vidid);
        let added = !vidid.is_empty() && state.db
            .add_to_playlist(q.from.id.0, vidid.to_string(), title.to_string());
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
            skip_tracks(bot, state, chat_id, 1, autoplay).await;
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
            "Pp" | "Pause" | "Resume" => {
                let paused = action == "Pause" || (action == "Pp" && !state.queue.is_paused(chat_id));
                let result = if paused {
                    state.voice.pause_stream(chat_id).await
                } else {
                    state.voice.resume_stream(chat_id).await
                };
                if result.is_err() {
                    let _ = state.tg_rich.answer_callback(&q.id.0, Some(&tr(state, &lang, "playback_failed")), true).await;
                    return Ok(());
                }
                state.queue.set_paused(chat_id, paused);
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
            "Replay" => {
                if let Some(mut track) = state.queue.current(chat_id) {
                    track.position_secs = 0;
                    if crate::plugins::play::start_playback(bot, state, chat_id, &track).await.is_err()
                        || !state.queue.commit_position(chat_id, &track.id, 0, true)
                    {
                        let _ = state.tg_rich.answer_callback(&q.id.0, Some(&tr(state, &lang, "playback_failed")), true).await;
                        return Ok(());
                    }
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
                skip_tracks(bot, state, chat_id, 1, autoplay).await;
            }
            "Stop" => {
                state.queue.clear(chat_id);
                let _ = state.voice.stop_stream(chat_id).await;
                let _ = state
                    .tg_rich
                    .answer_callback(&q.id.0, Some(&tr(state, &lang, "admin_stopped")), false)
                    .await;
            }
            "Mute" | "Unmute" => {
                let muted = action == "Mute";
                if state.voice.mute_stream(chat_id, muted).await.is_err() {
                    let _ = state.tg_rich.answer_callback(&q.id.0, Some(&tr(state, &lang, "playback_failed")), true).await;
                    return Ok(());
                }
                state.queue.set_muted(chat_id, muted);
                let key = if muted { "admin_muted" } else { "admin_unmuted" };
                let _ = state.tg_rich.answer_callback(&q.id.0, Some(&tr(state, &lang, key)), false).await;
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
            "1" | "2" | "3" | "4" => {
                let (delta, key) = match action {
                    "1" => (-10, "admin_seek_back_10"),
                    "2" => (10, "admin_seek_fwd_10"),
                    "3" => (-30, "admin_seek_back_30"),
                    _ => (30, "admin_seek_fwd_30"),
                };
                let (alert, failed) = match seek_track(state, chat_id, delta).await {
                    Ok(Some(pos)) => (trf(state, &lang, key, &[&fmt_secs(pos)]), false),
                    Ok(None) => (tr(state, &lang, "admin_nothing_playing"), true),
                    Err(_) => (tr(state, &lang, "playback_failed"), true),
                };
                let _ = state.tg_rich.answer_callback(&q.id.0, Some(&alert), failed).await;
                state.panels.refresh_panel(&state.tg_rich, &state.queue, chat_id, autoplay).await;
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
