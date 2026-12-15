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

    // /videomode off (sudo, global) or per-chat videomode=off: video play is
    // blocked honestly instead of silently downgrading to audio.
    if video && !video_mode_allowed(state, target_chat) {
        let _ = state
            .tg_rich
            .send_message(chat_id, "🚫 <b>Video mode is disabled</b> by sudo (<code>/videomode</code>). Use <code>/play</code> for audio.", None, Some(msg.id.0), true)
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

    // /set_video_limit <minutes>: video tracks longer than the limit are refused.
    if video && !is_live {
        let limit_min = video_limit_minutes(state, target_chat);
        if limit_min > 0 && meta.duration_secs > (limit_min as u64) * 60 {
            let text = format!(
                "🚫 This video is <b>{} min</b> — over the video limit of <b>{limit_min} min</b> (<code>/set_video_limit</code>).",
                meta.duration_secs / 60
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
        // Suggestions lead to playback, so they obey playtype=Admins-only.
        if !state.db.is_playtype_everyone(chat_id)
            && !state.can_control_playback(bot, chat_id, q.from.id.0).await
        {
            let _ = state.tg_rich.answer_callback(&q.id.0, Some("🚫 Play is Admins only in this chat"), true).await;
            return Ok(true);
        }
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
        if !state.db.is_playtype_everyone(msg_chat_id)
            && !state.can_control_playback(bot, msg_chat_id, q.from.id.0).await
        {
            let _ = state.tg_rich.answer_callback(&q.id.0, Some("🚫 Play is Admins only in this chat"), true).await;
            return Ok(true);
        }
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

    if let Some(mode) = data.strip_prefix("plplay ") {
        // Playlist buttons act on the clicker's own playlist in this chat.
        let _ = state.tg_rich.answer_callback(&q.id.0, Some("🎵 Loading your playlist..."), false).await;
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
            return Err(format!("Assistant could not join the voice chat: {e}"));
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

fn playlist_keyboard() -> RichKeyboard {
    vec![
        vec![
            pbtn("▶ ᴘʟᴀʏ ᴀᴜᴅɪᴏ", "plplay a", Some(BtnStyle::Primary), Some("PLAY")),
            pbtn("▶ ᴘʟᴀʏ ᴠɪᴅᴇᴏ", "plplay v", Some(BtnStyle::Primary), Some("PLAY")),
        ],
        vec![pbtn("ᴄʟᴏsᴇ", "close", Some(BtnStyle::Danger), Some("CLOSE"))],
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
    let uid = msg.from.as_ref().map(|u| u.id.0).unwrap_or(0);
    match cmd {
        "playlist" => {
            let list = state.db.get_playlist(uid);
            if list.is_empty() {
                reply_text(state, chat_id, Some(msg.id.0), "🎵 <b>Your playlist is empty.</b>\nAdd songs with the <b>Add to Playlist</b> button on the Now Playing panel.").await;
                return Ok(true);
            }
            let mut lines = vec![format!("{} <b>ʏᴏᴜʀ ᴘʟᴀʏʟɪsᴛ ({})</b>\n", pe("QUEUE_LIST"), list.len())];
            for (i, (vidid, title)) in list.iter().take(30).enumerate() {
                lines.push(format!("<b>{}.</b> {} <code>[{}]</code>", i + 1, escape_html(title), escape_html(vidid)));
            }
            if list.len() > 30 {
                lines.push(format!("<i>…and {} more</i>", list.len() - 30));
            }
            lines.push("\n<i>Delete one: <code>/deleteplaylist &lt;number&gt;</code> · all: <code>/deleteplaylist all</code></i>".into());
            let _ = state.tg_rich.send_message(chat_id, &lines.join("\n"), Some(&playlist_keyboard()), Some(msg.id.0), true).await;
            Ok(true)
        }
        "deleteplaylist" | "delplaylist" => {
            let list = state.db.get_playlist(uid);
            if list.is_empty() {
                reply_text(state, chat_id, Some(msg.id.0), "🎵 Your playlist is already empty.").await;
                return Ok(true);
            }
            match parse_playlist_delete_arg(args) {
                PlaylistDeleteArg::Usage => {
                    reply_text(state, chat_id, Some(msg.id.0), "Usage: <code>/deleteplaylist &lt;number|video-id|all&gt;</code> — see <code>/playlist</code> for numbers.").await;
                }
                PlaylistDeleteArg::All => {
                    let n = state.db.clear_playlist(uid).await;
                    reply_text(state, chat_id, Some(msg.id.0), &format!("🗑 Deleted your whole playlist (<b>{n}</b> songs).")).await;
                }
                PlaylistDeleteArg::Index(n) => match list.get(n - 1) {
                    Some((vidid, title)) => {
                        let title = title.clone();
                        if state.db.remove_from_playlist(uid, vidid).await {
                            reply_text(state, chat_id, Some(msg.id.0), &format!("🗑 Removed <b>{}</b> from your playlist.", escape_html(&title))).await;
                        } else {
                            reply_text(state, chat_id, Some(msg.id.0), "🚫 That song was not found in your playlist.").await;
                        }
                    }
                    None => {
                        reply_text(state, chat_id, Some(msg.id.0), &format!("🚫 No song #{n} — your playlist has {} songs.", list.len())).await;
                    }
                },
                PlaylistDeleteArg::VidId(vidid) => {
                    if state.db.remove_from_playlist(uid, &vidid).await {
                        reply_text(state, chat_id, Some(msg.id.0), "🗑 Removed that song from your playlist.").await;
                    } else {
                        reply_text(state, chat_id, Some(msg.id.0), "🚫 That video-id is not in your playlist.").await;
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
    if !is_group {
        reply_text(state, chat_id, reply_to, "🎵 Use <code>/playplaylist</code> in a group with a voice chat.").await;
        return;
    }
    if !state.db.is_playtype_everyone(chat_id) && !state.can_control_playback(bot, chat_id, uid).await {
        reply_text(state, chat_id, reply_to, "🚫 Play is set to <b>Admins only</b> in this chat (see /playmode).").await;
        return;
    }
    if video && !video_mode_allowed(state, chat_id) {
        reply_text(state, chat_id, reply_to, "🚫 <b>Video mode is disabled</b> by sudo. Use <code>/playplaylist</code> for audio.").await;
        return;
    }
    let list = state.db.get_playlist(uid);
    if list.is_empty() {
        reply_text(state, chat_id, reply_to, "🎵 <b>Your playlist is empty</b> — nothing to play. Add songs from the Now Playing panel first.").await;
        return;
    }
    let cap = state.config.playlist_fetch_limit.min(25).max(1);
    let total = list.len();
    let requester = requester.to_string();
    reply_text(state, chat_id, reply_to, &format!("{} Loading your playlist (<b>{}</b> songs)…", pe("LOADING"), total.min(cap))).await;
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
                match enqueue_and_maybe_start(bot, state, chat_id, chat_id, track, false).await {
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
    let mut text = format!("{} Queued <b>{queued}</b> playlist songs{}", pe("CHECK_CIRCLE"), if video { " (video)" } else { "" });
    if failed > 0 {
        text.push_str(&format!(" · <b>{failed}</b> could not be resolved"));
    }
    if total > cap {
        text.push_str(&format!(" · only first {cap} of {total} loaded"));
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
    let uid = msg.from.as_ref().map(|u| u.id.0).unwrap_or(0);
    let target_chat = if cmd == "cradio" {
        match state.db.get_cmode(chat_id) {
            Some(cid) => cid,
            None => {
                reply_text(state, chat_id, Some(msg.id.0), "🚫 No channel linked — use <code>/channelplay</code> first.").await;
                return Ok(true);
            }
        }
    } else {
        chat_id
    };
    let station = args.trim().to_ascii_lowercase();
    if station.is_empty() || station == "list" {
        let mut lines = vec![format!("{} <b>ʀᴀᴅɪᴏ sᴛᴀᴛɪᴏɴs</b>\n", pe("BROADCAST_LIVE"))];
        for (key, name, _) in crate::platforms::radio::RadioPlatform::list_stations() {
            lines.push(format!("• <code>/radio {key}</code> — {}", escape_html(name)));
        }
        reply_text(state, chat_id, Some(msg.id.0), &lines.join("\n")).await;
        return Ok(true);
    }
    let force = cmd == "radioplayforce";
    if force && !state.can_control_playback(bot, target_chat, uid).await {
        reply_text(state, chat_id, Some(msg.id.0), "🚫 Only admins / auth users can force-play radio.").await;
        return Ok(true);
    }
    if !state.db.is_playtype_everyone(target_chat) && !state.can_control_playback(bot, target_chat, uid).await {
        reply_text(state, chat_id, Some(msg.id.0), "🚫 Play is set to <b>Admins only</b> in this chat (see /playmode).").await;
        return Ok(true);
    }
    let meta = match state.platforms.radio.resolve(&station) {
        Ok(m) => m,
        Err(_) => {
            reply_text(state, chat_id, Some(msg.id.0), &format!("🚫 Unknown station <code>{}</code>. Send <code>/radio</code> for the station list.", escape_html(&station))).await;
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
    match enqueue_and_maybe_start(bot, state, chat_id, target_chat, track, force).await {
        Ok(0) => reply_text(state, chat_id, Some(msg.id.0), &format!("{} <b>{}</b> is now streaming live.", pe("BROADCAST_LIVE"), escape_html(&meta.title))).await,
        Ok(pos) => reply_text(state, chat_id, Some(msg.id.0), &format!("{} <b>{}</b> added to queue at <b>#{pos}</b>.", pe("CHECK_CIRCLE"), escape_html(&meta.title))).await,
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
    let uid = msg.from.as_ref().map(|u| u.id.0).unwrap_or(0);
    let arg = args.trim().to_ascii_lowercase();
    let current = state.db.is_instant_play(chat_id, state.config.instant_play);
    let enabled = match arg.as_str() {
        "" => current,
        "on" | "enable" | "true" | "1" | "off" | "disable" | "false" | "0" => {
            if !state.can_moderate(bot, chat_id, uid).await {
                reply_text(state, chat_id, Some(msg.id.0), "🚫 Only group admins can change instant play.").await;
                return Ok(true);
            }
            let want = matches!(arg.as_str(), "on" | "enable" | "true" | "1");
            if want != current {
                state.db.toggle_instant_play(chat_id, state.config.instant_play);
            }
            want
        }
        _ => {
            reply_text(state, chat_id, Some(msg.id.0), "Usage: <code>/instantplay on|off</code>").await;
            return Ok(true);
        }
    };
    let text = format!(
        "<blockquote>{} <b>ɪɴsᴛᴀɴᴛ ᴘʟᴀʏ</b>\n\n<b>sᴛᴀᴛᴜs :</b> <code>{}</code>\n<i>ON = stream starts directly without download wait. OFF = track is downloaded first, then played.</i></blockquote>",
        pe("BOLT_FAST"),
        if enabled { "ENABLED" } else { "DISABLED" }
    );
    let kb = vec![
        vec![pbtn("ᴛᴏɢɢʟᴇ (ᴀᴅᴍɪɴ)", "INSTANTPLAYCHANGE", Some(BtnStyle::Primary), Some("BOLT_FAST"))],
        vec![pbtn("ᴄʟᴏsᴇ", "close", Some(BtnStyle::Danger), Some("CLOSE"))],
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
    let uid = msg.from.as_ref().map(|u| u.id.0).unwrap_or(0);
    if !state.is_owner_or_sudo(uid) {
        reply_text(state, chat_id, Some(msg.id.0), "🚫 This command is for owner/sudo only.").await;
        return Ok(true);
    }
    let arg = args.trim().to_ascii_lowercase();
    if cmd == "videomode" {
        match arg.as_str() {
            "" => {
                let on = state.db.setting_bool(0, "videomode", true);
                reply_text(state, chat_id, Some(msg.id.0), &format!("🎬 Video mode is <b>{}</b>. Usage: <code>/videomode on|off</code>", if on { "ENABLED" } else { "DISABLED" })).await;
            }
            "on" | "enable" | "true" | "1" => {
                state.db.set_setting(0, "videomode", "true");
                reply_text(state, chat_id, Some(msg.id.0), "🎬 Video mode <b>enabled</b> — /vplay works again.").await;
            }
            "off" | "disable" | "false" | "0" => {
                state.db.set_setting(0, "videomode", "false");
                reply_text(state, chat_id, Some(msg.id.0), "🎬 Video mode <b>disabled</b> — /vplay will be refused (audio still works).").await;
            }
            _ => reply_text(state, chat_id, Some(msg.id.0), "Usage: <code>/videomode on|off</code>").await,
        }
        return Ok(true);
    }
    // set_video_limit
    match arg.as_str() {
        "" => {
            let cur = state.db.setting_i64(0, "video_limit_min", 0);
            reply_text(state, chat_id, Some(msg.id.0), &format!("🎬 Video duration limit: <b>{}</b>. Usage: <code>/set_video_limit &lt;minutes|disable&gt;</code>", if cur > 0 { format!("{cur} min") } else { "off".into() })).await;
        }
        "disable" | "off" | "0" => {
            state.db.set_setting(0, "video_limit_min", "0");
            reply_text(state, chat_id, Some(msg.id.0), "🎬 Video duration limit <b>disabled</b>.").await;
        }
        _ => match arg.parse::<i64>() {
            Ok(n) if n > 0 => {
                state.db.set_setting(0, "video_limit_min", &n.to_string());
                reply_text(state, chat_id, Some(msg.id.0), &format!("🎬 Video duration limit set to <b>{n} minutes</b>.")).await;
            }
            _ => reply_text(state, chat_id, Some(msg.id.0), "Usage: <code>/set_video_limit &lt;minutes|disable&gt;</code>").await,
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
        vec![InlineKeyboardButton::callback("ᴄʟᴏsᴇ", "close")],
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
