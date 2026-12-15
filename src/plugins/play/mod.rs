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
use teloxide::net::Download;
use teloxide::types::{ChatId, ChatMemberStatus, FileId, UserId};
use tracing::warn;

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
                let _ = bot.unban_chat_member(ChatId(target_chat), UserId(uid)).await;
            }
            ChatMemberStatus::Left => {}
        },
        Err(e) => {
            warn!("assistant member check failed for chat {target_chat}: {e}");
        }
    }
    // Assistant is not in the group: export an invite link and join with it.
    let invite = bot
        .export_chat_invite_link(ChatId(target_chat))
        .await
        .map_err(|e| {
            anyhow::anyhow!(
                "assistant is not in this group and I could not create an invite link ({e}).                  Make the bot an admin with 'Invite users' permission, or add the assistant manually"
            )
        })?;
    state
        .assistants
        .join_group_via_invite(assistant_index, &invite)
        .await
}

/// Assign an assistant, get it into the group, and start streaming.
/// Retries once with a different assistant if the first is disconnected.
pub async fn start_playback(
    bot: &Bot,
    state: &Arc<AppState>,
    target_chat: i64,
    track: &QueuedTrack,
) -> anyhow::Result<()> {
    let mut last_err: Option<anyhow::Error> = None;
    for attempt in 0..2 {
        let Some(assistant) = state.assistants.assign_for_chat(target_chat) else {
            return Err(anyhow::anyhow!(
                "no healthy assistant available — STRING_SESSIONS may be missing/revoked, check bot logs"
            ));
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
            Ok(()) => return Ok(()),
            Err(e) => {
                let msg = e.to_string();
                warn!("start_playback attempt {} via assistant #{idx} failed: {msg}", attempt + 1);
                let disconnected = msg.contains("not connected")
                    || msg.contains("not authorized")
                    || msg.contains("no healthy assistant");
                last_err = Some(e);
                if disconnected && state.assistants.healthy_count() > 1 {
                    state.assistants.mark_unhealthy(idx);
                    continue;
                }
                break;
            }
        }
    }
    Err(last_err.unwrap_or_else(|| anyhow::anyhow!("playback failed")))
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
    let (file_id, title, duration, is_video, size): (FileId, String, u64, bool, u64) =
        if let Some(a) = reply.audio() {
            (
                a.file.id.clone(),
                a.title.clone().unwrap_or_else(|| "Telegram Audio".into()),
                a.duration.seconds() as u64,
                false,
                a.file.size as u64,
            )
        } else if let Some(v) = reply.video() {
            (
                v.file.id.clone(),
                v.file_name.clone().unwrap_or_else(|| "Telegram Video".into()),
                v.duration.seconds() as u64,
                true,
                v.file.size as u64,
            )
        } else if let Some(v) = reply.voice() {
            (
                v.file.id.clone(),
                "Voice Message".into(),
                v.duration.seconds() as u64,
                false,
                v.file.size as u64,
            )
        } else if let Some(v) = reply.video_note() {
            (
                v.file.id.clone(),
                "Video Note".into(),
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
                d.file_name.clone().unwrap_or_else(|| "Telegram Media".into()),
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
        return Some(Err(anyhow::anyhow!(
            "file too large for Bot API download (max 20MB) — send a smaller file or a song name"
        )));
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
            let local = format!("downloads/tg_{}.{ext}", reply.id.0);
            let mut dst = tokio::fs::File::create(&local).await?;
            bot.download_file(&file.path, &mut dst).await?;
            Ok(crate::platforms::TrackMetadata {
                id: format!("tg_{}", reply.id.0),
                title,
                duration_secs: duration,
                duration_label: crate::config::seconds_to_time(duration),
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
                "🎵 <b>Use /play in a group</b> where a voice chat can be started, then add me + the assistant there.",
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
            .send_message(chat_id, "🚫 Only admins / auth users can force-play.", None, Some(msg.id.0), true)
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
            .send_message(chat_id, "🚫 Play is set to <b>Admins only</b> in this chat (see /playmode).", None, Some(msg.id.0), true)
            .await;
        return Ok(());
    }

    let video = cmd.contains("vplay");
    let force = cmd.contains("force");
    let is_live = cmd.contains("stream");

    let query = args.trim();
    let has_reply_media = msg.reply_to_message().is_some_and(|r| {
        r.audio().is_some()
            || r.video().is_some()
            || r.voice().is_some()
            || r.video_note().is_some()
            || r.document().is_some()
    });
    if query.is_empty() && !has_reply_media {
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

    let resolved = if query.is_empty() && has_reply_media {
        match download_replied_media(bot, msg, state, video).await {
            Some(res) => res,
            None => Err(anyhow::anyhow!("replied message has no playable audio/video")),
        }
    } else if is_live {
        if !(query.starts_with("http://") || query.starts_with("https://")) {
            let _ = state
                .tg_rich
                .send_message(chat_id, "🚫 Usage: <code>/stream &lt;direct audio/video URL&gt;</code>", None, Some(msg.id.0), true)
                .await;
            return Ok(());
        }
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
        let text = format!(
            "{} <b>Could not get a direct stream</b> for this track. Try another song/link.",
            pe("WARNING")
        );
        if let Some(mid) = status_msg_id {
            let _ = state.tg_rich.edit_message(chat_id, mid, &text, None, Some(false)).await;
        } else {
            let _ = state.tg_rich.send_message(chat_id, &text, None, Some(msg.id.0), true).await;
        }
        return Ok(());
    }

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
                            &format!("{} Added to queue at <b>#{position}</b>: {}", pe("CHECK_CIRCLE"), escape_html(&track.title)),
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
                let text = format!(
                    "{} <b>Assistant could not join the voice chat</b>\n<blockquote>{}</blockquote>\nStart the voice chat in the group, make sure the bot is admin, then try /play again.",
                    pe("WARNING"),
                    escape_html(&e.to_string())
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
            .send_message(chat_id, "🚫 Only group admins can change channel play.", None, Some(msg.id.0), true)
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
                let _ = state.tg_rich.send_message(chat_id, "🚫 That ID is not a channel/group.", None, Some(msg.id.0), true).await;
                return Ok(());
            }
            Err(e) => {
                let _ = state.tg_rich.send_message(
                    chat_id,
                    &format!("🚫 Cannot access channel <code>{cid}</code> ({}) — add the bot there as admin first.", escape_html(&e.to_string())),
                    None, Some(msg.id.0), true,
                ).await;
                return Ok(());
            }
        }
        if let Err(e) = state.db.set_cmode(chat_id, cid).await {
            let _ = state.tg_rich.send_message(chat_id, &format!("🚫 Could not save channel link: {}", escape_html(&e.to_string())), None, Some(msg.id.0), true).await;
            return Ok(());
        }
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
    bot: &Bot,
    msg: &Message,
    state: &Arc<AppState>,
    cmd: &str,
    args: &str,
) -> ResponseResult<()> {
    let chat_id = msg.chat.id.0;
    // /cautoplay controls the linked channel, not the source group.
    let target_chat = if cmd.starts_with('c') {
        state.db.get_cmode(chat_id).unwrap_or(chat_id)
    } else {
        chat_id
    };
    let uid = msg.from.as_ref().map(|u| u.id.0).unwrap_or(0);
    if !state.can_control_playback(bot, target_chat, uid).await {
        let _ = state.tg_rich.send_message(chat_id, "🚫 Only admins / auth users can change autoplay.", None, Some(msg.id.0), true).await;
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
            let _ = state.tg_rich.send_message(chat_id, "Usage: <code>/autoplay on|off</code>", None, Some(msg.id.0), true).await;
            return Ok(());
        }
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

    if let Some(_cid_str) = data.strip_prefix("AutoplayToggle|") {
        // Never trust the embedded chat id (cross-chat spoofing).
        let chat_id = msg_chat_id;
        if !state.can_control_playback(bot, chat_id, q.from.id.0).await {
            let _ = state.tg_rich.answer_callback(&q.id.0, Some("🚫 Admins / auth users only"), true).await;
            return Ok(true);
        }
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

    if let Some(_cid_str) = data.strip_prefix("GetSuggestions|") {
        let chat_id = msg_chat_id;
        let _ = state
            .tg_rich
            .answer_callback(&q.id.0, Some("✨ Fetching song suggestions..."), false)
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
        let mut lines = vec![format!(
            "<blockquote>{} <b>sᴏɴɢ sᴜɢɢᴇsᴛɪᴏɴs</b>\n<i>ʙᴀsᴇᴅ ᴏɴ : {}</i></blockquote>\n",
            pe("SPARKLES_AI"),
            escape_html(&seed_title)
        )];

        // Metadata only — the stream is resolved when a button is tapped
        // (`play_{vidid}` below), so one unplayable song cannot empty
        // the whole suggestions list.
        let suggestions = state
            .platforms
            .related_suggestions(&seed_title, seed_id.as_deref(), &exclude_ids, &exclude_titles, 5)
            .await;
        if suggestions.is_empty() {
            lines.push("<i>No suggestions available right now — use /play &lt;song&gt;.</i>".into());
        } else {
            for (i, cand) in suggestions.iter().enumerate() {
                lines.push(format!(
                    "{}. {} <code>[{}]</code>",
                    i + 1,
                    escape_html(&cand.title),
                    escape_html(&crate::config::seconds_to_time(cand.duration_secs))
                ));
                // Callback data is just `play_` + 11-char video id,
                // well inside Telegram's 64-byte limit.
                kb.push(vec![pbtn(
                    format!("▶ {}", cand.title.chars().take(28).collect::<String>()),
                    format!("play_{}", cand.id),
                    Some(BtnStyle::Primary),
                    Some("PLAY"),
                )]);
            }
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
                                .send_message(msg_chat_id, &format!("{} Assistant could not join VC: {}", pe("WARNING"), escape_html(&e.to_string())), None, None, true)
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
