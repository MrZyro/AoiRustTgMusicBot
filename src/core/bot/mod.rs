//! Teloxide Telegram Bot API dispatcher with multi-prefix command routing
//! (`/`, `!`, `%`, `,`, `@`, `#`), localized command alias resolution,
//! full callback query routing, inline queries, and bot avatar caching.

use crate::core::{AppState, BotInfo};
use crate::plugins::{admins, manage, play, sudo, tools};
use crate::utils::thumbnails::BOT_AVATAR_CACHE_PATH;
use std::path::Path;
use std::sync::Arc;
use teloxide::prelude::*;
use teloxide::types::{
    InlineQueryResult, InlineQueryResultArticle, InputMessageContent, InputMessageContentText,
};
use tracing::info;

const PREFIXES: &[char] = &['/', '!', '%', ',', '@', '#'];

/// Parse a message starting with any AoiTgMusicBot prefix into `(lowercase_cmd, args)`.
pub fn parse_command(text: &str) -> Option<(String, String)> {
    parse_command_full(text).map(|(cmd, args, _mention)| (cmd, args))
}

/// Same as `parse_command`, plus the `@BotName` mention if present, so
/// `/play@OtherBot` does not trigger this bot in shared groups.
pub fn parse_command_full(text: &str) -> Option<(String, String, Option<String>)> {
    let trimmed = text.trim();
    let first = trimmed.chars().next()?;
    if !PREFIXES.contains(&first) {
        return None;
    }
    let without_prefix = &trimmed[first.len_utf8()..];
    let mut parts = without_prefix.splitn(2, char::is_whitespace);
    let raw_cmd = parts.next()?.trim();
    if raw_cmd.is_empty() {
        return None;
    }
    let mut split = raw_cmd.splitn(2, '@');
    let cmd = split.next().unwrap_or(raw_cmd).to_ascii_lowercase();
    let mention = split.next().map(|m| m.to_ascii_lowercase());
    let args = parts.next().unwrap_or("").trim().to_string();
    Some((cmd, args, mention))
}

pub async fn run_bot(state: Arc<AppState>) -> anyhow::Result<()> {
    let bot = Bot::new(state.config.bot_token.clone());
    state.voice.attach_bot(bot.clone());
    let me = bot.get_me().await?;
    let bot_id = me.id.0;
    let username = me.username().to_string();
    let name = me.first_name.clone();
    if let Ok(mut info_guard) = state.bot_info.write() {
        *info_guard = BotInfo {
            id: bot_id,
            username: username.clone(),
            name: name.clone(),
        };
    }
    info!("Bot authenticated as @{username} (id={bot_id})");

    if state.config.set_cmds {
        use teloxide::types::BotCommand;
        let cmds = [
            ("play", "Play a song in voice chat"),
            ("vplay", "Play video in voice chat"),
            ("playforce", "Force play (replace current)"),
            ("pause", "Pause playback"),
            ("resume", "Resume playback"),
            ("skip", "Skip current track"),
            ("stop", "Stop and clear queue"),
            ("queue", "Show queue"),
            ("shuffle", "Shuffle queue"),
            ("loop", "Loop mode"),
            ("seek", "Seek forward (seconds)"),
            ("autoplay", "Autoplay on/off"),
            ("channelplay", "Link a channel for cplay"),
            ("cplay", "Play in linked channel"),
            ("song", "Download a song"),
            ("lyrics", "Get lyrics"),
            ("ping", "Bot ping / stats"),
            ("help", "Help menu"),
            ("settings", "Group settings"),
            ("start", "Start the bot"),
        ]
        .iter()
        .map(|(c, d)| BotCommand::new(*c, *d))
        .collect::<Vec<_>>();
        if let Err(e) = bot.set_my_commands(cmds).await {
            tracing::warn!("set_my_commands failed: {e}");
        }
    }

    // Pre-cache bot avatar for the right neon circle on Now Playing thumbnails
    let tg_rich_bg = state.tg_rich.clone();
    tokio::spawn(async move {
        let _ = tg_rich_bg
            .fetch_bot_avatar(bot_id, Path::new(BOT_AVATAR_CACHE_PATH))
            .await;
    });

    let handler = dptree::entry()
        .branch(Update::filter_message().endpoint(handle_message))
        .branch(Update::filter_callback_query().endpoint(handle_callback))
        .branch(Update::filter_inline_query().endpoint(handle_inline_query));

    Dispatcher::builder(bot, handler)
        .dependencies(dptree::deps![state])
        .enable_ctrlc_handler()
        .build()
        .dispatch()
        .await;

    Ok(())
}

async fn handle_message(bot: Bot, msg: Message, state: Arc<AppState>) -> ResponseResult<()> {
    let sender_id = msg.from.as_ref().map(|u| u.id.0).unwrap_or(0);
    let privileged = state.is_owner_or_sudo(sender_id);
    if let Some(u) = msg.from.as_ref() {
        if state.db.is_gbanned(u.id.0) && !state.config.is_owner(u.id.0) {
            return Ok(());
        }
        if state.db.blocked_cache.contains_key(&u.id.0) && !privileged {
            return Ok(());
        }
        // Clear AFK when user sends a message
        state.db.afk_cache.remove(&u.id.0);
    }
    // Maintenance / blacklisted chat / private-bot mode were toggles that
    // nothing enforced. Owner/sudo always bypass.
    if !privileged {
        if state.db.maintenance_mode.load(std::sync::atomic::Ordering::Relaxed) {
            return Ok(());
        }
        if state.db.is_blacklisted_chat(msg.chat.id.0) {
            return Ok(());
        }
        if state.config.private_bot_mode
            && (msg.chat.is_group() || msg.chat.is_supergroup())
            && !state.db.private_chats_cache_contains(msg.chat.id.0)
        {
            return Ok(());
        }
    }

    // Commands can also be in a media caption (e.g. /play on an audio file).
    let Some(text) = msg.text().or_else(|| msg.caption()) else {
        return Ok(());
    };

    if let Some((raw_cmd, args, mention)) = parse_command_full(text) {
        if let Some(mention) = mention {
            if mention != state.bot_username().to_ascii_lowercase() {
                return Ok(()); // command addressed to another bot
            }
        }
        // Localized alias -> canonical English command (keeps vplay/force/cplay flags)
        let cmd = state
            .i18n
            .canonical_command(&raw_cmd)
            .map(|c| c.to_string())
            .unwrap_or(raw_cmd);
        let resolved_key = state
            .i18n
            .resolve_command_key(&cmd)
            .unwrap_or("");

        // 1. Play commands (supports localized aliases from strings/cmds/*.yml)
        if matches!(
            cmd.as_str(),
            "play" | "vplay" | "playforce" | "vplayforce" | "cplay" | "cvplay" | "cplayforce"
                | "cvplayforce" | "stream" | "cstream" | "streamforce" | "cstreamforce"
        ) || matches!(resolved_key, "PLAY_COMMAND" | "STREAM_COMMAND")
        {
            play::handle_play_command(&bot, &msg, &state, &cmd, &args).await?;
            return Ok(());
        }
        if cmd == "channelplay" || resolved_key == "CHANNELPLAY_COMMAND" {
            play::handle_channelplay(&bot, &msg, &state, &args).await?;
            return Ok(());
        }
        if matches!(cmd.as_str(), "autoplay" | "cautoplay") {
            play::handle_autoplay(&bot, &msg, &state, &cmd, &args).await?;
            return Ok(());
        }
        if cmd == "playmode" || resolved_key == "PLAYMODE_COMMAND" {
            play::handle_playmode(&bot, &msg, &state).await?;
            return Ok(());
        }

        // 2. Playback admin controls
        if matches!(
            cmd.as_str(),
            "pause" | "cpause" | "resume" | "cresume" | "skip" | "cskip" | "stop" | "end"
                | "cstop" | "cend" | "shuffle" | "cshuffle" | "loop" | "cloop" | "seek"
                | "cseek" | "seekback" | "cseekback" | "vcmute" | "cmute" | "vcunmute"
                | "cunmute" | "voteskip" | "auth" | "unauth" | "authusers"
        ) || matches!(
            resolved_key,
            "PAUSE_COMMAND"
                | "RESUME_COMMAND"
                | "SKIP_COMMAND"
                | "STOP_COMMAND"
                | "SHUFFLE_COMMAND"
                | "LOOP_COMMAND"
                | "SEEK_COMMAND"
                | "SEEK_BACK_COMMAND"
                | "MUTE_COMMAND"
                | "UNMUTE_COMMAND"
                | "AUTH_COMMAND"
                | "UNAUTH_COMMAND"
                | "AUTHUSERS_COMMAND"
        ) {
            admins::handle_admin_music_command(&bot, &msg, &state, &cmd, &args).await?;
            return Ok(());
        }

        // 3. Owner & Sudo commands
        if sudo::handle_sudo_command(&bot, &msg, &state, &cmd, &args).await? {
            return Ok(());
        }

        // 4. Bot UI & Tools (/start, /help, /settings, /lang, /ping, /stats, /queue, /lyrics, /song, /id, /speedtest)
        if tools::handle_bot_and_tools_command(&bot, &msg, &state, &cmd, &args).await? {
            return Ok(());
        }

        // 5. Group Management
        let _ = manage::handle_manage_command(&bot, &msg, &state, &cmd, &args).await?;
    } else {
        // Trigger saved group filters
        let lower = text.trim().to_ascii_lowercase();
        if let Some(reply) = state.db.filters_cache.get(&(msg.chat.id.0, lower)) {
            let _ = bot.send_message(msg.chat.id, reply.value()).await;
        }
    }

    Ok(())
}

async fn handle_callback(bot: Bot, q: CallbackQuery, state: Arc<AppState>) -> ResponseResult<()> {
    if state.db.is_gbanned(q.from.id.0) && !state.config.is_owner(q.from.id.0) {
        let _ = state
            .tg_rich
            .answer_callback(&q.id.0, Some("🚫 You are globally banned."), true)
            .await;
        return Ok(());
    }
    if state.db.maintenance_mode.load(std::sync::atomic::Ordering::Relaxed)
        && !state.is_owner_or_sudo(q.from.id.0)
    {
        let _ = state
            .tg_rich
            .answer_callback(&q.id.0, Some("🛠 Maintenance mode is on."), true)
            .await;
        return Ok(());
    }
    if let Some(ref data) = q.data {
        if data == "close" {
            if let Some(msg) = q.regular_message() {
                let chat_id = msg.chat.id.0;
                let msg_id = msg.id.0;
                let is_np = state
                    .panels
                    .active
                    .get(&chat_id)
                    .map(|p| p.message_id == msg_id)
                    .unwrap_or(false);
                if is_np && !state.can_control_playback(&bot, chat_id, q.from.id.0).await {
                    let _ = state
                        .tg_rich
                        .answer_callback(&q.id.0, Some("🚫 Admins / auth users only"), true)
                        .await;
                    return Ok(());
                }
                if state
                    .panels
                    .active
                    .get(&chat_id)
                    .map(|p| p.message_id == msg_id)
                    .unwrap_or(false)
                {
                    state.panels.active.remove(&chat_id);
                }
                let _ = state.tg_rich.delete_message(chat_id, msg_id).await;
            }
            let _ = state.tg_rich.answer_callback(&q.id.0, None, false).await;
            return Ok(());
        }
        if tools::handle_tools_callback(&bot, &q, &state, data).await? {
            return Ok(());
        }
        if play::handle_play_callback(&bot, &q, &state, data).await? {
            return Ok(());
        }
        admins::handle_admin_callback(&bot, &q, &state, data).await?;
    }
    Ok(())
}

async fn handle_inline_query(
    bot: Bot,
    q: InlineQuery,
    state: Arc<AppState>,
) -> ResponseResult<()> {
    if state.db.is_gbanned(q.from.id.0) && !state.config.is_owner(q.from.id.0) {
        let _ = bot.answer_inline_query(q.id, Vec::<InlineQueryResult>::new()).await;
        return Ok(());
    }
    let query = q.query.trim();
    if query.is_empty() {
        let _ = bot
            .answer_inline_query(q.id, Vec::<InlineQueryResult>::new())
            .await;
        return Ok(());
    }

    let mut results: Vec<InlineQueryResult> = Vec::new();
    if let Ok(meta) = state.platforms.resolve_any(query, false).await {
        let article = InlineQueryResultArticle::new(
            meta.id.clone(),
            meta.title.clone(),
            InputMessageContent::Text(InputMessageContentText::new(format!(
                "/play {}",
                meta.source_url
            ))),
        )
        .description(format!("{} • {}", meta.platform, meta.duration_label));
        results.push(InlineQueryResult::Article(article));
    }

    let _ = bot.answer_inline_query(q.id, results).await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_multi_prefix_and_bot_mention_commands() {
        assert_eq!(
            parse_command("/play@AoiMusicBot Kesariya"),
            Some(("play".into(), "Kesariya".into()))
        );
        assert_eq!(
            parse_command("!vplay https://youtu.be/dQw4w9WgXcQ"),
            Some(("vplay".into(), "https://youtu.be/dQw4w9WgXcQ".into()))
        );
        assert_eq!(parse_command("#skip 2"), Some(("skip".into(), "2".into())));
        assert_eq!(parse_command("hello world"), None);
    }
}
