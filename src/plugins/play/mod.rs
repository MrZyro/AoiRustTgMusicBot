//! Music & Video playback commands (`/play`, `/vplay`, `/playforce`, `/vplayforce`,
//! `/cplay`, `/cvplay`, `/stream`, `/channelplay`, `/autoplay`, `/playmode`)
//! and Autoplay / Suggestions callbacks — 1:1 parity with `AoiTgMusicBot-main`.

use crate::core::music::{QueuedTrack, StreamKind};
use crate::core::AppState;
use crate::utils::inline;
use crate::utils::premium_emoji::{escape_html, pe};
use crate::utils::rich_msg::{format_lang, pbtn, rich_md, BtnStyle, RichKeyboard};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use teloxide::prelude::*;
use teloxide::net::Download;
use teloxide::types::{ChatId, ChatMemberStatus, FileId, UserId};
use tracing::warn;

fn t(state: &AppState, lang: &str, key: &str) -> String {
    state.i18n.get(lang, key)
}

fn tf(state: &AppState, lang: &str, key: &str, args: &[&str]) -> String {
    format_lang(&state.i18n.get(lang, key), args)
}

/// Per-chat cooldown after a failed assistant join. Repeated /play in a
/// group whose invite keeps expiring hammered importChatInvite until
/// Telegram FLOOD_WAITed the assistant account (273s on 2026-12-21),
/// which then blocks joins in every other group too.
fn join_cooldowns() -> &'static Mutex<HashMap<i64, Instant>> {
    static MAP: OnceLock<Mutex<HashMap<i64, Instant>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

fn join_cooldown_remaining(chat: i64) -> Option<u64> {
    let map = join_cooldowns().lock().ok()?;
    let until = map.get(&chat)?;
    let remain = until.saturating_duration_since(Instant::now()).as_secs();
    if remain > 0 {
        Some(remain)
    } else {
        None
    }
}

fn set_join_cooldown(chat: i64, secs: u64) {
    if let Ok(mut map) = join_cooldowns().lock() {
        map.insert(chat, Instant::now() + Duration::from_secs(secs));
    }
}

/// Parse `FLOOD_WAIT (value: 273)` style errors into seconds.
fn flood_wait_secs(msg: &str) -> Option<u64> {
    if !msg.contains("FLOOD_WAIT") {
        return None;
    }
    let digits: String = msg
        .split("value:")
        .nth(1)
        .unwrap_or("")
        .chars()
        .skip_while(|c| !c.is_ascii_digit())
        .take_while(|c| c.is_ascii_digit())
        .collect();
    digits.parse::<u64>().ok().filter(|s| *s > 0)
}

async fn assistant_is_member(bot: &Bot, target_chat: i64, uid: u64) -> bool {
    match bot.get_chat_member(ChatId(target_chat), UserId(uid)).await {
        Ok(member) => matches!(
            member.status(),
            ChatMemberStatus::Owner
                | ChatMemberStatus::Administrator
                | ChatMemberStatus::Member
                | ChatMemberStatus::Restricted
        ),
        Err(_) => false,
    }
}

/// Make sure the assigned assistant is actually a member of the target
/// group/channel. This was missing entirely: for any group the assistant
/// had not manually joined, the voice-chat join always failed.
pub async fn ensure_assistant_in_group(
    bot: &Bot,
    state: &Arc<AppState>,
    target_chat: i64,
    assistant_index: usize,
) -> anyhow::Result<()> {
    let uid = state.assistants.assistant_user_id(assistant_index);
    if uid == 0 {
        return Ok(()); // cannot check; let the VC join surface the error
    }
    match bot.get_chat_member(ChatId(target_chat), UserId(uid)).await {
        Ok(member) => match member.status() {
            ChatMemberStatus::Owner
            | ChatMemberStatus::Administrator
            | ChatMemberStatus::Member => return Ok(()),
            ChatMemberStatus::Restricted => return Ok(()),
            ChatMemberStatus::Banned => {
                // Unban first, otherwise the invite join will fail.
                // A banned user checking a fresh invite link gets
                // INVITE_HASH_EXPIRED from Telegram, which is exactly
                // what chat -1002562168076 kept showing (2026-12-22
                // 05:17Z: fresh, non-revoked link dead at check time),
                // so log whether the unban actually landed.
                match bot.unban_chat_member(ChatId(target_chat), UserId(uid)).await {
                    Ok(_) => warn!("assistant was banned in chat {target_chat}; unbanned"),
                    Err(e) => {
                        warn!("assistant unban failed for chat {target_chat}: {e}");
                        // Banned assistant + no restrict rights: every
                        // invite link will read INVITE_HASH_EXPIRED to it,
                        // so retrying invites only wastes calls. Tell the
                        // group exactly what an admin must do instead.
                        // No cooldown: the next /play retries the unban,
                        // so granting permission fixes it immediately.
                        return Err(anyhow::anyhow!(
                            "the assistant account is banned in this group and I do not have permission to unban it. A group admin needs to unban the assistant account, or give me the 'Ban users' permission, then try /play again"
                        ));
                    }
                }
            }
            ChatMemberStatus::Left => {
                warn!("assistant status in chat {target_chat}: left (not a member)");
            }
        },
        Err(e) => {
            warn!("assistant member check failed for chat {target_chat}: {e}");
        }
    }
    // Membership check above runs first, so manually adding the assistant
    // bypasses the cooldown immediately.
    if let Some(remain) = join_cooldown_remaining(target_chat) {
        return Err(anyhow::anyhow!(
            "assistant could not join this group (invite link expired / flood wait); add the assistant to the group manually or retry in {remain}s"
        ));
    }
    let lang = state.db.get_lang(target_chat).await;
    // Public group/channel: join by username (channels.joinChannel).
    // join_link only imports invite hashes, so a t.me/<username> link
    // handed to it fails as a bogus hash; use join_public_chat instead.
    if let Ok(chat) = bot.get_chat(ChatId(target_chat)).await {
        if let Some(username) = chat.username() {
            if !username.is_empty() {
                match state
                    .assistants
                    .join_public_chat(assistant_index, username)
                    .await
                {
                    Ok(()) => return Ok(()),
                    Err(e) => {
                        if assistant_is_member(bot, target_chat, uid).await {
                            return Ok(());
                        }
                        warn!(
                            "assistant public join failed for chat {target_chat} (@{username}): {e}; falling back to invite link"
                        );
                        if let Some(secs) = flood_wait_secs(&e.to_string()) {
                            set_join_cooldown(target_chat, secs);
                            return Err(e);
                        }
                    }
                }
            }
        }
    }
    // Assistant is not in the group: create an invite link and join with
    // it. create_chat_invite_link (not export_) so the group's primary
    // link is not revoked; a revoked/expired hash surfaced as
    // INVITE_HASH_EXPIRED and killed playback. Retry once with a fresh
    // link if the hash still expires under us.
    let mut last_err: Option<anyhow::Error> = None;
    for attempt in 0..2 {
        // Second attempt after an expired-hash failure: unban again
        // (a ban makes fresh links read as INVITE_HASH_EXPIRED to the
        // banned account) and use the group's primary invite link
        // instead of another created link, so the retry differs from
        // the attempt that just failed.
        let invite_link_override = if attempt == 1 {
            match bot.unban_chat_member(ChatId(target_chat), UserId(uid)).await {
                Ok(_) => warn!("assistant unbanned in chat {target_chat} before invite retry"),
                Err(e) => warn!("assistant unban before invite retry failed for chat {target_chat}: {e}"),
            }
            match bot.export_chat_invite_link(ChatId(target_chat)).await {
                Ok(link) => Some(link),
                Err(e) => {
                    warn!("primary invite export failed for chat {target_chat}: {e}; creating a fresh link instead");
                    None
                }
            }
        } else {
            None
        };
        let invite = bot
            .create_chat_invite_link(ChatId(target_chat))
            .await
            .map_err(|e| {
                anyhow::anyhow!(tf(
                    state,
                    &lang,
                    "assistant_invite_failed",
                    &[&e.to_string()]
                ))
            })?;
        let invite_link = invite_link_override
            .clone()
            .unwrap_or_else(|| invite.invite_link.clone());
        // Diagnostic (no hash logged): fresh links for chat
        // -1002562168076 kept surfacing as INVITE_HASH_EXPIRED on import
        // (2026-12-21). Log link metadata and the assistant-side
        // checkChatInvite result so the next recurrence shows whether
        // the hash is dead at creation or only dies on import.
        let link_kind = if invite_link.contains("/+") {
            "plus"
        } else if invite_link.contains("/joinchat/") {
            "joinchat"
        } else {
            "other"
        };
        warn!(
            "assistant invite created for chat {target_chat}: attempt={attempt} kind={link_kind} len={} creates_join_request={} is_primary={} is_revoked={} expire_date={:?} member_limit={:?}",
            invite_link.len(),
            invite.creates_join_request,
            invite.is_primary,
            invite.is_revoked,
            invite.expire_date,
            invite.member_limit,
        );
        match state
            .assistants
            .check_invite_link(assistant_index, &invite_link)
            .await
        {
            Ok(variant) => {
                warn!("assistant invite check for chat {target_chat}: {variant}");
                if variant == "Already" && assistant_is_member(bot, target_chat, uid).await {
                    return Ok(());
                }
            }
            Err(e) => {
                warn!("assistant invite check failed for chat {target_chat}: {e}");
            }
        }
        match state
            .assistants
            .join_group_via_invite(assistant_index, &invite_link)
            .await
        {
            Ok(()) => return Ok(()),
            Err(e) => {
                // The join may have landed even though Telegram reported
                // the hash expired; trust membership over the error.
                if assistant_is_member(bot, target_chat, uid).await {
                    return Ok(());
                }
                let msg = e.to_string();
                // Join-request group: import created a pending request
                // instead of joining. The bot is admin here, so approve
                // its own assistant's request and recheck membership.
                if msg.contains("INVITE_REQUEST_SENT") {
                    match bot
                        .approve_chat_join_request(ChatId(target_chat), UserId(uid))
                        .await
                    {
                        Ok(_) => {
                            if assistant_is_member(bot, target_chat, uid).await {
                                return Ok(());
                            }
                            warn!(
                                "assistant join request approved for chat {target_chat} but membership not visible yet"
                            );
                        }
                        Err(ae) => {
                            warn!(
                                "assistant join request approve failed for chat {target_chat}: {ae}"
                            );
                        }
                    }
                }
                let expired = msg.contains("INVITE_HASH_EXPIRED");
                let flood = flood_wait_secs(&msg);
                last_err = Some(e);
                if expired && attempt == 0 {
                    warn!(
                        "assistant invite hash expired for chat {target_chat}; retrying with fresh link"
                    );
                    continue;
                }
                if let Some(secs) = flood {
                    set_join_cooldown(target_chat, secs);
                } else if expired {
                    set_join_cooldown(target_chat, 300);
                }
                break;
            }
        }
    }
    Err(last_err.unwrap_or_else(|| {
        anyhow::anyhow!(tf(
            state,
            &lang,
            "assistant_invite_failed",
            &[&"unknown".to_string()]
        ))
    }))
}

/// Assign an assistant, get it into the group, and start streaming.
/// Retries once with a different assistant if the first is disconnected.
pub async fn start_playback(
    bot: &Bot,
    state: &Arc<AppState>,
    target_chat: i64,
    track: &QueuedTrack,
) -> anyhow::Result<()> {
    let lang = state.db.get_lang(target_chat).await;
    let mut last_err: Option<anyhow::Error> = None;
    for attempt in 0..2 {
        let Some(assistant) = state.assistants.assign_for_chat(target_chat) else {
            return Err(anyhow::anyhow!(t(state, &lang, "no_healthy_assistant")));
        };
        let idx = assistant.index;
        let result = async {
            ensure_assistant_in_group(bot, state, target_chat, idx).await?;
            if state.voice.is_active(target_chat) {
                state.voice.change_stream(target_chat, track.clone()).await
            } else {
                state.voice.join_call(target_chat, idx, track.clone()).await
            }
        }
        .await;
        match result {
            Ok(()) => {
                state.db.record_play(target_chat, track.requested_by_id, &track.id, &track.title);
                return Ok(());
            }
            Err(e) => {
                let msg = e.to_string();
                warn!("start_playback attempt {} via assistant #{idx} failed: {msg}", attempt + 1);
                let disconnected = msg.contains("not connected")
                    || msg.contains("not authorized")
                    || msg.contains("no healthy assistant");
                // First join can race the assistant's group membership / VC
                // start and fail CHAT_ADMIN_REQUIRED, then succeed moments
                // later. Retry once; ensure_assistant_in_group runs again.
                // INVITE_HASH_EXPIRED is NOT retried here: ensure already
                // retried with a fresh link, and an outer retry doubled
                // the importChatInvite calls until FLOOD_WAIT.
                let admin_race = msg.contains("CHAT_ADMIN_REQUIRED");
                last_err = Some(e);
                if admin_race && attempt == 0 {
                    tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                    continue;
                }
                if disconnected && state.assistants.healthy_count() > 1 {
                    state.assistants.mark_unhealthy(idx);
                    continue;
                }
                break;
            }
        }
    }
    Err(last_err.unwrap_or_else(|| anyhow::anyhow!(t(state, &lang, "playback_failed"))))
}

/// Reply-to-audio/video: download the replied Telegram media to downloads/
/// and play the local file. Returns None if the reply has no playable media.
async fn download_replied_media(
    bot: &Bot,
    msg: &Message,
    state: &Arc<AppState>,
    want_video: bool,
) -> Option<anyhow::Result<crate::platforms::TrackMetadata>> {
    let reply = msg.reply_to_message()?;
    let lang = state.db.get_lang(msg.chat.id.0).await;
    let (file_id, title, duration, is_video, size): (FileId, String, u64, bool, u64) =
        if let Some(a) = reply.audio() {
            (
                a.file.id.clone(),
                a.title.clone().unwrap_or_else(|| t(state, &lang, "telegram_audio_title")),
                a.duration.seconds() as u64,
                false,
                a.file.size as u64,
            )
        } else if let Some(v) = reply.video() {
            (
                v.file.id.clone(),
                v.file_name.clone().unwrap_or_else(|| t(state, &lang, "telegram_video_title")),
                v.duration.seconds() as u64,
                true,
                v.file.size as u64,
            )
        } else if let Some(v) = reply.voice() {
            (
                v.file.id.clone(),
                t(state, &lang, "voice_message_title"),
                v.duration.seconds() as u64,
                false,
                v.file.size as u64,
            )
        } else if let Some(v) = reply.video_note() {
            (
                v.file.id.clone(),
                t(state, &lang, "video_note_title"),
                v.duration.seconds() as u64,
                true,
                v.file.size as u64,
            )
        } else if let Some(d) = reply.document() {
            let mime = d.mime_type.as_ref().map(|m| m.to_string()).unwrap_or_default();
            if !mime.starts_with("audio/") && !mime.starts_with("video/") {
                return None;
            }
            (
                d.file.id.clone(),
                d.file_name.clone().unwrap_or_else(|| t(state, &lang, "telegram_media_title")),
                0,
                mime.starts_with("video/"),
                d.file.size as u64,
            )
        } else {
            return None;
        };
    let _ = want_video;
    let limit = if is_video {
        state.config.tg_video_filesize_limit
    } else {
        state.config.tg_audio_filesize_limit
    };
    if size > limit.min(20 * 1024 * 1024) {
        return Some(Err(anyhow::anyhow!(t(state, &lang, "tg_file_too_large"))));
    }
    Some(
        async {
            let file = bot.get_file(file_id.clone()).await?;
            let ext = std::path::Path::new(&file.path)
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or(if is_video { "mp4" } else { "mp3" })
                .to_string();
            tokio::fs::create_dir_all("downloads").await?;
            let local = format!("downloads/tg_{}_{}.{ext}", msg.chat.id.0, reply.id.0);
            let mut dst = tokio::fs::File::create(&local).await?;
            bot.download_file(&file.path, &mut dst).await?;
            Ok(crate::platforms::TrackMetadata {
                id: format!("tg_{}", reply.id.0),
                title,
                duration_secs: duration,
                duration_label: crate::platforms::duration_label(duration),
                stream_url: Some(local),
                source_url: String::new(),
                thumbnail: None,
                platform: "telegram",
            })
        }
        .await,
    )
}

pub async fn handle_play_command(
    bot: &Bot,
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

    // Voice chat only exists in groups/channels.
    if !cmd.starts_with('c') && !(msg.chat.is_group() || msg.chat.is_supergroup()) {
        let _ = state
            .tg_rich
            .send_message(
                chat_id,
                &t(state, &lang, "play_group_only"),
                None,
                Some(msg.id.0),
                true,
            )
            .await;
        return Ok(());
    }
    let requester_id_early = msg.from.as_ref().map(|u| u.id.0).unwrap_or(0);
    let force_early = cmd.contains("force");
    if force_early
        && !state
            .can_control_playback(bot, target_chat, requester_id_early)
            .await
    {
        let _ = state
            .tg_rich
            .send_message(chat_id, &t(state, &lang, "force_play_admin_only"), None, Some(msg.id.0), true)
            .await;
        return Ok(());
    }
    if !state.db.is_playtype_everyone(target_chat)
        && !state
            .can_control_playback(bot, target_chat, requester_id_early)
            .await
    {
        let _ = state
            .tg_rich
            .send_message(chat_id, &t(state, &lang, "play_admins_only"), None, Some(msg.id.0), true)
            .await;
        return Ok(());
    }

    let video = cmd.contains("vplay");
    let force = cmd.contains("force");
    let is_live = cmd.contains("stream");

    // /videomode off (sudo, global) or per-chat videomode=off: video play is
    // blocked honestly instead of silently downgrading to audio.
    if video && !video_mode_allowed(state, target_chat) {
        let _ = state
            .tg_rich
            .send_message(chat_id, &t(state, &lang, "videomode_disabled_play"), None, Some(msg.id.0), true)
            .await;
        return Ok(());
    }

    let query = args.trim();
    let has_reply_media = msg.reply_to_message().is_some_and(|r| {
        r.audio().is_some()
            || r.video().is_some()
            || r.voice().is_some()
            || r.video_note().is_some()
            || r.document().is_some()
    });
    if query.is_empty() && !has_reply_media {
        // play_2 is the channel-play notice and carries a {0} slot for the
        // linked channel; sending it raw showed "Linked channel: {0}".
        // Normal /play with no query gets a usage hint instead.
        let text = if cmd.starts_with('c') {
            rich_md(&tf(state, &lang, "play_2", &[&target_chat.to_string()]))
        } else {
            rich_md(&tf(state, &lang, "play_usage", &[cmd]))
        };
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

    let resolved = if query.is_empty() && has_reply_media {
        match download_replied_media(bot, msg, state, video).await {
            Some(res) => res,
            None => Err(anyhow::anyhow!(t(state, &lang, "replied_no_media"))),
        }
    } else if is_live {
        if !(query.starts_with("http://") || query.starts_with("https://")) {
            let _ = state
                .tg_rich
                .send_message(chat_id, &t(state, &lang, "stream_usage"), None, Some(msg.id.0), true)
                .await;
            return Ok(());
        }
        Ok(crate::platforms::TrackMetadata {
            id: format!("live_{}", rand::random::<u32>()),
            title: t(state, &lang, "live_stream_title"),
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

    let mut meta = match resolved {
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

    if !is_live
        && meta.duration_secs > 0
        && meta.duration_secs > state.config.duration_limit_secs
    {
        let tpl = state.i18n.get(&lang, "play_6");
        let text = rich_md(&format_lang(
            &tpl,
            &[
                &state.config.duration_limit_min.to_string(),
                &(meta.duration_secs / 60).to_string(),
            ],
        ));
        if let Some(mid) = status_msg_id {
            let _ = state.tg_rich.edit_message(chat_id, mid, &text, None, Some(false)).await;
        } else {
            let _ = state.tg_rich.send_message(chat_id, &text, None, Some(msg.id.0), true).await;
        }
        return Ok(());
    }
    if !is_live && meta.stream_url.as_deref().map(|u| u.trim().is_empty()).unwrap_or(true) {
        // Never queue a webpage URL as if it were a stream.
        let text = tf(state, &lang, "no_direct_stream", &[&pe("WARNING")]);
        if let Some(mid) = status_msg_id {
            let _ = state.tg_rich.edit_message(chat_id, mid, &text, None, Some(false)).await;
        } else {
            let _ = state.tg_rich.send_message(chat_id, &text, None, Some(msg.id.0), true).await;
        }
        return Ok(());
    }

    // /set_video_limit <minutes>: video tracks longer than the limit are refused.
    if video && !is_live {
        let limit_min = video_limit_minutes(state, target_chat);
        if limit_min > 0 && meta.duration_secs > (limit_min as u64) * 60 {
            let text = tf(
                state,
                &lang,
                "video_over_limit",
                &[&(meta.duration_secs / 60).to_string(), &limit_min.to_string()],
            );
            if let Some(mid) = status_msg_id {
                let _ = state.tg_rich.edit_message(chat_id, mid, &text, None, Some(false)).await;
            } else {
                let _ = state.tg_rich.send_message(chat_id, &text, None, Some(msg.id.0), true).await;
            }
            return Ok(());
        }
    }

    // Settings quality enforcement (video): re-resolve the stream at the
    // chat's configured height via the media API. Audio quality has no
    // bitrate parameter in the media API, so it cannot be enforced here.
    if video && !is_live {
        if let Some(height) = video_quality_height(&state.db.get_video_quality(target_chat)) {
            let source = if meta.source_url.trim().is_empty() {
                format!("https://www.youtube.com/watch?v={}", meta.id)
            } else {
                meta.source_url.clone()
            };
            match state.media_api.stream_url(&source, "video", Some(height)).await {
                Ok(Some(url)) if !url.trim().is_empty() => meta.stream_url = Some(url),
                Ok(_) => {}
                Err(e) => warn!("video quality re-resolve ({height}p) failed, keeping original stream: {e}"),
            }
        }
    }

    // Instant-play enforcement: Python's instant mode skips the download
    // wait and streams directly. With instant OFF we pre-download the
    // resolved stream to local disk first (like Python), falling back to
    // the direct stream if the download fails.
    if !is_live && !state.db.is_instant_play(target_chat, state.config.instant_play) {
        if let Some(stream) = meta.stream_url.clone().filter(|u| u.starts_with("http")) {
            match state
                .media_api
                .download_stream_to(&stream, std::path::Path::new("downloads"), &meta.id, video)
                .await
            {
                Ok(path) => meta.stream_url = Some(path.to_string_lossy().into_owned()),
                Err(e) => warn!("instant-play off: pre-download failed, streaming directly: {e}"),
            }
        }
    }

    let kind = if meta.platform == "telegram" {
        if video { StreamKind::TelegramVideo } else { StreamKind::TelegramAudio }
    } else if is_live {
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
            } else {
                let _ = state
                    .tg_rich
                    .send_message(chat_id, &txt, None, Some(msg.id.0), true)
                    .await;
            }
            return Ok(());
        }
    };

    if let Some(mid) = status_msg_id {
        let _ = state.tg_rich.delete_message(chat_id, mid).await;
    }

    let autoplay = state.db.is_autoplay(target_chat);
    // Start if this is the head track, OR if the queue has tracks but
    // nothing is actually streaming (stale queue from an earlier failure —
    // previously this state was permanent and /play never joined again).
    let needs_start = position == 0 || !state.voice.is_active(target_chat);
    if needs_start {
        let head = state.queue.current(target_chat).unwrap_or_else(|| track.clone());
        match start_playback(bot, state, target_chat, &head).await {
            Ok(()) => {
                let _ = state
                    .panels
                    .spawn_now_playing(&state.tg_rich, &state.queue, target_chat, &head, autoplay)
                    .await;
                if position > 0 {
                    let _ = state
                        .tg_rich
                        .send_message(
                            chat_id,
                            &tf(state, &lang, "added_to_queue", &[&pe("CHECK_CIRCLE"), &position.to_string(), &escape_html(&track.title)]),
                            None,
                            Some(msg.id.0),
                            true,
                        )
                        .await;
                }
            }
            Err(e) => {
                // Roll back so the failed track does not poison the queue.
                state.queue.remove_track(target_chat, &head.id);
                warn!("playback start failed in {target_chat}: {e}");
                let text = tf(
                    state,
                    &lang,
                    "assistant_join_failed",
                    &[&pe("WARNING"), &escape_html(&e.to_string())],
                );
                let _ = state
                    .tg_rich
                    .send_message(chat_id, &text, None, Some(msg.id.0), true)
                    .await;
            }
        }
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
        let kb = vec![vec![pbtn(t(state, &lang, "CLOSE_BUTTON"), "close", Some(BtnStyle::Danger), Some("CLOSE"))]];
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
    bot: &Bot,
    msg: &Message,
    state: &Arc<AppState>,
    args: &str,
) -> ResponseResult<()> {
    let chat_id = msg.chat.id.0;
    let lang = state.db.get_lang(chat_id).await;
    let arg = args.trim();
    let uid = msg.from.as_ref().map(|u| u.id.0).unwrap_or(0);
    if !state.can_moderate(bot, chat_id, uid).await {
        let _ = state
            .tg_rich
            .send_message(chat_id, &t(state, &lang, "channelplay_admin_only"), None, Some(msg.id.0), true)
            .await;
        return Ok(());
    }
    if arg.eq_ignore_ascii_case("disable") {
        let _ = state.db.remove_cmode(chat_id).await;
        let text = rich_md(&state.i18n.get(&lang, "cplay_7"));
        let _ = state
            .tg_rich
            .send_message(chat_id, &text, None, Some(msg.id.0), true)
            .await;
        return Ok(());
    }
    if let Ok(cid) = arg.parse::<i64>() {
        // Verify the target exists and the bot can access it before linking.
        match bot.get_chat(ChatId(cid)).await {
            Ok(target) if target.is_channel() || target.is_supergroup() || target.is_group() => {}
            Ok(_) => {
                let _ = state.tg_rich.send_message(chat_id, &t(state, &lang, "channelplay_not_channel"), None, Some(msg.id.0), true).await;
                return Ok(());
            }
            Err(e) => {
                let _ = state.tg_rich.send_message(
                    chat_id,
                    &tf(state, &lang, "channelplay_no_access", &[&cid.to_string(), &escape_html(&e.to_string())]),
                    None, Some(msg.id.0), true,
                ).await;
                return Ok(());
            }
        }
        if let Err(e) = state.db.set_cmode(chat_id, cid).await {
            let _ = state.tg_rich.send_message(chat_id, &tf(state, &lang, "channelplay_save_failed", &[&escape_html(&e.to_string())]), None, Some(msg.id.0), true).await;
            return Ok(());
        }
        let text = tf(state, &lang, "channelplay_linked", &[&pe("CHECK_CIRCLE"), &cid.to_string()]);
        let _ = state
            .tg_rich
            .send_message(chat_id, &text, None, Some(msg.id.0), true)
            .await;
    } else {
        let text = rich_md(&tf(
            state,
            &lang,
            "cplay_1",
            &[&chat_id.to_string(), &"channelplay".to_string()],
        ));
        let _ = state
            .tg_rich
            .send_message(chat_id, &text, None, Some(msg.id.0), true)
            .await;
    }
    Ok(())
}

fn autoplay_panel_text(state: &AppState, lang: &str, enabled: bool) -> String {
    tf(
        state,
        lang,
        "autoplay_panel",
        &[
            &pe("SPARKLES_AI"),
            &pe(if enabled { "CHECK_CIRCLE" } else { "BAN_BLOCK" }),
            &t(state, lang, if enabled { "enabled_caps" } else { "disabled_caps" }),
        ],
    )
}

pub async fn handle_autoplay(
    bot: &Bot,
    msg: &Message,
    state: &Arc<AppState>,
    cmd: &str,
    args: &str,
) -> ResponseResult<()> {
    let chat_id = msg.chat.id.0;
    let lang = state.db.get_lang(chat_id).await;
    // /cautoplay controls the linked channel, not the source group.
    let target_chat = if cmd.starts_with('c') {
        state.db.get_cmode(chat_id).unwrap_or(chat_id)
    } else {
        chat_id
    };
    let uid = msg.from.as_ref().map(|u| u.id.0).unwrap_or(0);
    if !state.can_control_playback(bot, target_chat, uid).await {
        let _ = state.tg_rich.send_message(chat_id, &t(state, &lang, "autoplay_admin_only"), None, Some(msg.id.0), true).await;
        return Ok(());
    }
    let arg = args.trim().to_ascii_lowercase();
    let enabled = match arg.as_str() {
        "on" | "enable" | "true" | "1" => {
            state.db.set_autoplay(target_chat, true);
            true
        }
        "off" | "disable" | "false" | "0" => {
            state.db.set_autoplay(target_chat, false);
            false
        }
        "" => state.db.is_autoplay(target_chat),
        _ => {
            let _ = state.tg_rich.send_message(chat_id, &t(state, &lang, "autoplay_usage"), None, Some(msg.id.0), true).await;
            return Ok(());
        }
    };

    let text = autoplay_panel_text(state, &lang, enabled);
    let kb = inline::autoplay_markup(&state.i18n, &lang, chat_id, enabled);
    let _ = state
        .tg_rich
        .send_message(chat_id, &text, Some(&kb), Some(msg.id.0), true)
        .await;
    state
        .panels
        .refresh_panel(&state.tg_rich, &state.queue, target_chat, enabled)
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
    let chat_title = msg.chat.title().unwrap_or("");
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
    bot: &Bot,
    q: &CallbackQuery,
    state: &Arc<AppState>,
    data: &str,
) -> ResponseResult<bool> {
    let Some(msg) = q.regular_message() else {
        return Ok(false);
    };
    let msg_chat_id = msg.chat.id.0;
    let msg_id = msg.id.0;
    let lang = state.db.get_lang(msg_chat_id).await;

    if let Some(_cid_str) = data.strip_prefix("AutoplayToggle|") {
        // Never trust the embedded chat id (cross-chat spoofing).
        let chat_id = msg_chat_id;
        if !state.can_control_playback(bot, chat_id, q.from.id.0).await {
            let _ = state.tg_rich.answer_callback(&q.id.0, Some(&t(state, &lang, "admin_only")), true).await;
            return Ok(true);
        }
        let enabled = state.db.toggle_autoplay(chat_id);
        let alert = t(state, &lang, if enabled { "autoplay_enabled_alert" } else { "autoplay_disabled_alert" });
        let _ = state.tg_rich.answer_callback(&q.id.0, Some(&alert), false).await;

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
            let text = autoplay_panel_text(state, &lang, enabled);
            let kb = inline::autoplay_markup(&state.i18n, &lang, chat_id, enabled);
            let _ = state
                .tg_rich
                .edit_message(msg_chat_id, msg_id, &text, Some(&kb), None)
                .await;
        }
        return Ok(true);
    }

    if let Some(_cid_str) = data.strip_prefix("GetSuggestions|") {
        let chat_id = msg_chat_id;
        // Suggestions lead to playback, so they obey playtype=Admins-only.
        if !state.db.is_playtype_everyone(chat_id)
            && !state.can_control_playback(bot, chat_id, q.from.id.0).await
        {
            let _ = state.tg_rich.answer_callback(&q.id.0, Some(&t(state, &lang, "play_admins_only_alert")), true).await;
            return Ok(true);
        }
        let _ = state
            .tg_rich
            .answer_callback(&q.id.0, Some(&t(state, &lang, "suggestions_fetching")), false)
            .await;

        let seed = state.queue.current(chat_id);
        let seed_title = seed
            .as_ref()
            .map(|t| t.title.clone())
            .unwrap_or_else(|| "trending music".to_string());
        let seed_id = seed.as_ref().map(|t| t.id.clone());
        // Never suggest the current, queued or recently played songs —
        // including same-song variants (lyrics/re-upload) of them.
        let mut exclude_ids = state.queue.recent_ids(chat_id);
        exclude_ids.extend(state.queue.list(chat_id).into_iter().map(|t| t.id));
        let mut exclude_titles = state.queue.recent_titles(chat_id);
        exclude_titles.extend(state.queue.list(chat_id).into_iter().map(|t| t.title));

        let mut kb: RichKeyboard = Vec::new();
        let mut lines = vec![tf(
            state,
            &lang,
            "suggestions_panel",
            &[&pe("SPARKLES_AI"), &escape_html(&seed_title)],
        )];

        // Metadata only — the stream is resolved when a button is tapped
        // (`play_{vidid}` below), so one unplayable song cannot empty
        // the whole suggestions list.
        let suggestions = state
            .platforms
            .related_suggestions(&seed_title, seed_id.as_deref(), &exclude_ids, &exclude_titles, 5)
            .await;
        if suggestions.is_empty() {
            lines.push(t(state, &lang, "suggestions_none"));
        } else {
            for (i, cand) in suggestions.iter().enumerate() {
                lines.push(format!(
                    "{}. {} <code>[{}]</code>",
                    i + 1,
                    escape_html(&cand.title),
                    escape_html(&crate::platforms::duration_label(cand.duration_secs))
                ));
                // Callback data is just `play_` + 11-char video id,
                // well inside Telegram's 64-byte limit.
                kb.push(vec![pbtn(
                    cand.title.chars().take(28).collect::<String>(),
                    format!("play_{}", cand.id),
                    Some(BtnStyle::Primary),
                    Some("PLAY"),
                )]);
            }
        }
        kb.push(vec![pbtn(t(state, &lang, "CLOSE_BUTTON"), "close", Some(BtnStyle::Danger), Some("CLOSE"))]);

        let _ = state
            .tg_rich
            .send_message(msg_chat_id, &lines.join("\n"), Some(&kb), None, true)
            .await;
        return Ok(true);
    }

    if let Some(vidid) = data.strip_prefix("play_") {
        if !state.db.is_playtype_everyone(msg_chat_id)
            && !state.can_control_playback(bot, msg_chat_id, q.from.id.0).await
        {
            let _ = state.tg_rich.answer_callback(&q.id.0, Some(&t(state, &lang, "play_admins_only_alert")), true).await;
            return Ok(true);
        }
        let _ = state
            .tg_rich
            .answer_callback(&q.id.0, Some(&t(state, &lang, "suggestion_queuing")), false)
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
                if pos == 0 || !state.voice.is_active(msg_chat_id) {
                    let head = state.queue.current(msg_chat_id).unwrap_or_else(|| track.clone());
                    match start_playback(bot, state, msg_chat_id, &head).await {
                        Ok(()) => {
                            let _ = state
                                .panels
                                .spawn_now_playing(&state.tg_rich, &state.queue, msg_chat_id, &head, autoplay)
                                .await;
                        }
                        Err(e) => {
                            state.queue.remove_track(msg_chat_id, &head.id);
                            let _ = state
                                .tg_rich
                                .send_message(msg_chat_id, &tf(state, &lang, "assistant_join_failed_short", &[&pe("WARNING"), &escape_html(&e.to_string())]), None, None, true)
                                .await;
                        }
                    }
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

    if let Some(mode) = data.strip_prefix("plplay ") {
        // Playlist buttons act on the clicker's own playlist in this chat.
        let _ = state.tg_rich.answer_callback(&q.id.0, Some(&t(state, &lang, "playlist_loading_alert")), false).await;
        let is_group = msg.chat.is_group() || msg.chat.is_supergroup();
        play_own_playlist(bot, state, msg_chat_id, q.from.id.0, &q.from.full_name(), None, is_group, mode.trim() == "v").await;
        return Ok(true);
    }

    Ok(false)
}

/// Video allowed? Global sudo switch (chat 0) AND optional per-chat override.
pub fn video_mode_allowed(state: &AppState, chat_id: i64) -> bool {
    state.db.setting_bool(0, "videomode", true) && state.db.setting_bool(chat_id, "videomode", true)
}

/// Video duration limit in minutes (0 = off). Global sudo value wins;
/// per-chat value is used when no global limit is set.
pub fn video_limit_minutes(state: &AppState, chat_id: i64) -> i64 {
    let global = state.db.setting_i64(0, "video_limit_min", 0);
    if global > 0 {
        global
    } else {
        state.db.setting_i64(chat_id, "video_limit_min", 0)
    }
}

/// Map a settings video-quality label to a media-API height cap.
pub fn video_quality_height(label: &str) -> Option<u32> {
    match label.trim().to_ascii_uppercase().as_str() {
        "SD_360P" | "360P" => Some(360),
        "SD_480P" | "480P" => Some(480),
        "HD_720P" | "720P" => Some(720),
        "FHD_1080P" | "1080P" => Some(1080),
        "QHD_2K" | "2K" | "1440P" => Some(1440),
        "UHD_4K" | "4K" | "2160P" => Some(2160),
        _ => None,
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum PlaylistDeleteArg {
    Usage,
    All,
    Index(usize), // 1-based, as shown by /playlist
    VidId(String),
}

/// Parse `/deleteplaylist [number|vidid|all]` (pure, unit-tested).
pub fn parse_playlist_delete_arg(arg: &str) -> PlaylistDeleteArg {
    let a = arg.trim();
    if a.is_empty() {
        return PlaylistDeleteArg::Usage;
    }
    if a.eq_ignore_ascii_case("all") || a.eq_ignore_ascii_case("whole") {
        return PlaylistDeleteArg::All;
    }
    if let Ok(n) = a.parse::<usize>() {
        return if n == 0 { PlaylistDeleteArg::Usage } else { PlaylistDeleteArg::Index(n) };
    }
    // A bare YouTube link is accepted too; keep only the id part.
    let vid = a
        .rsplit("watch?v=")
        .next()
        .unwrap_or(a)
        .split(['&', '?', '#'])
        .next()
        .unwrap_or(a)
        .trim();
    PlaylistDeleteArg::VidId(vid.to_string())
}

async fn reply_text(state: &Arc<AppState>, chat_id: i64, reply_to: Option<i32>, text: &str) {
    let _ = state.tg_rich.send_message(chat_id, text, None, reply_to, true).await;
}

/// Enqueue one track and start playback when the VC is idle / track is head.
/// Returns queue position. Shared by radio + playlist playback.
async fn enqueue_and_maybe_start(
    bot: &Bot,
    state: &Arc<AppState>,
    lang: &str,
    chat_id: i64,
    target_chat: i64,
    track: QueuedTrack,
    force: bool,
) -> Result<usize, String> {
    let position = state.queue.enqueue(target_chat, track.clone(), force).map_err(|e| e.to_string())?;
    if position == 0 || !state.voice.is_active(target_chat) {
        let head = state.queue.current(target_chat).unwrap_or_else(|| track.clone());
        if let Err(e) = start_playback(bot, state, target_chat, &head).await {
            state.queue.remove_track(target_chat, &head.id);
            return Err(tf(state, lang, "assistant_join_vc_error", &[&e.to_string()]));
        }
        let autoplay = state.db.is_autoplay(target_chat);
        let _ = state.panels.spawn_now_playing(&state.tg_rich, &state.queue, target_chat, &head, autoplay).await;
    } else {
        let autoplay = state.db.is_autoplay(target_chat);
        state.panels.refresh_panel(&state.tg_rich, &state.queue, target_chat, autoplay).await;
    }
    let _ = chat_id;
    Ok(position)
}

fn playlist_keyboard(state: &AppState, lang: &str) -> RichKeyboard {
    vec![
        vec![
            pbtn(t(state, lang, "playlist_play_audio_btn"), "plplay a", Some(BtnStyle::Primary), Some("PLAY")),
            pbtn(t(state, lang, "playlist_play_video_btn"), "plplay v", Some(BtnStyle::Primary), Some("PLAY")),
        ],
        vec![pbtn(t(state, lang, "CLOSE_BUTTON"), "close", Some(BtnStyle::Danger), Some("CLOSE"))],
    ]
}

/// `/playlist`, `/deleteplaylist`, `/delplaylist`, `/playplaylist`, `/vplayplaylist`.
/// Returns false for unrelated commands so the router can fall through.
pub async fn handle_playlist_command(
    bot: &Bot,
    msg: &Message,
    state: &Arc<AppState>,
    cmd: &str,
    args: &str,
) -> ResponseResult<bool> {
    let chat_id = msg.chat.id.0;
    let lang = state.db.get_lang(chat_id).await;
    let uid = msg.from.as_ref().map(|u| u.id.0).unwrap_or(0);
    match cmd {
        "playlist" => {
            let list = state.db.get_playlist(uid);
            if list.is_empty() {
                reply_text(state, chat_id, Some(msg.id.0), &t(state, &lang, "playlist_empty")).await;
                return Ok(true);
            }
            let mut lines = vec![tf(state, &lang, "playlist_title", &[&pe("QUEUE_LIST"), &list.len().to_string()])];
            for (i, (vidid, title)) in list.iter().take(30).enumerate() {
                lines.push(format!("<b>{}.</b> {} <code>[{}]</code>", i + 1, escape_html(title), escape_html(vidid)));
            }
            if list.len() > 30 {
                lines.push(tf(state, &lang, "playlist_more", &[&(list.len() - 30).to_string()]));
            }
            lines.push(t(state, &lang, "playlist_delete_hint"));
            let _ = state.tg_rich.send_message(chat_id, &lines.join("\n"), Some(&playlist_keyboard(state, &lang)), Some(msg.id.0), true).await;
            Ok(true)
        }
        "deleteplaylist" | "delplaylist" => {
            let list = state.db.get_playlist(uid);
            if list.is_empty() {
                reply_text(state, chat_id, Some(msg.id.0), &t(state, &lang, "playlist_already_empty")).await;
                return Ok(true);
            }
            match parse_playlist_delete_arg(args) {
                PlaylistDeleteArg::Usage => {
                    reply_text(state, chat_id, Some(msg.id.0), &t(state, &lang, "deleteplaylist_usage")).await;
                }
                PlaylistDeleteArg::All => {
                    let n = state.db.clear_playlist(uid).await;
                    reply_text(state, chat_id, Some(msg.id.0), &tf(state, &lang, "playlist_deleted_all", &[&n.to_string()])).await;
                }
                PlaylistDeleteArg::Index(n) => match list.get(n - 1) {
                    Some((vidid, title)) => {
                        let title = title.clone();
                        if state.db.remove_from_playlist(uid, vidid).await {
                            reply_text(state, chat_id, Some(msg.id.0), &tf(state, &lang, "playlist_removed", &[&escape_html(&title)])).await;
                        } else {
                            reply_text(state, chat_id, Some(msg.id.0), &t(state, &lang, "playlist_song_not_found")).await;
                        }
                    }
                    None => {
                        reply_text(state, chat_id, Some(msg.id.0), &tf(state, &lang, "playlist_no_song_number", &[&n.to_string(), &list.len().to_string()])).await;
                    }
                },
                PlaylistDeleteArg::VidId(vidid) => {
                    if state.db.remove_from_playlist(uid, &vidid).await {
                        reply_text(state, chat_id, Some(msg.id.0), &t(state, &lang, "playlist_removed_song")).await;
                    } else {
                        reply_text(state, chat_id, Some(msg.id.0), &t(state, &lang, "playlist_vid_not_found")).await;
                    }
                }
            }
            Ok(true)
        }
        "playplaylist" | "vplayplaylist" => {
            let is_group = msg.chat.is_group() || msg.chat.is_supergroup();
            let requester = msg.from.as_ref().map(|u| u.full_name()).unwrap_or_else(|| "User".into());
            play_own_playlist(bot, state, chat_id, uid, &requester, Some(msg.id.0), is_group, cmd.starts_with('v')).await;
            Ok(true)
        }
        _ => Ok(false),
    }
}

#[allow(clippy::too_many_arguments)]
async fn play_own_playlist(
    bot: &Bot,
    state: &Arc<AppState>,
    chat_id: i64,
    uid: u64,
    requester: &str,
    reply_to: Option<i32>,
    is_group: bool,
    video: bool,
) {
    let lang = state.db.get_lang(chat_id).await;
    if !is_group {
        reply_text(state, chat_id, reply_to, &t(state, &lang, "playplaylist_group_only")).await;
        return;
    }
    if !state.db.is_playtype_everyone(chat_id) && !state.can_control_playback(bot, chat_id, uid).await {
        reply_text(state, chat_id, reply_to, &t(state, &lang, "play_admins_only")).await;
        return;
    }
    if video && !video_mode_allowed(state, chat_id) {
        reply_text(state, chat_id, reply_to, &t(state, &lang, "videomode_disabled_playlist")).await;
        return;
    }
    let list = state.db.get_playlist(uid);
    if list.is_empty() {
        reply_text(state, chat_id, reply_to, &t(state, &lang, "playlist_empty_nothing")).await;
        return;
    }
    let cap = state.config.playlist_fetch_limit.min(25).max(1);
    let total = list.len();
    let requester = requester.to_string();
    reply_text(state, chat_id, reply_to, &tf(state, &lang, "playlist_loading", &[&pe("LOADING"), &total.min(cap).to_string()])).await;
    let (mut queued, mut failed) = (0usize, 0usize);
    for (vidid, _title) in list.iter().take(cap) {
        let query = format!("https://www.youtube.com/watch?v={vidid}");
        match state.platforms.resolve_any(&query, video).await {
            Ok(meta) if meta.stream_url.as_deref().is_some_and(|u| !u.trim().is_empty()) => {
                let track = QueuedTrack {
                    id: meta.id.clone(),
                    title: meta.title.clone(),
                    duration_secs: meta.duration_secs,
                    duration_label: meta.duration_label.clone(),
                    stream_url: meta.stream_url.clone().unwrap_or_else(|| meta.source_url.clone()),
                    source_url: Some(meta.source_url.clone()),
                    thumbnail: meta.thumbnail.clone(),
                    kind: if video { StreamKind::Video } else { StreamKind::Audio },
                    requested_by: requester.clone(),
                    requested_by_id: uid,
                    position_secs: 0,
                };
                match enqueue_and_maybe_start(bot, state, &lang, chat_id, chat_id, track, false).await {
                    Ok(_) => queued += 1,
                    Err(e) => {
                        failed += 1;
                        if queued == 0 {
                            reply_text(state, chat_id, reply_to, &format!("{} {}", pe("WARNING"), escape_html(&e))).await;
                            return;
                        }
                    }
                }
            }
            _ => failed += 1,
        }
    }
    let mut text = tf(
        state,
        &lang,
        "playlist_queued",
        &[
            &pe("CHECK_CIRCLE"),
            &queued.to_string(),
            &if video { t(state, &lang, "playlist_queued_video_suffix") } else { String::new() },
        ],
    );
    if failed > 0 {
        text.push_str(&tf(state, &lang, "playlist_queued_failed_suffix", &[&failed.to_string()]));
    }
    if total > cap {
        text.push_str(&tf(state, &lang, "playlist_queued_cap_suffix", &[&cap.to_string(), &total.to_string()]));
    }
    reply_text(state, chat_id, reply_to, &text).await;
}

/// `/radio`, `/cradio`, `/streamstation`, `/radioplayforce`.
pub async fn handle_radio_command(
    bot: &Bot,
    msg: &Message,
    state: &Arc<AppState>,
    cmd: &str,
    args: &str,
) -> ResponseResult<bool> {
    if !matches!(cmd, "radio" | "cradio" | "streamstation" | "radioplayforce") {
        return Ok(false);
    }
    let chat_id = msg.chat.id.0;
    let lang = state.db.get_lang(chat_id).await;
    let uid = msg.from.as_ref().map(|u| u.id.0).unwrap_or(0);
    let target_chat = if cmd == "cradio" {
        match state.db.get_cmode(chat_id) {
            Some(cid) => cid,
            None => {
                reply_text(state, chat_id, Some(msg.id.0), &t(state, &lang, "radio_no_channel")).await;
                return Ok(true);
            }
        }
    } else {
        chat_id
    };
    let station = args.trim().to_ascii_lowercase();
    if station.is_empty() || station == "list" {
        let mut lines = vec![tf(state, &lang, "radio_stations_title", &[&pe("BROADCAST_LIVE")])];
        for (key, name, _) in crate::platforms::radio::RadioPlatform::list_stations() {
            lines.push(format!("• <code>/radio {key}</code> — {}", escape_html(name)));
        }
        reply_text(state, chat_id, Some(msg.id.0), &lines.join("\n")).await;
        return Ok(true);
    }
    let force = cmd == "radioplayforce";
    if force && !state.can_control_playback(bot, target_chat, uid).await {
        reply_text(state, chat_id, Some(msg.id.0), &t(state, &lang, "radio_force_admin_only")).await;
        return Ok(true);
    }
    if !state.db.is_playtype_everyone(target_chat) && !state.can_control_playback(bot, target_chat, uid).await {
        reply_text(state, chat_id, Some(msg.id.0), &t(state, &lang, "play_admins_only")).await;
        return Ok(true);
    }
    let meta = match state.platforms.radio.resolve(&station) {
        Ok(m) => m,
        Err(_) => {
            reply_text(state, chat_id, Some(msg.id.0), &tf(state, &lang, "radio_unknown_station", &[&escape_html(&station)])).await;
            return Ok(true);
        }
    };
    let track = QueuedTrack {
        id: meta.id.clone(),
        title: meta.title.clone(),
        duration_secs: 0,
        duration_label: "LIVE".into(),
        stream_url: meta.stream_url.clone().unwrap_or_else(|| meta.source_url.clone()),
        source_url: Some(meta.source_url.clone()),
        thumbnail: None,
        kind: StreamKind::LiveRadio,
        requested_by: msg.from.as_ref().map(|u| u.full_name()).unwrap_or_else(|| "User".into()),
        requested_by_id: uid,
        position_secs: 0,
    };
    match enqueue_and_maybe_start(bot, state, &lang, chat_id, target_chat, track, force).await {
        Ok(0) => reply_text(state, chat_id, Some(msg.id.0), &tf(state, &lang, "radio_now_streaming", &[&pe("BROADCAST_LIVE"), &escape_html(&meta.title)])).await,
        Ok(pos) => reply_text(state, chat_id, Some(msg.id.0), &tf(state, &lang, "radio_queued", &[&pe("CHECK_CIRCLE"), &escape_html(&meta.title), &pos.to_string()])).await,
        Err(e) => reply_text(state, chat_id, Some(msg.id.0), &format!("{} {}", pe("WARNING"), escape_html(&e))).await,
    }
    Ok(true)
}

/// `/instantplay`, `/streammode` — status panel for everyone, change = admin.
pub async fn handle_instantplay_command(
    bot: &Bot,
    msg: &Message,
    state: &Arc<AppState>,
    cmd: &str,
    args: &str,
) -> ResponseResult<bool> {
    if !matches!(cmd, "instantplay" | "streammode") {
        return Ok(false);
    }
    let chat_id = msg.chat.id.0;
    let lang = state.db.get_lang(chat_id).await;
    let uid = msg.from.as_ref().map(|u| u.id.0).unwrap_or(0);
    let arg = args.trim().to_ascii_lowercase();
    let current = state.db.is_instant_play(chat_id, state.config.instant_play);
    let enabled = match arg.as_str() {
        "" => current,
        "on" | "enable" | "true" | "1" | "off" | "disable" | "false" | "0" => {
            if !state.can_moderate(bot, chat_id, uid).await {
                reply_text(state, chat_id, Some(msg.id.0), &t(state, &lang, "instantplay_admin_only")).await;
                return Ok(true);
            }
            let want = matches!(arg.as_str(), "on" | "enable" | "true" | "1");
            if want != current {
                state.db.toggle_instant_play(chat_id, state.config.instant_play);
            }
            want
        }
        _ => {
            reply_text(state, chat_id, Some(msg.id.0), &t(state, &lang, "instantplay_usage")).await;
            return Ok(true);
        }
    };
    let text = tf(
        state,
        &lang,
        "instantplay_panel",
        &[
            &pe("BOLT_FAST"),
            &t(state, &lang, if enabled { "enabled_caps" } else { "disabled_caps" }),
        ],
    );
    let kb = vec![
        vec![pbtn(t(state, &lang, "instantplay_toggle_btn"), "INSTANTPLAYCHANGE", Some(BtnStyle::Primary), Some("BOLT_FAST"))],
        vec![pbtn(t(state, &lang, "CLOSE_BUTTON"), "close", Some(BtnStyle::Danger), Some("CLOSE"))],
    ];
    let _ = state.tg_rich.send_message(chat_id, &text, Some(&kb), Some(msg.id.0), true).await;
    Ok(true)
}

/// `/set_video_limit [minutes|disable]`, `/videomode [on|off]` — sudo only, global.
pub async fn handle_video_limit_command(
    _bot: &Bot,
    msg: &Message,
    state: &Arc<AppState>,
    cmd: &str,
    args: &str,
) -> ResponseResult<bool> {
    if !matches!(cmd, "set_video_limit" | "videomode") {
        return Ok(false);
    }
    let chat_id = msg.chat.id.0;
    let lang = state.db.get_lang(chat_id).await;
    let uid = msg.from.as_ref().map(|u| u.id.0).unwrap_or(0);
    if !state.is_owner_or_sudo(uid) {
        reply_text(state, chat_id, Some(msg.id.0), &t(state, &lang, "sudo_only")).await;
        return Ok(true);
    }
    let arg = args.trim().to_ascii_lowercase();
    if cmd == "videomode" {
        match arg.as_str() {
            "" => {
                let on = state.db.setting_bool(0, "videomode", true);
                reply_text(state, chat_id, Some(msg.id.0), &tf(state, &lang, "videomode_status", &[&t(state, &lang, if on { "enabled_caps" } else { "disabled_caps" })])).await;
            }
            "on" | "enable" | "true" | "1" => {
                state.db.set_setting(0, "videomode", "true");
                reply_text(state, chat_id, Some(msg.id.0), &t(state, &lang, "videomode_enabled")).await;
            }
            "off" | "disable" | "false" | "0" => {
                state.db.set_setting(0, "videomode", "false");
                reply_text(state, chat_id, Some(msg.id.0), &t(state, &lang, "videomode_disabled")).await;
            }
            _ => reply_text(state, chat_id, Some(msg.id.0), &t(state, &lang, "videomode_usage")).await,
        }
        return Ok(true);
    }
    // set_video_limit
    match arg.as_str() {
        "" => {
            let cur = state.db.setting_i64(0, "video_limit_min", 0);
            reply_text(state, chat_id, Some(msg.id.0), &tf(state, &lang, "video_limit_status", &[&if cur > 0 { tf(state, &lang, "video_limit_minutes", &[&cur.to_string()]) } else { t(state, &lang, "video_limit_off") }])).await;
        }
        "disable" | "off" | "0" => {
            state.db.set_setting(0, "video_limit_min", "0");
            reply_text(state, chat_id, Some(msg.id.0), &t(state, &lang, "video_limit_disabled")).await;
        }
        _ => match arg.parse::<i64>() {
            Ok(n) if n > 0 => {
                state.db.set_setting(0, "video_limit_min", &n.to_string());
                reply_text(state, chat_id, Some(msg.id.0), &tf(state, &lang, "video_limit_set", &[&n.to_string()])).await;
            }
            _ => reply_text(state, chat_id, Some(msg.id.0), &t(state, &lang, "video_limit_usage")).await,
        },
    }
    Ok(true)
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
        vec![InlineKeyboardButton::callback("❌", "close")],
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playlist_delete_arg_parsing() {
        assert_eq!(parse_playlist_delete_arg(""), PlaylistDeleteArg::Usage);
        assert_eq!(parse_playlist_delete_arg("  "), PlaylistDeleteArg::Usage);
        assert_eq!(parse_playlist_delete_arg("all"), PlaylistDeleteArg::All);
        assert_eq!(parse_playlist_delete_arg("ALL"), PlaylistDeleteArg::All);
        assert_eq!(parse_playlist_delete_arg("3"), PlaylistDeleteArg::Index(3));
        assert_eq!(parse_playlist_delete_arg("0"), PlaylistDeleteArg::Usage);
        assert_eq!(
            parse_playlist_delete_arg("dQw4w9WgXcQ"),
            PlaylistDeleteArg::VidId("dQw4w9WgXcQ".into())
        );
        assert_eq!(
            parse_playlist_delete_arg("https://www.youtube.com/watch?v=dQw4w9WgXcQ&list=x"),
            PlaylistDeleteArg::VidId("dQw4w9WgXcQ".into())
        );
    }

    #[test]
    fn video_quality_height_mapping() {
        assert_eq!(video_quality_height("SD_360p"), Some(360));
        assert_eq!(video_quality_height("HD_720p"), Some(720));
        assert_eq!(video_quality_height("UHD_4K"), Some(2160));
        assert_eq!(video_quality_height("STUDIO"), None);
        assert_eq!(video_quality_height(""), None);
    }
}
