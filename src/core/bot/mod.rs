//! Teloxide Telegram Bot API dispatcher with multi-prefix command routing
//! (`/`, `!`, `%`, `,`, `@`, `#`), callback query routing, inline queries,
//! and graceful cancellation.

use crate::core::AppState;
use crate::plugins::{admins, manage, play, sudo, tools};
use std::sync::Arc;
use teloxide::prelude::*;
use teloxide::types::{InlineQueryResult, InlineQueryResultArticle, InputMessageContent, InputMessageContentText};
use tracing::info;

const PREFIXES: &[char] = &['/', '!', '%', ',', '@', '#'];

/// Parse a message starting with any AoiTgMusicBot prefix into `(lowercase_cmd, args)`.
pub fn parse_command(text: &str) -> Option<(String, String)> {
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
    let cmd = raw_cmd
        .split('@')
        .next()
        .unwrap_or(raw_cmd)
        .to_ascii_lowercase();
    let args = parts.next().unwrap_or("").trim().to_string();
    Some((cmd, args))
}

pub async fn run_bot(state: Arc<AppState>) -> anyhow::Result<()> {
    let bot = Bot::new(state.config.bot_token.clone());
    state.voice.attach_bot(bot.clone());
    let me = bot.get_me().await?;
    info!("Bot authenticated as @{} (id={})", me.username(), me.id);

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
    if let Some(u) = msg.from.as_ref() {
        if state.db.is_gbanned(u.id.0) && !state.config.is_owner(u.id.0) {
            return Ok(());
        }
        // Clear AFK when user sends a message
        state.db.afk_cache.remove(&u.id.0);
    }

    let Some(text) = msg.text() else {
        return Ok(());
    };

    // Check custom filters if not a command
    if let Some((cmd, args)) = parse_command(text) {
        // 1. Play commands
        match cmd.as_str() {
            "play" | "vplay" | "playforce" | "vplayforce" | "cplay" | "cvplay" | "cplayforce"
            | "cvplayforce" | "stream" | "cstream" | "streamforce" | "cstreamforce" => {
                play::handle_play_command(&bot, &msg, &state, &cmd, &args).await?;
                return Ok(());
            }
            "channelplay" => {
                play::handle_channelplay(&bot, &msg, &state, &args).await?;
                return Ok(());
            }
            "autoplay" | "cautoplay" => {
                play::handle_autoplay(&bot, &msg, &state, &args).await?;
                return Ok(());
            }
            "playmode" => {
                play::handle_playmode(&bot, &msg, &state).await?;
                return Ok(());
            }
            _ => {}
        }

        // 2. Playback admin controls
        if matches!(
            cmd.as_str(),
            "pause" | "cpause" | "resume" | "cresume" | "skip" | "cskip" | "stop" | "end"
                | "cstop" | "cend" | "shuffle" | "cshuffle" | "loop" | "cloop" | "seek"
                | "cseek" | "seekback" | "cseekback" | "vcmute" | "cmute" | "vcunmute"
                | "cunmute" | "voteskip" | "auth" | "unauth" | "authusers"
        ) {
            admins::handle_admin_music_command(&bot, &msg, &state, &cmd, &args).await?;
            return Ok(());
        }

        // 3. Owner & Sudo commands
        if sudo::handle_sudo_command(&bot, &msg, &state, &cmd, &args).await? {
            return Ok(());
        }

        // 4. Bot UI & Tools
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
    if let Some(ref data) = q.data {
        if data == "close" {
            if let Some(msg) = q.regular_message() {
                let _ = bot.delete_message(msg.chat.id, msg.id).await;
            }
            let _ = bot.answer_callback_query(q.id.clone()).await;
            return Ok(());
        }
        if tools::handle_tools_callback(&bot, &q, &state, data).await? {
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
    let query = q.query.trim();
    if query.is_empty() {
        let _ = bot.answer_inline_query(q.id, Vec::<InlineQueryResult>::new()).await;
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
