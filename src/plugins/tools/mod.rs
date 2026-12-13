//! Bot UI, Tools & Background Services: /start, /help, /privacy, /settings, /lyrics,
//! /ping, /stats, /gstats, /dbstats, /queue, /player, /activevc, /activevideo, /ac,
//! /radio, /lang, /reload, /clean, inline queries, and background tasks.

use crate::core::AppState;
use crate::platforms::radio::RadioPlatform;
use crate::plugins::play::no_preview;
use crate::utils::premium_emoji::{escape_html, pe, to_small_caps};
use crate::utils::sysinfo::{collect_snapshot, format_uptime};
use std::sync::Arc;
use teloxide::prelude::*;
use teloxide::types::{InlineKeyboardButton, InlineKeyboardMarkup, ParseMode};

pub async fn handle_bot_and_tools_command(
    bot: &Bot,
    msg: &Message,
    state: &Arc<AppState>,
    cmd: &str,
    args: &str,
) -> ResponseResult<bool> {
    let chat_id = msg.chat.id.0;
    match cmd {
        "start" => {
            let kb = InlineKeyboardMarkup::new(vec![
                vec![
                    InlineKeyboardButton::callback("📚 Help & Commands", "help_main"),
                    InlineKeyboardButton::callback("⚙️ Settings", "settings_helper"),
                ],
                vec![
                    InlineKeyboardButton::url("💬 Support", state.config.support_group.parse().unwrap()),
                    InlineKeyboardButton::url("📢 Updates", state.config.support_channel.parse().unwrap()),
                ],
            ]);
            bot.send_message(
                msg.chat.id,
                format!(
                    "{} <b>{}</b>\n\n{} Native <b>100% Rust</b> Telegram Voice Chat Music, Video Streaming & Group Management Bot.\n\nUse /play to stream music or /help to explore all commands.",
                    pe("DOUBLE_MUSIC_NOTES"),
                    to_small_caps("AOI TG MUSIC BOT — RUST EDITION"),
                    pe("HEADPHONES")
                ),
            )
            .parse_mode(ParseMode::Html)
            .reply_markup(kb)
            .await?;
            return Ok(true);
        }
        "help" => {
            let kb = InlineKeyboardMarkup::new(vec![vec![InlineKeyboardButton::callback("✖ Close", "close")]]);
            bot.send_message(msg.chat.id, help_text())
                .parse_mode(ParseMode::Html)
                .link_preview_options(no_preview())
                .reply_markup(kb)
                .await?;
            return Ok(true);
        }
        "privacy" => {
            bot.send_message(
                msg.chat.id,
                format!(
                    "{} <b>{}</b>\nPrivacy Policy: {}",
                    pe("CHECK_CIRCLE"),
                    to_small_caps("PRIVACY POLICY"),
                    escape_html(&state.config.privacy_link)
                ),
            )
            .parse_mode(ParseMode::Html)
            .await?;
            return Ok(true);
        }
        "ping" | "alive" | "aalive" => {
            let snap = collect_snapshot(state.started_at);
            bot.send_message(
                msg.chat.id,
                format!(
                    "{} <b>{}</b>\n\n\
                    • Uptime: <code>{}</code>\n\
                    • CPU: <code>{:.1}%</code>\n\
                    • RAM: <code>{} / {} MB ({:.1}%)</code>\n\
                    • Disk: <code>{:.1} / {:.1} GB ({:.1}%)</code>\n\
                    • Active Voice Chats: <code>{}</code>",
                    pe("EQUALIZER"),
                    to_small_caps("AOI MUSIC RUST — ALIVE"),
                    format_uptime(snap.uptime_secs),
                    snap.cpu_percent,
                    snap.ram_used_mb,
                    snap.ram_total_mb,
                    snap.ram_percent,
                    snap.disk_used_gb,
                    snap.disk_total_gb,
                    snap.disk_percent,
                    state.voice.active_voice_chats().len()
                ),
            )
            .parse_mode(ParseMode::Html)
            .await?;
            return Ok(true);
        }
        "stats" | "gstats" | "dbstats" => {
            let users = state.db.count_collection("tgusersdb").await;
            let chats = state.db.count_collection("chats").await;
            let snap = collect_snapshot(state.started_at);
            bot.send_message(
                msg.chat.id,
                format!(
                    "{} <b>{}</b>\n\n\
                    • Served Users: <code>{users}</code>\n\
                    • Served Chats: <code>{chats}</code>\n\
                    • Assistants Loaded: <code>{}</code> (healthy: <code>{}</code>)\n\
                    • Active Voice / Video: <code>{} / {}</code>\n\
                    • Uptime: <code>{}</code>",
                    pe("EQUALIZER"),
                    to_small_caps("BOT STATISTICS"),
                    state.assistants.count(),
                    state.assistants.healthy_count(),
                    state.voice.active_voice_chats().len(),
                    state.voice.active_video_chats().len(),
                    format_uptime(snap.uptime_secs)
                ),
            )
            .parse_mode(ParseMode::Html)
            .await?;
            return Ok(true);
        }
        "queue" | "cqueue" | "player" | "playing" | "cplayer" | "cplaying" => {
            let tracks = state.queue.list(chat_id);
            if tracks.is_empty() {
                bot.send_message(msg.chat.id, format!("{} Queue is currently empty.", pe("QUEUE_LIST")))
                    .parse_mode(ParseMode::Html)
                    .await?;
            } else {
                let mut lines = vec![format!("{} <b>{}</b>\n", pe("QUEUE_LIST"), to_small_caps("CURRENT QUEUE"))];
                for (i, t) in tracks.iter().take(15).enumerate() {
                    let prefix = if i == 0 { "▶️" } else { "•" };
                    lines.push(format!(
                        "{prefix} <b>{}.</b> {} (<code>{}</code>)",
                        i + 1,
                        escape_html(&t.title),
                        t.duration_label
                    ));
                }
                bot.send_message(msg.chat.id, lines.join("\n"))
                    .parse_mode(ParseMode::Html)
                    .await?;
            }
            return Ok(true);
        }
        "activevc" | "activevoice" | "activevideo" | "activevd" | "ac" => {
            let vc = state.voice.active_voice_chats().len();
            let vd = state.voice.active_video_chats().len();
            bot.send_message(
                msg.chat.id,
                format!(
                    "{} <b>{}</b>\n• Active Voice Chats: <code>{vc}</code>\n• Active Video Chats: <code>{vd}</code>",
                    pe("HEADPHONES"),
                    to_small_caps("ACTIVE CALLS")
                ),
            )
            .parse_mode(ParseMode::Html)
            .await?;
            return Ok(true);
        }
        "radio" | "cradio" | "streamstation" => {
            if args.trim().is_empty() {
                let stations = RadioPlatform::list_stations()
                    .iter()
                    .map(|(k, name, _)| format!("• <code>/radio {k}</code> — {name}"))
                    .collect::<Vec<_>>()
                    .join("\n");
                bot.send_message(
                    msg.chat.id,
                    format!("{} <b>{}</b>\n{stations}", pe("MICROPHONE"), to_small_caps("LIVE RADIO STATIONS")),
                )
                .parse_mode(ParseMode::Html)
                .await?;
            } else {
                crate::plugins::play::handle_play_command(bot, msg, state, "play", args).await?;
            }
            return Ok(true);
        }
        "lang" | "language" | "langs" => {
            let code = args.trim().to_ascii_lowercase();
            let langs = state.i18n.available_languages();
            if langs.contains(&code) {
                let _ = state.db.set_lang(chat_id, &code).await;
                bot.send_message(msg.chat.id, format!("{} Language set to <code>{code}</code>.", pe("CHECK_CIRCLE")))
                    .parse_mode(ParseMode::Html)
                    .await?;
            } else {
                bot.send_message(
                    msg.chat.id,
                    format!("Available languages: <code>{}</code>\nUsage: <code>/lang en</code>", langs.join(", ")),
                )
                .parse_mode(ParseMode::Html)
                .await?;
            }
            return Ok(true);
        }
        "settings" | "setting" => {
            let lang = state.db.get_lang(chat_id).await;
            let autoplay = state.db.autoplay_cache.get(&chat_id).map(|v| *v).unwrap_or(false);
            bot.send_message(
                msg.chat.id,
                format!(
                    "{} <b>{}</b>\n• Language: <code>{lang}</code>\n• Autoplay: <code>{}</code>\n• Vote Skip Limit: <code>{}</code>",
                    pe("SLIDERS_EQ"),
                    to_small_caps("CHAT SETTINGS"),
                    if autoplay { "ON" } else { "OFF" },
                    state.config.vote_skip_limit
                ),
            )
            .parse_mode(ParseMode::Html)
            .await?;
            return Ok(true);
        }
        _ => {}
    }
    Ok(false)
}

fn help_text() -> String {
    format!(
        "{} <b>{}</b>

        ▸ <b>Music:</b> /play, /vplay, /playforce, /cplay, /channelplay, /pause, /resume, /skip, /stop, /seek, /loop, /shuffle, /queue, /autoplay, /playmode, /voteskip, /radio
        ▸ <b>Moderation:</b> /promote, /demote, /ban, /tban, /unban, /kick, /mute, /tmute, /unmute, /warn, /warns, /resetwarn, /lock, /unlock, /locks, /rules, /save, /get, /filter, /afk, /del, /approve
        ▸ <b>Tools &amp; Sudo:</b> /ping, /stats, /gstats, /activevc, /lang, /settings, /privacy, /addsudo, /gban, /maintenance

        <blockquote>◈ Use any prefix: <code>/</code>, <code>!</code>, <code>%</code>, <code>,</code>, <code>@</code>, <code>#</code></blockquote>",
        pe("QUEUE_LIST"),
        to_small_caps("HELP MENU")
    )
}

pub async fn handle_tools_callback(
    bot: &Bot,
    q: &CallbackQuery,
    state: &Arc<AppState>,
    data: &str,
) -> ResponseResult<bool> {
    match data {
        "help_main" => {
            if let Some(msg) = q.regular_message() {
                let kb = InlineKeyboardMarkup::new(vec![vec![
                    InlineKeyboardButton::callback("« Back", "start_back"),
                    InlineKeyboardButton::callback("✖ Close", "close"),
                ]]);
                let _ = bot
                    .edit_message_text(msg.chat.id, msg.id, help_text())
                    .parse_mode(ParseMode::Html)
                    .link_preview_options(no_preview())
                    .reply_markup(kb)
                    .await;
            }
            let _ = bot.answer_callback_query(q.id.clone()).await;
            Ok(true)
        }
        "settings_helper" => {
            if let Some(msg) = q.regular_message() {
                let chat_id = msg.chat.id.0;
                let lang = state.db.get_lang(chat_id).await;
                let autoplay = state.db.autoplay_cache.get(&chat_id).map(|v| *v).unwrap_or(false);
                let kb = InlineKeyboardMarkup::new(vec![vec![
                    InlineKeyboardButton::callback("« Back", "start_back"),
                    InlineKeyboardButton::callback("✖ Close", "close"),
                ]]);
                let text = format!(
                    "{} <b>{}</b>

▸ Language: <code>{lang}</code>
▸ Autoplay: <code>{}</code>
▸ Vote Skip Limit: <code>{}</code>

<blockquote>◈ Use /lang or /autoplay to update chat preferences.</blockquote>",
                    pe("SLIDERS_EQ"),
                    to_small_caps("CHAT SETTINGS"),
                    if autoplay { "ON" } else { "OFF" },
                    state.config.vote_skip_limit
                );
                let _ = bot
                    .edit_message_text(msg.chat.id, msg.id, text)
                    .parse_mode(ParseMode::Html)
                    .link_preview_options(no_preview())
                    .reply_markup(kb)
                    .await;
            }
            let _ = bot.answer_callback_query(q.id.clone()).await;
            Ok(true)
        }
        "start_back" => {
            if let Some(msg) = q.regular_message() {
                let kb = InlineKeyboardMarkup::new(vec![
                    vec![
                        InlineKeyboardButton::callback("📚 Help & Commands", "help_main"),
                        InlineKeyboardButton::callback("⚙️ Settings", "settings_helper"),
                    ],
                    vec![
                        InlineKeyboardButton::url("💬 Support", state.config.support_group.parse().unwrap()),
                        InlineKeyboardButton::url("📢 Updates", state.config.support_channel.parse().unwrap()),
                    ],
                ]);
                let text = format!(
                    "{} <b>{}</b>

{} Native <b>100% Rust</b> Telegram Voice Chat Music, Video Streaming &amp; Group Management Bot.

<blockquote>◈ Use /play to stream music or /help to explore all commands.</blockquote>",
                    pe("DOUBLE_MUSIC_NOTES"),
                    to_small_caps("AOI TG MUSIC BOT — RUST EDITION"),
                    pe("HEADPHONES")
                );
                let _ = bot
                    .edit_message_text(msg.chat.id, msg.id, text)
                    .parse_mode(ParseMode::Html)
                    .link_preview_options(no_preview())
                    .reply_markup(kb)
                    .await;
            }
            let _ = bot.answer_callback_query(q.id.clone()).await;
            Ok(true)
        }
        _ => Ok(false),
    }
}
