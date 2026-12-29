//! Owner & Sudo system: /addsudo, /delsudo, /sudolist, /gban, /ungban,
//! /gbannedusers, /block, /unblock, /blockedusers, /blacklistchat,
//! /whitelistchat, /blacklistedchat, /authorize, /unauthorize, /authorized,
//! /broadcast (modes: -pin/-pinloud/-user/-assistant/-nobot), /maintenance,
//! /logger, /autoend, /log, /usage, /get_var, /set_var, /del_var,
//! /gitpull, /restart, and owner-restricted /sh.
//!
//! Permission model (Python parity): owner-only = addsudo/delsudo/sh/
//! restart/broadcast/gitpull; sudo = the rest; public = sudolist,
//! blacklistedchat. Known sudo-only commands from a non-sudo user get a
//! denial reply; unknown commands return `false` so later handlers
//! (tools/manage) still see them.

use crate::core::database::collections;
use crate::core::AppState;
use crate::utils::premium_emoji::{escape_html, pe, to_small_caps};
use crate::utils::rich_msg::format_lang;
use futures::StreamExt;
use mongodb::bson::doc;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use teloxide::prelude::*;
use teloxide::types::{InputFile, ParseMode};

/// Commands only the owner may run (sudo-but-not-owner gets a denial).
const OWNER_ONLY: &[&str] = &[
    "addsudo", "delsudo", "sh", "restart", "broadcast", "gcast", "gitpull", "up", "update",
];

/// Every command this handler owns that needs sudo/owner. None of these
/// names is handled by tools/manage/play/admins, so denying a non-sudo
/// user here (returning true) cannot shadow another handler.
const SUDO_KNOWN: &[&str] = &[
    "addsudo", "delsudo", "gban", "ungban", "gbannedusers", "maintenance",
    "blacklistchat", "whitelistchat", "sh", "block", "unblock", "blockedusers",
    "authorize", "unauthorize", "authorized", "broadcast", "gcast", "usage",
    "restart", "autoend", "logger", "log", "logs", "get_log", "getlog",
    "get_logs", "getlogs", "get_var", "getvar", "set_var", "setvar",
    "del_var", "delvar", "gitpull", "up", "update",
];

/// Var names containing any of these are treated as secrets: their value
/// is never shown, set or deleted through chat commands.
const SECRET_NAME_PARTS: &[&str] = &[
    "TOKEN", "KEY", "SECRET", "PASSWORD", "PASSWD", "SESSION", "URI",
    "API_HASH", "APIHASH", "HASH", "AUTH", "PRIVATE", "CREDENTIAL", "MONGO",
    "DSN", "COOKIE",
];

/// i18n shortcut: `state.i18n.get(lang, key)`.
fn tr(state: &Arc<AppState>, lang: &str, key: &str) -> String {
    state.i18n.get(lang, key)
}

/// i18n shortcut with `{0}`/`{1}` placeholders via `format_lang`.
fn trf(state: &Arc<AppState>, lang: &str, key: &str, args: &[&str]) -> String {
    format_lang(&state.i18n.get(lang, key), args)
}

pub fn is_secret_var_name(name: &str) -> bool {
    let up = name.to_ascii_uppercase();
    SECRET_NAME_PARTS.iter().any(|p| up.contains(p))
}

pub fn valid_var_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Parse a toggle argument: `None` = invalid, `Some(None)` = status only,
/// `Some(Some(b))` = set to b.
fn toggle_arg(arg: &str) -> Option<Option<bool>> {
    match arg.trim().to_ascii_lowercase().as_str() {
        "" => Some(None),
        "on" | "enable" | "enabled" | "true" | "yes" => Some(Some(true)),
        "off" | "disable" | "disabled" | "false" | "no" => Some(Some(false)),
        _ => None,
    }
}

fn format_id_list(
    state: &Arc<AppState>,
    lang: &str,
    title_key: &str,
    mut ids: Vec<i64>,
    empty_key: &str,
) -> String {
    let title = tr(state, lang, title_key);
    ids.sort_unstable();
    ids.dedup();
    if ids.is_empty() {
        return format!(
            "{} <b>{}</b>\n\n{}",
            pe("CHECK_CIRCLE"),
            to_small_caps(&title),
            tr(state, lang, empty_key)
        );
    }
    let total = ids.len();
    let body = ids
        .iter()
        .take(100)
        .map(|id| format!("• <code>{id}</code>"))
        .collect::<Vec<_>>()
        .join("\n");
    let more = if total > 100 {
        trf(state, lang, "sudo_more", &[&(total - 100).to_string()])
    } else {
        String::new()
    };
    format!(
        "{} <b>{}</b> ({total})\n{body}{more}",
        pe("CHECK_CIRCLE"),
        to_small_caps(&title)
    )
}

// ── Broadcast ────────────────────────────────────────────────────────────────

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct BroadcastFlags {
    /// Pin the message in each chat (silent unless `pin_loud`).
    pub pin: bool,
    pub pin_loud: bool,
    /// Send to served users (PM) instead of served chats.
    pub user: bool,
    /// Also broadcast from assistant account(s) to their dialogs.
    pub assistant: bool,
    /// Only assistant broadcast; the bot itself sends nothing.
    pub nobot: bool,
}

impl BroadcastFlags {
    pub fn wants_chats(&self) -> bool {
        !self.user && !self.nobot
    }
    pub fn wants_users(&self) -> bool {
        self.user && !self.nobot
    }
    pub fn wants_assistant(&self) -> bool {
        self.assistant || self.nobot
    }
}

/// Split broadcast flags out of the argument text. Flags may appear
/// anywhere as whole tokens; with no flags the text is returned verbatim
/// (newlines preserved).
pub fn parse_broadcast(args: &str) -> (BroadcastFlags, String) {
    let mut flags = BroadcastFlags::default();
    let mut words: Vec<&str> = Vec::new();
    let mut saw_flag = false;
    for tok in args.split_whitespace() {
        match tok.to_ascii_lowercase().as_str() {
            "-pin" => {
                flags.pin = true;
                saw_flag = true;
            }
            "-pinloud" => {
                flags.pin = true;
                flags.pin_loud = true;
                saw_flag = true;
            }
            "-user" => {
                flags.user = true;
                saw_flag = true;
            }
            "-assistant" => {
                flags.assistant = true;
                saw_flag = true;
            }
            "-nobot" => {
                flags.nobot = true;
                saw_flag = true;
            }
            _ => words.push(tok),
        }
    }
    if saw_flag {
        (flags, words.join(" "))
    } else {
        (flags, args.trim().to_string())
    }
}

fn assistant_broadcast_available(state: &Arc<AppState>) -> bool {
    #[cfg(feature = "mtproto")]
    {
        (1..=state.assistants.total_count()).any(|i| state.assistants.is_connected(i))
    }
    #[cfg(not(feature = "mtproto"))]
    {
        let _ = state;
        false
    }
}

/// Broadcast from every connected assistant to its own dialogs (cap 500
/// dialogs per assistant). Returns (sent, failed, assistants_used).
#[cfg(feature = "mtproto")]
async fn assistant_broadcast(state: &Arc<AppState>, text: &str) -> (usize, usize, usize) {
    let (mut sent, mut failed, mut used) = (0usize, 0usize, 0usize);
    for idx in 1..=state.assistants.total_count() {
        let Some(client) = state.assistants.get_client(idx) else {
            continue;
        };
        used += 1;
        let mut iter = client.iter_dialogs();
        let mut seen = 0usize;
        loop {
            if seen >= 500 {
                break;
            }
            match iter.next(&client).await {
                Ok(Some(dialog)) => {
                    seen += 1;
                    let Some(peer) = dialog.peer().cloned() else {
                        continue;
                    };
                    match client
                        .send_message(ferogram::PeerRef::from(peer), text.to_string())
                        .await
                    {
                        Ok(_) => sent += 1,
                        Err(e) => {
                            failed += 1;
                            tracing::warn!("assistant broadcast send failed: {e}");
                        }
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                }
                Ok(None) => break,
                Err(e) => {
                    failed += 1;
                    tracing::warn!("assistant broadcast dialog list failed: {e}");
                    break;
                }
            }
        }
    }
    (sent, failed, used)
}

#[cfg(not(feature = "mtproto"))]
async fn assistant_broadcast(_state: &Arc<AppState>, _text: &str) -> (usize, usize, usize) {
    (0, 0, 0)
}

async fn served_user_ids(state: &Arc<AppState>) -> Vec<i64> {
    let mut out = Vec::new();
    if let Some(col) = state.db.collection(collections::TG_USERS) {
        if let Ok(mut cursor) = col.find(doc! {}).await {
            while let Some(Ok(doc)) = cursor.next().await {
                if let Ok(id) = doc.get_i64("user_id") {
                    if id > 0 {
                        out.push(id);
                        if out.len() >= 1000 {
                            break;
                        }
                    }
                }
            }
        }
    }
    out.sort_unstable();
    out.dedup();
    out
}

async fn do_broadcast(
    bot: &Bot,
    msg: &Message,
    state: &Arc<AppState>,
    lang: &str,
    args: &str,
) -> ResponseResult<()> {
    let (flags, mut text) = parse_broadcast(args);
    if text.trim().is_empty() {
        if let Some(reply) = msg.reply_to_message() {
            text = reply
                .text()
                .or_else(|| reply.caption())
                .unwrap_or("")
                .trim()
                .to_string();
        }
    }
    if text.trim().is_empty() {
        bot.send_message(msg.chat.id, tr(state, lang, "sudo_broadcast_usage"))
        .parse_mode(ParseMode::Html)
        .await?;
        return Ok(());
    }
    // Assistant mode manga hai par assistant available nahi: honest reply,
    // aur normal broadcast chup-chaap NAHI karte (user ko lagega assistant
    // se gaya jabki bot se gaya hota).
    if flags.wants_assistant() && !assistant_broadcast_available(state) {
        bot.send_message(
            msg.chat.id,
            tr(state, lang, "sudo_assistant_broadcast_unavailable"),
        )
        .await?;
        return Ok(());
    }

    let mut parts: Vec<String> = Vec::new();

    if flags.wants_chats() {
        let chats = state.db.served_chat_ids().await;
        let total = chats.len();
        let (mut sent, mut failed, mut pinned, mut pin_failed) = (0usize, 0usize, 0usize, 0usize);
        for cid in chats.iter().take(500) {
            match bot.send_message(ChatId(*cid), &text).await {
                Ok(sent_msg) => {
                    sent += 1;
                    if flags.pin {
                        match bot
                            .pin_chat_message(ChatId(*cid), sent_msg.id)
                            .disable_notification(!flags.pin_loud)
                            .await
                        {
                            Ok(_) => pinned += 1,
                            Err(_) => pin_failed += 1,
                        }
                    }
                }
                Err(_) => failed += 1,
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        let mut line = trf(
            state,
            lang,
            "sudo_broadcast_chats",
            &[&sent.to_string(), &failed.to_string()],
        );
        if flags.pin {
            line.push_str(&trf(
                state,
                lang,
                "sudo_broadcast_pinned",
                &[&pinned.to_string(), &pin_failed.to_string()],
            ));
        }
        if total > 500 {
            line.push_str(&trf(
                state,
                lang,
                "sudo_broadcast_chats_cap",
                &[&total.to_string()],
            ));
        }
        parts.push(line);
    }

    if flags.wants_users() {
        let users = served_user_ids(state).await;
        let total = users.len();
        let (mut sent, mut failed) = (0usize, 0usize);
        for uid in users.iter().take(500) {
            match bot.send_message(ChatId(*uid), &text).await {
                Ok(_) => sent += 1,
                Err(_) => failed += 1,
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        let mut line = trf(
            state,
            lang,
            "sudo_broadcast_users",
            &[&sent.to_string(), &failed.to_string()],
        );
        if total > 500 {
            line.push_str(&trf(
                state,
                lang,
                "sudo_broadcast_users_cap",
                &[&total.to_string()],
            ));
        }
        parts.push(line);
    }

    if flags.pin && !flags.wants_chats() {
        parts.push(tr(state, lang, "sudo_broadcast_pin_note"));
    }

    if flags.wants_assistant() {
        let (sent, failed, used) = assistant_broadcast(state, &text).await;
        parts.push(trf(
            state,
            lang,
            "sudo_broadcast_assistant",
            &[&used.to_string(), &sent.to_string(), &failed.to_string()],
        ));
    }

    bot.send_message(
        msg.chat.id,
        format!(
            "{} {}",
            pe("CHECK_CIRCLE"),
            trf(state, lang, "sudo_broadcast_done", &[&parts.join("\n")])
        ),
    )
    .parse_mode(ParseMode::Html)
    .await?;
    Ok(())
}

// ── Update (gitpull) ─────────────────────────────────────────────────────────

/// Check the latest GitHub release, report it, then exit so the hosting
/// start script pulls/starts the new binary (same contract as /restart).
async fn do_gitpull(bot: &Bot, msg: &Message, state: &Arc<AppState>, lang: &str) -> ResponseResult<()> {
    let url = "https://api.github.com/repos/MrZyro/AoiRustTgMusicBot/releases/latest";
    let client = match reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(15))
        .user_agent("AoiRustTgMusicBot")
        .build()
    {
        Ok(c) => c,
        Err(e) => {
            bot.send_message(
                msg.chat.id,
                trf(state, lang, "sudo_update_check_failed", &[&escape_html(&e.to_string())]),
            )
                .parse_mode(ParseMode::Html)
                .await?;
            return Ok(());
        }
    };
    let resp = client
        .get(url)
        .header(reqwest::header::ACCEPT, "application/vnd.github+json")
        .send()
        .await;
    let json: Result<serde_json::Value, String> = match resp {
        Ok(r) if r.status().is_success() => r
            .json::<serde_json::Value>()
            .await
            .map_err(|e| e.to_string()),
        Ok(r) => Err(trf(
            state,
            lang,
            "sudo_github_http_error",
            &[&r.status().to_string()],
        )),
        Err(e) => Err(e.to_string()),
    };
    match json {
        Ok(v) => {
            let tag = v.get("tag_name").and_then(|t| t.as_str()).unwrap_or("?");
            let name = v.get("name").and_then(|t| t.as_str()).unwrap_or(tag);
            let html_url = v.get("html_url").and_then(|t| t.as_str()).unwrap_or("");
            let published = v
                .get("published_at")
                .and_then(|t| t.as_str())
                .unwrap_or("");
            bot.send_message(
                msg.chat.id,
                format!(
                    "{} {}",
                    pe("CHECK_CIRCLE"),
                    trf(
                        state,
                        lang,
                        "sudo_latest_release",
                        &[
                            &escape_html(name),
                            &escape_html(tag),
                            &if published.is_empty() {
                                String::new()
                            } else {
                                format!(" · {}", escape_html(published))
                            },
                            &escape_html(html_url),
                            env!("CARGO_PKG_VERSION"),
                        ],
                    )
                ),
            )
            .parse_mode(ParseMode::Html)
            .await?;
            tokio::spawn(async {
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                std::process::exit(0);
            });
        }
        Err(e) => {
            // Check hi fail ho gaya to blind restart nahi karte.
            bot.send_message(
                msg.chat.id,
                trf(
                    state,
                    lang,
                    "sudo_update_check_failed_no_restart",
                    &[&escape_html(&e)],
                ),
            )
            .parse_mode(ParseMode::Html)
            .await?;
        }
    }
    Ok(())
}

// ── Handler ──────────────────────────────────────────────────────────────────

pub async fn handle_sudo_command(
    bot: &Bot,
    msg: &Message,
    state: &Arc<AppState>,
    cmd: &str,
    args: &str,
) -> ResponseResult<bool> {
    let uid = msg.from.as_ref().map(|u| u.id.0).unwrap_or(0);
    let lang = state.db.get_lang(msg.chat.id.0).await;
    let is_owner = state.config.is_owner(uid);
    let is_sudo = is_owner || state.db.sudoers_cache.contains_key(&uid);

    // Python me public lists: sudolist, blacklistedchat.
    let public = matches!(cmd, "sudolist" | "blacklistedchat");
    if !is_sudo && !public {
        if SUDO_KNOWN.contains(&cmd) {
            bot.send_message(msg.chat.id, tr(state, &lang, "sudo_only"))
                .await?;
            return Ok(true);
        }
        // Unknown command: chup raho, tools/manage ko chance do.
        return Ok(false);
    }
    if is_sudo && !is_owner && OWNER_ONLY.contains(&cmd) {
        bot.send_message(msg.chat.id, tr(state, &lang, "owner_only"))
            .await?;
        return Ok(true);
    }

    let target_uid = |args: &str| -> Option<u64> {
        args.split_whitespace()
            .next()
            .and_then(|t| t.parse::<u64>().ok())
            .filter(|id| *id > 0)
            .or_else(|| {
                msg.reply_to_message()
                    .and_then(|r| r.from.as_ref())
                    .map(|u| u.id.0)
            })
    };

    match cmd {
        "addsudo" => {
            match target_uid(args) {
                Some(target) => match state.db.add_sudo(target).await {
                    Ok(()) => {
                        bot.send_message(msg.chat.id, format!("{} {}", pe("CHECK_CIRCLE"), trf(state, &lang, "sudo_added_sudoer", &[&target.to_string()])))
                            .parse_mode(ParseMode::Html).await?;
                    }
                    Err(e) => {
                        bot.send_message(msg.chat.id, trf(state, &lang, "sudo_failed", &[&escape_html(&e.to_string())]))
                            .parse_mode(ParseMode::Html).await?;
                    }
                },
                None => {
                    bot.send_message(msg.chat.id, trf(state, &lang, "sudo_usage_user_reply", &["addsudo"]))
                        .parse_mode(ParseMode::Html).await?;
                }
            }
            return Ok(true);
        }
        "delsudo" => {
            match target_uid(args) {
                Some(target) => match state.db.remove_sudo(target).await {
                    Ok(()) => {
                        bot.send_message(msg.chat.id, format!("{} {}", pe("CHECK_CIRCLE"), trf(state, &lang, "sudo_removed_sudoer", &[&target.to_string()])))
                            .parse_mode(ParseMode::Html).await?;
                    }
                    Err(e) => {
                        bot.send_message(msg.chat.id, trf(state, &lang, "sudo_failed", &[&escape_html(&e.to_string())]))
                            .parse_mode(ParseMode::Html).await?;
                    }
                },
                None => {
                    bot.send_message(msg.chat.id, trf(state, &lang, "sudo_usage_user_reply", &["delsudo"]))
                        .parse_mode(ParseMode::Html).await?;
                }
            }
            return Ok(true);
        }
        "sudolist" => {
            let mut list = state.config.owner_ids.clone();
            list.extend(state.db.get_sudoers());
            let ids: Vec<i64> = list.into_iter().map(|id| id as i64).collect();
            bot.send_message(
                msg.chat.id,
                format_id_list(state, &lang, "sudo_title_sudo_users", ids, "sudo_no_sudo_users"),
            )
                .parse_mode(ParseMode::Html)
                .await?;
            return Ok(true);
        }
        "gban" => {
            match target_uid(args) {
                Some(target) if state.config.is_owner(target) => {
                    bot.send_message(msg.chat.id, tr(state, &lang, "sudo_cannot_gban_owner"))
                        .await?;
                }
                Some(target) => match state.db.add_gban(target).await {
                    Ok(()) => {
                        bot.send_message(msg.chat.id, format!("{} {}", pe("CHECK_CIRCLE"), trf(state, &lang, "sudo_gbanned", &[&target.to_string()])))
                            .parse_mode(ParseMode::Html).await?;
                    }
                    Err(e) => {
                        bot.send_message(msg.chat.id, trf(state, &lang, "sudo_failed", &[&escape_html(&e.to_string())]))
                            .parse_mode(ParseMode::Html).await?;
                    }
                },
                None => {
                    bot.send_message(msg.chat.id, trf(state, &lang, "sudo_usage_user_reply", &["gban"]))
                        .parse_mode(ParseMode::Html).await?;
                }
            }
            return Ok(true);
        }
        "ungban" => {
            match target_uid(args) {
                Some(target) if state.config.is_owner(target) => {
                    bot.send_message(msg.chat.id, tr(state, &lang, "sudo_cannot_gban_owner"))
                        .await?;
                }
                Some(target) => match state.db.remove_gban(target).await {
                    Ok(()) => {
                        bot.send_message(msg.chat.id, format!("{} {}", pe("CHECK_CIRCLE"), trf(state, &lang, "sudo_ungbanned", &[&target.to_string()])))
                            .parse_mode(ParseMode::Html).await?;
                    }
                    Err(e) => {
                        bot.send_message(msg.chat.id, trf(state, &lang, "sudo_failed", &[&escape_html(&e.to_string())]))
                            .parse_mode(ParseMode::Html).await?;
                    }
                },
                None => {
                    bot.send_message(msg.chat.id, trf(state, &lang, "sudo_usage_user_reply", &["ungban"]))
                        .parse_mode(ParseMode::Html).await?;
                }
            }
            return Ok(true);
        }
        "maintenance" => {
            let next = match args.trim().to_ascii_lowercase().as_str() {
                "enable" | "on" => true,
                "disable" | "off" => false,
                "" => !state.db.maintenance_mode.load(Ordering::Relaxed),
                _ => {
                    bot.send_message(msg.chat.id, tr(state, &lang, "sudo_usage_maintenance"))
                        .parse_mode(ParseMode::Html).await?;
                    return Ok(true);
                }
            };
            state.db.maintenance_mode.store(next, Ordering::Relaxed);
            // Persist: restart ke baad bhi maintenance ON rahe (load_caches
            // is global setting ko padh kar atomic set karta hai).
            state
                .db
                .set_setting(0, "maintenance", if next { "true" } else { "false" });
            bot.send_message(
                msg.chat.id,
                format!(
                    "{} {}",
                    pe("SLIDERS_EQ"),
                    trf(
                        state,
                        &lang,
                        "sudo_maintenance_mode",
                        &[&tr(state, &lang, if next { "sudo_on" } else { "sudo_off" })],
                    )
                ),
            )
            .parse_mode(ParseMode::Html)
            .await?;
            return Ok(true);
        }
        "logger" | "autoend" => {
            let current = if cmd == "logger" {
                state.logger_enabled()
            } else {
                state.voice.is_autoend()
            };
            match toggle_arg(args) {
                None => {
                    bot.send_message(msg.chat.id, trf(state, &lang, "sudo_usage_toggle", &[cmd]))
                        .parse_mode(ParseMode::Html).await?;
                }
                Some(None) => {
                    bot.send_message(
                        msg.chat.id,
                        format!(
                            "{} {}",
                            pe("SLIDERS_EQ"),
                            trf(
                                state,
                                &lang,
                                "sudo_toggle_status",
                                &[
                                    &to_small_caps(&cmd.to_ascii_uppercase()),
                                    &tr(state, &lang, if current { "sudo_on" } else { "sudo_off" }),
                                    cmd,
                                ],
                            )
                        ),
                    )
                    .parse_mode(ParseMode::Html)
                    .await?;
                }
                Some(Some(next)) => {
                    if cmd == "logger" && next {
                        // Only acknowledge ON after Telegram accepts a real probe.
                        if let Err(e) = state.send_log(&format!("✅ <b>@{}</b> · /logger", state.bot_username())).await {
                            tracing::warn!("LOGGER_ID test failed: {e}");
                            bot.send_message(msg.chat.id,
                                trf(state, &lang, "manage_log_channel_unreachable", &[&escape_html(&e.to_string())]))
                                .parse_mode(ParseMode::Html).await?;
                            return Ok(true);
                        }
                    }
                    state
                        .db
                        .set_setting(0, cmd, if next { "true" } else { "false" });
                    if cmd == "autoend" {
                        // Immediate effect is process me; persisted setting
                        // restart par autoend_fn wiring se lagti hai.
                        state.voice.set_autoend(next);
                    }
                    let note = tr(
                        state,
                        &lang,
                        if cmd == "autoend" {
                            "sudo_autoend_note"
                        } else {
                            "sudo_logger_note"
                        },
                    );
                    bot.send_message(
                        msg.chat.id,
                        format!(
                            "{} {}",
                            pe("SLIDERS_EQ"),
                            trf(
                                state,
                                &lang,
                                "sudo_toggle_set",
                                &[
                                    &to_small_caps(&cmd.to_ascii_uppercase()),
                                    &tr(state, &lang, if next { "sudo_on" } else { "sudo_off" }),
                                    &note,
                                ],
                            )
                        ),
                    )
                    .parse_mode(ParseMode::Html)
                    .await?;
                }
            }
            return Ok(true);
        }
        "blacklistchat" | "whitelistchat" => {
            match args.trim().parse::<i64>() {
                Ok(cid) => {
                    if cmd == "blacklistchat" {
                        let _ = state.db.blacklist_chat(cid).await;
                        // Python parity: blacklist + bot us chat se leave.
                        let left = bot.leave_chat(ChatId(cid)).await.is_ok();
                        bot.send_message(
                            msg.chat.id,
                            format!(
                                "{} {}",
                                pe("CHECK_CIRCLE"),
                                trf(
                                    state,
                                    &lang,
                                    "sudo_blacklisted_chat",
                                    &[
                                        &cid.to_string(),
                                        &if left {
                                            tr(state, &lang, "sudo_bot_left_chat")
                                        } else {
                                            String::new()
                                        },
                                    ],
                                )
                            ),
                        )
                        .parse_mode(ParseMode::Html)
                        .await?;
                    } else {
                        let _ = state.db.unblacklist_chat(cid).await;
                        bot.send_message(msg.chat.id, format!("{} {}", pe("CHECK_CIRCLE"), trf(state, &lang, "sudo_whitelisted_chat", &[&cid.to_string()])))
                            .parse_mode(ParseMode::Html)
                            .await?;
                    }
                }
                Err(_) => {
                    bot.send_message(msg.chat.id, trf(state, &lang, "sudo_usage_chat_id", &[cmd]))
                        .parse_mode(ParseMode::Html)
                        .await?;
                }
            }
            return Ok(true);
        }
        "blacklistedchat" => {
            let ids: Vec<i64> = state
                .db
                .blacklisted_chats_cache
                .iter()
                .map(|e| *e.key())
                .collect();
            bot.send_message(
                msg.chat.id,
                format_id_list(
                    state,
                    &lang,
                    "sudo_title_blacklisted_chats",
                    ids,
                    "sudo_no_blacklisted_chats",
                ),
            )
            .parse_mode(ParseMode::Html)
            .await?;
            return Ok(true);
        }
        "authorized" => {
            let ids: Vec<i64> = state
                .db
                .private_chats_cache
                .iter()
                .map(|e| *e.key())
                .collect();
            bot.send_message(
                msg.chat.id,
                format_id_list(
                    state,
                    &lang,
                    "sudo_title_authorized_chats",
                    ids,
                    "sudo_no_authorized_chats",
                ),
            )
            .parse_mode(ParseMode::Html)
            .await?;
            return Ok(true);
        }
        "blockedusers" => {
            let ids: Vec<i64> = state
                .db
                .blocked_cache
                .iter()
                .map(|e| *e.key() as i64)
                .collect();
            bot.send_message(
                msg.chat.id,
                format_id_list(
                    state,
                    &lang,
                    "sudo_title_blocked_users",
                    ids,
                    "sudo_no_blocked_users",
                ),
            )
            .parse_mode(ParseMode::Html)
            .await?;
            return Ok(true);
        }
        "sh" => {
            if args.trim().is_empty() {
                bot.send_message(msg.chat.id, tr(state, &lang, "sudo_usage_sh"))
                    .parse_mode(ParseMode::Html)
                    .await?;
                return Ok(true);
            }
            let out = tokio::time::timeout(
                std::time::Duration::from_secs(30),
                tokio::process::Command::new("sh").arg("-c").arg(args).output(),
            )
            .await;
            let text = match out {
                Err(_) => tr(state, &lang, "sudo_sh_timeout"),
                Ok(out) => match out {
                Ok(o) => {
                    let combined = format!(
                        "{}{}",
                        String::from_utf8_lossy(&o.stdout),
                        String::from_utf8_lossy(&o.stderr)
                    );
                    let clipped: String = combined.chars().take(3500).collect();
                    let shown = if clipped.is_empty() {
                        tr(state, &lang, "sudo_sh_no_output")
                    } else {
                        clipped
                    };
                    format!("<pre>{}</pre>", escape_html(&shown))
                }
                    Err(e) => trf(state, &lang, "sudo_sh_error", &[&escape_html(&e.to_string())]),
                },
            };
            bot.send_message(msg.chat.id, text)
                .parse_mode(ParseMode::Html)
                .await?;
            return Ok(true);
        }
        "gbannedusers" => {
            let ids: Vec<i64> = state
                .db
                .gbanned_cache
                .iter()
                .map(|e| *e.key() as i64)
                .collect();
            bot.send_message(
                msg.chat.id,
                format_id_list(
                    state,
                    &lang,
                    "sudo_title_gbanned_users",
                    ids,
                    "sudo_no_gbanned_users",
                ),
            )
                .parse_mode(ParseMode::Html).await?;
            return Ok(true);
        }
        "block" | "unblock" => {
            match target_uid(args) {
                Some(target) => {
                    let res = if cmd == "block" {
                        state.db.block_user(target).await
                    } else {
                        state.db.unblock_user(target).await
                    };
                    let text = match res {
                        Ok(()) => format!(
                            "{} {}",
                            pe("CHECK_CIRCLE"),
                            trf(
                                state,
                                &lang,
                                if cmd == "block" { "sudo_blocked" } else { "sudo_unblocked" },
                                &[&target.to_string()],
                            )
                        ),
                        Err(e) => trf(state, &lang, "sudo_failed", &[&escape_html(&e.to_string())]),
                    };
                    bot.send_message(msg.chat.id, text).parse_mode(ParseMode::Html).await?;
                }
                None => {
                    bot.send_message(msg.chat.id, trf(state, &lang, "sudo_usage_user_id", &[cmd]))
                        .parse_mode(ParseMode::Html).await?;
                }
            }
            return Ok(true);
        }
        "authorize" | "unauthorize" => {
            let cid = args.trim().parse::<i64>().unwrap_or(msg.chat.id.0);
            let res = if cmd == "authorize" {
                state.db.authorize_chat(cid).await
            } else {
                state.db.unauthorize_chat(cid).await
            };
            let text = match res {
                Ok(()) => format!(
                    "{} {}",
                    pe("CHECK_CIRCLE"),
                    trf(
                        state,
                        &lang,
                        if cmd == "authorize" {
                            "sudo_chat_authorized"
                        } else {
                            "sudo_chat_unauthorized"
                        },
                        &[&cid.to_string()],
                    )
                ),
                Err(e) => trf(state, &lang, "sudo_failed", &[&escape_html(&e.to_string())]),
            };
            bot.send_message(msg.chat.id, text).parse_mode(ParseMode::Html).await?;
            return Ok(true);
        }
        "broadcast" | "gcast" => {
            do_broadcast(bot, msg, state, &lang, args).await?;
            return Ok(true);
        }
        "get_var" | "getvar" | "set_var" | "setvar" | "del_var" | "delvar" => {
            let mut parts = args.trim().splitn(2, char::is_whitespace);
            let name = parts.next().unwrap_or("").trim();
            let value = parts.next().unwrap_or("").trim();
            if !valid_var_name(name) {
                bot.send_message(
                    msg.chat.id,
                    trf(
                        state,
                        &lang,
                        "sudo_usage_var",
                        &[cmd, if cmd.starts_with("set") { " &lt;value&gt;" } else { "" }],
                    ),
                )
                .parse_mode(ParseMode::Html)
                .await?;
                return Ok(true);
            }
            if is_secret_var_name(name) {
                bot.send_message(msg.chat.id, tr(state, &lang, "sudo_secret_var"))
                .await?;
                return Ok(true);
            }
            let upper = name.to_ascii_uppercase();
            let text = match cmd {
                "get_var" | "getvar" => match state.db.get_var(name) {
                    Some(v) => format!(
                        "{} {}",
                        pe("CHECK_CIRCLE"),
                        trf(
                            state,
                            &lang,
                            "sudo_var_value",
                            &[&escape_html(&upper), &escape_html(&v)],
                        )
                    ),
                    None => trf(
                        state,
                        &lang,
                        "sudo_var_not_set",
                        &[&escape_html(&upper)],
                    ),
                },
                "set_var" | "setvar" => {
                    if value.is_empty() {
                        trf(state, &lang, "sudo_usage_set_var", &[cmd])
                    } else {
                        state.db.set_var(name, value);
                        format!(
                            "{} {}",
                            pe("CHECK_CIRCLE"),
                            trf(state, &lang, "sudo_var_set", &[&escape_html(&upper)])
                        )
                    }
                }
                _ => {
                    if state.db.del_var(name) {
                        format!(
                            "{} {}",
                            pe("CHECK_CIRCLE"),
                            trf(state, &lang, "sudo_var_deleted", &[&escape_html(&upper)])
                        )
                    } else {
                        trf(state, &lang, "sudo_var_was_not_set", &[&escape_html(&upper)])
                    }
                }
            };
            bot.send_message(msg.chat.id, text)
                .parse_mode(ParseMode::Html)
                .await?;
            return Ok(true);
        }
        "log" | "logs" | "get_log" | "getlog" | "get_logs" | "getlogs" => {
            let lines = args
                .trim()
                .parse::<usize>()
                .unwrap_or(50)
                .clamp(1, crate::utils::logbuf::CAPACITY);
            let recent = crate::utils::logbuf::recent(lines);
            if recent.is_empty() {
                bot.send_message(msg.chat.id, tr(state, &lang, "sudo_log_empty"))
                .await?;
                return Ok(true);
            }
            let body = recent.join("\n");
            if body.chars().count() <= 3500 {
                bot.send_message(
                    msg.chat.id,
                    format!(
                        "{} {}",
                        pe("CHECK_CIRCLE"),
                        trf(
                            state,
                            &lang,
                            "sudo_bot_logs",
                            &[
                                &to_small_caps(&tr(state, &lang, "sudo_title_bot_logs")),
                                &recent.len().to_string(),
                                &escape_html(&body),
                            ],
                        )
                    ),
                )
                .parse_mode(ParseMode::Html)
                .await?;
            } else {
                bot.send_document(
                    msg.chat.id,
                    InputFile::memory(body.into_bytes()).file_name("bot.log"),
                )
                .caption(trf(
                    state,
                    &lang,
                    "sudo_bot_logs_caption",
                    &[&recent.len().to_string()],
                ))
                .await?;
            }
            return Ok(true);
        }
        "usage" => {
            let snap = crate::utils::sysinfo::collect_snapshot(state.started_at);
            let text = format!(
                "{} {}",
                pe("CPU_SERVER"),
                trf(
                    state,
                    &lang,
                    "sudo_usage_stats",
                    &[
                        &format!("{:.1}", snap.cpu_percent),
                        &format!("{:.1}", snap.ram_percent),
                        &format!("{:.1}", snap.disk_percent),
                        &crate::utils::sysinfo::format_uptime(snap.uptime_secs),
                        &state.voice.active_count().to_string(),
                        &state.assistants.healthy_count().to_string(),
                        &state.assistants.total_count().to_string(),
                    ],
                )
            );
            bot.send_message(msg.chat.id, text).parse_mode(ParseMode::Html).await?;
            return Ok(true);
        }
        "gitpull" | "up" | "update" => {
            do_gitpull(bot, msg, state, &lang).await?;
            return Ok(true);
        }
        "restart" => {
            bot.send_message(msg.chat.id, tr(state, &lang, "sudo_restarting"))
                .await?;
            tokio::spawn(async {
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                std::process::exit(0);
            });
            return Ok(true);
        }
        _ => {}
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn broadcast_no_flags_keeps_text_verbatim() {
        let (flags, text) = parse_broadcast("hello\nworld  !");
        assert_eq!(flags, BroadcastFlags::default());
        assert_eq!(text, "hello\nworld  !");
        assert!(flags.wants_chats() && !flags.wants_users() && !flags.wants_assistant());
    }

    #[test]
    fn broadcast_flags_parse_anywhere() {
        let (flags, text) = parse_broadcast("-pin hello -user world");
        assert!(flags.pin && !flags.pin_loud && flags.user);
        assert_eq!(text, "hello world");
        assert!(flags.wants_users() && !flags.wants_chats());
    }

    #[test]
    fn broadcast_pinloud_is_not_silent_pin() {
        let (flags, text) = parse_broadcast("-pinloud hi");
        assert!(flags.pin && flags.pin_loud);
        assert_eq!(text, "hi");
    }

    #[test]
    fn broadcast_nobot_means_assistant_only() {
        let (flags, _) = parse_broadcast("-nobot -user hi");
        assert!(flags.wants_assistant());
        assert!(!flags.wants_chats() && !flags.wants_users());
        let (flags, _) = parse_broadcast("-assistant hi");
        assert!(flags.wants_chats() && flags.wants_assistant());
    }

    #[test]
    fn broadcast_unknown_dash_words_stay_in_text() {
        let (flags, text) = parse_broadcast("-hello -pinx world");
        assert_eq!(flags, BroadcastFlags::default());
        assert_eq!(text, "-hello -pinx world");
    }

    #[test]
    fn secret_var_names_denied() {
        for name in [
            "BOT_TOKEN", "API_HASH", "MONGO_DB_URI", "STRING_SESSION",
            "MY_SECRET", "DB_PASSWORD", "SPOTIFY_CLIENT_SECRET", "api_key",
            "GIT_TOKEN", "AOI_HOSTING_KEY",
        ] {
            assert!(is_secret_var_name(name), "{name} should be secret");
        }
        for name in ["DURATION_LIMIT", "LOGGER_ID", "SUPPORT_GROUP", "VIDEO_STREAM_LIMIT"] {
            assert!(!is_secret_var_name(name), "{name} should be allowed");
        }
    }

    #[test]
    fn var_name_validation() {
        assert!(valid_var_name("FOO_1"));
        assert!(!valid_var_name(""));
        assert!(!valid_var_name("FOO-BAR"));
        assert!(!valid_var_name("FOO BAR"));
    }

    #[test]
    fn toggle_arg_parsing() {
        assert_eq!(toggle_arg(""), Some(None));
        assert_eq!(toggle_arg("on"), Some(Some(true)));
        assert_eq!(toggle_arg("Disable"), Some(Some(false)));
        assert_eq!(toggle_arg("maybe"), None);
    }
}
