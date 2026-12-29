//! Playback admin controls (`/pause`, `/resume`, `/skip`, `/stop`, `/shuffle`,
//! `/loop`, `/seek`, `/seekback`, `/vcmute`, `/vcunmute`, `/voteskip`, `/auth`,
//! `/unauth`, `/authusers`) and Now Playing callbacks (`ADMIN ...`, `PanelMarkup`,
//! `MainMarkup`, `Pages`, `VSkip`, `GetTimer`, `add_playlist`) — 1:1 parity with `AoiTgMusicBot-main`.

use crate::core::music::LoopMode;
use crate::core::AppState;
use crate::core::bot::PlaybackRequest;
use crate::core::voice::SkipOutcome;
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

async fn seek_track(state: &AppState, chat_id: i64, delta: i64) -> anyhow::Result<Option<u64>> {
    let _transition = state.voice.transition(chat_id).await;
    let Some(track) = state.queue.current(chat_id) else { return Ok(None) };
    let pos = track.seek_target(delta);
    state.voice.seek_stream(chat_id, pos).await?;
    Ok(state.queue.commit_position(chat_id, &track.id, pos, false).then_some(pos))
}

/// Return the outcome to the original command's progress reply. Never
/// infer a successful skip just because a request reached the voice engine.
pub(crate) async fn handle_control(job: &PlaybackRequest) -> String {
    let state = &job.state;
    let lang = &job.lang;
    let target = job.target;
    let uid = job.msg.from.as_ref().map_or(0, |user| user.id.0);
    let user = job
        .msg
        .from
        .as_ref()
        .map(|u| escape_html(&u.full_name()))
        .unwrap_or_else(|| job.tr("admin_default_name"));
    let base = job.cmd.strip_prefix('c').unwrap_or(&job.cmd);
    if base != "voteskip" {
        match state.playback_access(&job.bot, target, uid).await {
            Ok(true) => {}
            Ok(false) => return job.tr("admin_playback_only"),
            Err(()) => return job.tr("music_permission_error"),
        }
    }
    if job.session.is_cancelled() {
        return job.tr("music_cancelled");
    }
    if matches!(base, "stop" | "end") {
        if state.voice.stop_stream(target).await.is_err() {
            return trf(state, lang, "music_failed", &[&job.cmd]);
        }
        return format_lang(&rich_md(&job.tr("admin_9")), &[&user]);
    }
    if !state.voice.is_active(target) {
        return job.tr("admin_nothing_playing");
    }
    let args = job.args.trim();
    let failure = |error: anyhow::Error| {
        tracing::warn!("Playback control /{base} failed in {target}: {error}");
        if job.session.is_cancelled() {
            job.tr("music_cancelled")
        } else {
            trf(state, lang, "music_failed", &[&job.cmd])
        }
    };
    let result = match base {
        "pause" | "resume" | "mute" | "unmute" | "vcmute" | "vcunmute" => {
            let (outcome, key) = match base {
                "pause" => (state.voice.pause_stream(target).await, "admin_2"),
                "resume" => (state.voice.resume_stream(target).await, "admin_4"),
                "mute" | "vcmute" => (state.voice.mute_stream(target, true).await, "admin_6"),
                _ => (state.voice.mute_stream(target, false).await, "admin_8"),
            };
            if let Err(e) = outcome {
                return failure(e);
            }
            format_lang(&rich_md(&job.tr(key)), &[&user])
        }
        "skip" | "voteskip" => {
            let count = if base == "voteskip" {
                let required = state.config.vote_skip_limit.max(1);
                let (votes, passed) = state.queue.vote_skip(target, uid, required);
                if !passed {
                    return trf(
                        state,
                        lang,
                        "admin_voteskip_recorded",
                        &[&votes.to_string(), &required.to_string()],
                    );
                }
                1
            } else if args.is_empty() {
                1
            } else {
                match args.parse::<usize>() {
                    Ok(n) if n > 0 => n,
                    _ => return job.tr("admin_13"),
                }
            };
            if count > 1 && count > state.queue.list(target).len() {
                return trf(
                    state,
                    lang,
                    "admin_15",
                    &[&state.queue.list(target).len().to_string()],
                );
            }
            return match state.voice.skip(target, count).await {
                SkipOutcome::Started(title) => format!(
                    "{} · <b>{}</b>",
                    job.tr("admin_skipped"),
                    escape_html(&title)
                ),
                SkipOutcome::Empty => format_lang(&rich_md(&job.tr("admin_10")), &[&user]),
                SkipOutcome::Cancelled => job.tr("music_cancelled"),
                SkipOutcome::Changed => job.tr("music_changed"),
                SkipOutcome::Failed => job.tr("music_skip_failed"),
                SkipOutcome::TimedOut => trf(state, lang, "music_timeout", &[&job.cmd]),
            };
        }
        "shuffle" => {
            let key = if state.queue.shuffle(target) == 0 {
                "admin_21"
            } else {
                "admin_23"
            };
            format_lang(&rich_md(&job.tr(key)), &[&user])
        }
        "loop" => {
            let mode = match args.to_ascii_lowercase().as_str() {
                "disable" | "off" | "0" => LoopMode::Off,
                "enable" | "queue" | "all" => LoopMode::Queue,
                n => match n.parse::<u32>() {
                    Ok(v) if (1..=10).contains(&v) => LoopMode::Single(v),
                    _ => return rich_md(&job.tr("admin_24")),
                },
            };
            state.queue.set_loop(target, mode);
            return trf(
                state,
                lang,
                "admin_loop_mode",
                &[&format!("{mode:?}"), &user],
            );
        }
        "seek" | "seekback" => {
            let secs = if args.is_empty() {
                10
            } else {
                match args.parse::<i64>() {
                    Ok(n) if n > 0 => n,
                    _ => return rich_md(&job.tr("admin_29")),
                }
            };
            let delta = if base == "seekback" { -secs } else { secs };
            match seek_track(state, target, delta).await {
                Ok(Some(pos)) => trf(state, lang, "admin_seeked", &[&fmt_secs(pos), &user]),
                Ok(None) => return job.tr("admin_nothing_playing"),
                Err(e) => return failure(e),
            }
        }
        _ => return job.tr("command_unknown"),
    };
    state
        .panels
        .refresh_panel(
            &state.tg_rich,
            &state.queue,
            target,
            state.db.is_autoplay(target),
        )
        .await;
    result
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
    let user_name = msg
        .from
        .as_ref()
        .map(|u| u.full_name())
        .unwrap_or_else(|| tr(state, &lang, "admin_default_name"));

    // Permission gate — previously ANY member could pause/skip/stop and
    // even /auth themselves into permanent playback control.
    let uid = msg.from.as_ref().map(|u| u.id.0).unwrap_or(0);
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
        "authusers" => true,
        _ => state.can_moderate(bot, chat_id, uid).await,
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

    match cmd {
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
                if state.db.remove_auth_user(chat_id, target_uid).await.is_err() {
                    state.tg_rich.command_reply(chat_id, msg.id.0, &trf(state, &lang, "music_failed", &[cmd])).await;
                    return Ok(());
                }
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
            } else {
                state.tg_rich.command_reply(chat_id, msg.id.0, &rich_md(&tr(state, &lang, "general_1"))).await;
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
            trf(state, &lang, "admin_playlist_added", &[title])
        } else {
            tr(state, &lang, "admin_playlist_already")
        };
        let _ = state
            .tg_rich
            .answer_callback(&q.id.0, Some(&msg_txt), false)
            .await;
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
                let _transition = state.voice.transition(chat_id).await;
                if let Some(mut track) = state.queue.current(chat_id) {
                    track.position_secs = 0;
                    if state.voice.change_stream(chat_id, track.clone()).await.is_err()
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
            "Stop" => {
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
