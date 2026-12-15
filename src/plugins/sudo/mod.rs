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

fn format_id_list(title: &str, mut ids: Vec<i64>, empty_text: &str) -> String {
    ids.sort_unstable();
    ids.dedup();
    if ids.is_empty() {
        return format!("{} <b>{}</b>\n\n{empty_text}", pe("CHECK_CIRCLE"), to_small_caps(title));
    }
    let total = ids.len();
    let body = ids
        .iter()
        .take(100)
        .map(|id| format!("• <code>{id}</code>"))
        .collect::<Vec<_>>()
        .join("\n");
    let more = if total > 100 {
        format!("\n…aur {} more.", total - 100)
    } else {
        String::new()
    };
    format!(
        "{} <b>{}</b> ({total})\n{body}{more}",
        pe("CHECK_CIRCLE"),
        to_small_caps(title)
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
        bot.send_message(
            msg.chat.id,
            "Usage: <code>/broadcast [-pin|-pinloud] [-user] [-assistant] [-nobot] &lt;message&gt;</code>\nYa kisi message ko reply karke flags do.\nBina flag = served chats, <code>-user</code> = served users (PM), <code>-assistant</code> = assistant dialogs bhi, <code>-nobot</code> = sirf assistant.",
        )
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
            "🚫 Assistant broadcast abhi possible nahi hai — koi assistant MTProto se connected nahi hai (ya build bina voice-native ke hai). Broadcast bheja hi nahi gaya.",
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
        let mut line = format!("Chats: <b>{sent}</b> sent, <b>{failed}</b> failed");
        if flags.pin {
            line.push_str(&format!(", <b>{pinned}</b> pinned, <b>{pin_failed}</b> pin failed"));
        }
        if total > 500 {
            line.push_str(&format!(" (pehle 500/{total} chats tak cap)"));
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
        let mut line = format!("Users: <b>{sent}</b> sent, <b>{failed}</b> failed");
        if total > 500 {
            line.push_str(&format!(" (pehle 500/{total} users tak cap)"));
        }
        parts.push(line);
    }

    if flags.pin && !flags.wants_chats() {
        parts.push("Note: pin sirf chat broadcast par lagta hai, is mode me pin nahi hua.".to_string());
    }

    if flags.wants_assistant() {
        let (sent, failed, used) = assistant_broadcast(state, &text).await;
        parts.push(format!(
            "Assistant ({used} account): <b>{sent}</b> sent, <b>{failed}</b> failed"
        ));
    }

    bot.send_message(
        msg.chat.id,
        format!("{} Broadcast done:\n{}", pe("CHECK_CIRCLE"), parts.join("\n")),
    )
    .parse_mode(ParseMode::Html)
    .await?;
    Ok(())
}

// ── Update (gitpull) ─────────────────────────────────────────────────────────

/// Check the latest GitHub release, report it, then exit so the hosting
/// start script pulls/starts the new binary (same contract as /restart).
async fn do_gitpull(bot: &Bot, msg: &Message) -> ResponseResult<()> {
    let url = "https://api.github.com/repos/MrZyro/AoiRustTgMusicBot/releases/latest";
    let client = match reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(15))
        .user_agent("AoiRustTgMusicBot")
        .build()
    {
        Ok(c) => c,
        Err(e) => {
            bot.send_message(msg.chat.id, format!("🚫 Update check fail: {}", escape_html(&e.to_string())))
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
        Ok(r) => Err(format!("GitHub API HTTP {}", r.status())),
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
                    "{} Latest release: <b>{}</b> (<code>{}</code>){}\n{}\nCurrent build: <code>v{}</code>\n♻️ Restart kar raha hoon — hosting start script naya binary le lega. (Agar start script auto-update nahi karta, to sirf restart hoga.)",
                    pe("CHECK_CIRCLE"),
                    escape_html(name),
                    escape_html(tag),
                    if published.is_empty() {
                        String::new()
                    } else {
                        format!(" · {}", escape_html(published))
                    },
                    escape_html(html_url),
                    env!("CARGO_PKG_VERSION"),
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
                format!(
                    "🚫 Update check fail ({}). Restart nahi kiya — GitHub release check ke bina update ka pata nahi chalega.",
                    escape_html(&e)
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
    let is_owner = state.config.is_owner(uid);
    let is_sudo = is_owner || state.db.sudoers_cache.contains_key(&uid);

    // Python me public lists: sudolist, blacklistedchat.
    let public = matches!(cmd, "sudolist" | "blacklistedchat");
    if !is_sudo && !public {
        if SUDO_KNOWN.contains(&cmd) {
            bot.send_message(msg.chat.id, "🚫 Ye command sirf sudo/owner ke liye hai.")
                .await?;
            return Ok(true);
        }
        // Unknown command: chup raho, tools/manage ko chance do.
        return Ok(false);
    }
    if is_sudo && !is_owner && OWNER_ONLY.contains(&cmd) {
        bot.send_message(msg.chat.id, "🚫 Ye command sirf owner ke liye hai.")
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
                        bot.send_message(msg.chat.id, format!("{} Added <code>{target}</code> to sudoers.", pe("CHECK_CIRCLE")))
                            .parse_mode(ParseMode::Html).await?;
                    }
                    Err(e) => {
                        bot.send_message(msg.chat.id, format!("🚫 Failed: {}", escape_html(&e.to_string())))
                            .parse_mode(ParseMode::Html).await?;
                    }
                },
                None => {
                    bot.send_message(msg.chat.id, "Usage: <code>/addsudo &lt;user_id&gt;</code> or reply to a user.")
                        .parse_mode(ParseMode::Html).await?;
                }
            }
            return Ok(true);
        }
        "delsudo" => {
            match target_uid(args) {
                Some(target) => match state.db.remove_sudo(target).await {
                    Ok(()) => {
                        bot.send_message(msg.chat.id, format!("{} Removed <code>{target}</code> from sudoers.", pe("CHECK_CIRCLE")))
                            .parse_mode(ParseMode::Html).await?;
                    }
                    Err(e) => {
                        bot.send_message(msg.chat.id, format!("🚫 Failed: {}", escape_html(&e.to_string())))
                            .parse_mode(ParseMode::Html).await?;
                    }
                },
                None => {
                    bot.send_message(msg.chat.id, "Usage: <code>/delsudo &lt;user_id&gt;</code> or reply to a user.")
                        .parse_mode(ParseMode::Html).await?;
                }
            }
            return Ok(true);
        }
        "sudolist" => {
            let mut list = state.config.owner_ids.clone();
            list.extend(state.db.get_sudoers());
            let ids: Vec<i64> = list.into_iter().map(|id| id as i64).collect();
            bot.send_message(msg.chat.id, format_id_list("SUDO USERS", ids, "No sudo users."))
                .parse_mode(ParseMode::Html)
                .await?;
            return Ok(true);
        }
        "gban" => {
            match target_uid(args) {
                Some(target) if state.config.is_owner(target) => {
                    bot.send_message(msg.chat.id, "🚫 Owner ko gban nahi kar sakte.").await?;
                }
                Some(target) => match state.db.add_gban(target).await {
                    Ok(()) => {
                        bot.send_message(msg.chat.id, format!("{} Globally banned <code>{target}</code>.", pe("CHECK_CIRCLE")))
                            .parse_mode(ParseMode::Html).await?;
                    }
                    Err(e) => {
                        bot.send_message(msg.chat.id, format!("🚫 Failed: {}", escape_html(&e.to_string())))
                            .parse_mode(ParseMode::Html).await?;
                    }
                },
                None => {
                    bot.send_message(msg.chat.id, "Usage: <code>/gban &lt;user_id&gt;</code> or reply to a user.")
                        .parse_mode(ParseMode::Html).await?;
                }
            }
            return Ok(true);
        }
        "ungban" => {
            match target_uid(args) {
                Some(target) if state.config.is_owner(target) => {
                    bot.send_message(msg.chat.id, "🚫 Owner ko gban nahi kar sakte.").await?;
                }
                Some(target) => match state.db.remove_gban(target).await {
                    Ok(()) => {
                        bot.send_message(msg.chat.id, format!("{} Removed global ban for <code>{target}</code>.", pe("CHECK_CIRCLE")))
                            .parse_mode(ParseMode::Html).await?;
                    }
                    Err(e) => {
                        bot.send_message(msg.chat.id, format!("🚫 Failed: {}", escape_html(&e.to_string())))
                            .parse_mode(ParseMode::Html).await?;
                    }
                },
                None => {
                    bot.send_message(msg.chat.id, "Usage: <code>/ungban &lt;user_id&gt;</code> or reply to a user.")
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
                    bot.send_message(msg.chat.id, "Usage: <code>/maintenance on|off</code>")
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
                format!("{} Maintenance mode: <b>{}</b>", pe("SLIDERS_EQ"), if next { "ON" } else { "OFF" }),
            )
            .parse_mode(ParseMode::Html)
            .await?;
            return Ok(true);
        }
        "logger" | "autoend" => {
            let current = state.db.setting_bool(0, cmd, false);
            match toggle_arg(args) {
                None => {
                    bot.send_message(msg.chat.id, format!("Usage: <code>/{cmd} on|off</code>"))
                        .parse_mode(ParseMode::Html).await?;
                }
                Some(None) => {
                    bot.send_message(
                        msg.chat.id,
                        format!(
                            "{} <b>{}</b>: <b>{}</b>\nUsage: <code>/{cmd} on|off</code>",
                            pe("SLIDERS_EQ"),
                            to_small_caps(&cmd.to_ascii_uppercase()),
                            if current { "ON" } else { "OFF" }
                        ),
                    )
                    .parse_mode(ParseMode::Html)
                    .await?;
                }
                Some(Some(next)) => {
                    state
                        .db
                        .set_setting(0, cmd, if next { "true" } else { "false" });
                    if cmd == "autoend" {
                        // Immediate effect is process me; persisted setting
                        // restart par autoend_fn wiring se lagti hai.
                        state.voice.set_autoend(next);
                    }
                    let note = if cmd == "autoend" {
                        "\nON ho to VC me sirf assistant bache par stream band karke assistant leave kar dega."
                    } else {
                        "\nON ho to searched queries log group me bheji jati hain."
                    };
                    bot.send_message(
                        msg.chat.id,
                        format!(
                            "{} <b>{}</b>: <b>{}</b>{note}",
                            pe("SLIDERS_EQ"),
                            to_small_caps(&cmd.to_ascii_uppercase()),
                            if next { "ON" } else { "OFF" }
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
                                "{} Blacklisted chat <code>{cid}</code>.{}",
                                pe("CHECK_CIRCLE"),
                                if left { " Bot ne chat leave kar di." } else { "" }
                            ),
                        )
                        .parse_mode(ParseMode::Html)
                        .await?;
                    } else {
                        let _ = state.db.unblacklist_chat(cid).await;
                        bot.send_message(msg.chat.id, format!("{} Whitelisted chat <code>{cid}</code>.", pe("CHECK_CIRCLE")))
                            .parse_mode(ParseMode::Html)
                            .await?;
                    }
                }
                Err(_) => {
                    bot.send_message(msg.chat.id, format!("Usage: <code>/{cmd} &lt;chat_id&gt;</code>"))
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
                format_id_list("BLACKLISTED CHATS", ids, "No blacklisted chats."),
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
                format_id_list("AUTHORIZED CHATS", ids, "No authorized chats (private-bot mode list khaali hai)."),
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
                format_id_list("BLOCKED USERS", ids, "No blocked users."),
            )
            .parse_mode(ParseMode::Html)
            .await?;
            return Ok(true);
        }
        "sh" => {
            if args.trim().is_empty() {
                bot.send_message(msg.chat.id, "Usage: <code>/sh &lt;command&gt;</code>")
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
                Err(_) => "<code>⏱️ Command timed out after 30s.</code>".to_string(),
                Ok(out) => match out {
                Ok(o) => {
                    let combined = format!(
                        "{}{}",
                        String::from_utf8_lossy(&o.stdout),
                        String::from_utf8_lossy(&o.stderr)
                    );
                    let clipped: String = combined.chars().take(3500).collect();
                    format!("<pre>{}</pre>", escape_html(if clipped.is_empty() { "(no output)" } else { &clipped }))
                }
                    Err(e) => format!("<code>Error: {}</code>", escape_html(&e.to_string())),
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
            bot.send_message(msg.chat.id, format_id_list("GBANNED USERS", ids, "No gbanned users."))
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
                        Ok(()) => format!("{} {} <code>{target}</code>.", pe("CHECK_CIRCLE"), if cmd == "block" { "Blocked" } else { "Unblocked" }),
                        Err(e) => format!("🚫 Failed: {}", escape_html(&e.to_string())),
                    };
                    bot.send_message(msg.chat.id, text).parse_mode(ParseMode::Html).await?;
                }
                None => {
                    bot.send_message(msg.chat.id, format!("Usage: <code>/{cmd} &lt;user_id&gt;</code>"))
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
                Ok(()) => format!("{} Chat <code>{cid}</code> {}.", pe("CHECK_CIRCLE"), if cmd == "authorize" { "authorized" } else { "unauthorized" }),
                Err(e) => format!("🚫 Failed: {}", escape_html(&e.to_string())),
            };
            bot.send_message(msg.chat.id, text).parse_mode(ParseMode::Html).await?;
            return Ok(true);
        }
        "broadcast" | "gcast" => {
            do_broadcast(bot, msg, state, args).await?;
            return Ok(true);
        }
        "get_var" | "getvar" | "set_var" | "setvar" | "del_var" | "delvar" => {
            let mut parts = args.trim().splitn(2, char::is_whitespace);
            let name = parts.next().unwrap_or("").trim();
            let value = parts.next().unwrap_or("").trim();
            if !valid_var_name(name) {
                bot.send_message(
                    msg.chat.id,
                    format!("Usage: <code>/{cmd} &lt;VAR_NAME&gt;{}</code>", if cmd.starts_with("set") { " &lt;value&gt;" } else { "" }),
                )
                .parse_mode(ParseMode::Html)
                .await?;
                return Ok(true);
            }
            if is_secret_var_name(name) {
                bot.send_message(
                    msg.chat.id,
                    "🚫 Secret-type var (TOKEN/KEY/SECRET/PASSWORD/SESSION/URI/API_HASH jaisa naam) chat se na dikhaya jata hai, na set/delete hota hai. Hosting panel ke env vars me badlo.",
                )
                .await?;
                return Ok(true);
            }
            let upper = name.to_ascii_uppercase();
            let text = match cmd {
                "get_var" | "getvar" => match state.db.get_var(name) {
                    Some(v) => format!(
                        "{} <code>{}</code> = <code>{}</code>",
                        pe("CHECK_CIRCLE"),
                        escape_html(&upper),
                        escape_html(&v)
                    ),
                    None => format!(
                        "ℹ️ <code>{}</code> set nahi hai. (Sirf /set_var se set kiye gaye runtime vars dikhte hain; env/config vars security ke liye nahi dikhaye jate.)",
                        escape_html(&upper)
                    ),
                },
                "set_var" | "setvar" => {
                    if value.is_empty() {
                        format!("Usage: <code>/{cmd} &lt;VAR_NAME&gt; &lt;value&gt;</code>")
                    } else {
                        state.db.set_var(name, value);
                        format!(
                            "{} <code>{}</code> set kar diya (runtime var, DB me save). Note: env-based config isse nahi badalti.",
                            pe("CHECK_CIRCLE"),
                            escape_html(&upper)
                        )
                    }
                }
                _ => {
                    if state.db.del_var(name) {
                        format!("{} <code>{}</code> delete kar diya.", pe("CHECK_CIRCLE"), escape_html(&upper))
                    } else {
                        format!("ℹ️ <code>{}</code> set hi nahi tha.", escape_html(&upper))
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
                bot.send_message(
                    msg.chat.id,
                    "ℹ️ Log buffer abhi khaali hai (bot restart ke baad se koi log line capture nahi hui).",
                )
                .await?;
                return Ok(true);
            }
            let body = recent.join("\n");
            if body.chars().count() <= 3500 {
                bot.send_message(
                    msg.chat.id,
                    format!(
                        "{} <b>{}</b> (last {} lines)\n<pre>{}</pre>",
                        pe("CHECK_CIRCLE"),
                        to_small_caps("BOT LOGS"),
                        recent.len(),
                        escape_html(&body)
                    ),
                )
                .parse_mode(ParseMode::Html)
                .await?;
            } else {
                bot.send_document(
                    msg.chat.id,
                    InputFile::memory(body.into_bytes()).file_name("bot.log"),
                )
                .caption(format!("Bot logs — last {} lines", recent.len()))
                .await?;
            }
            return Ok(true);
        }
        "usage" => {
            let snap = crate::utils::sysinfo::collect_snapshot(state.started_at);
            let text = format!(
                "{} <b>USAGE</b>\nCPU: <code>{:.1}%</code> · RAM: <code>{:.1}%</code> · Disk: <code>{:.1}%</code>\nUptime: <code>{}</code> · Active VC: <code>{}</code>\nAssistants connected: <code>{}/{}</code>",
                pe("CPU_SERVER"), snap.cpu_percent, snap.ram_percent, snap.disk_percent,
                crate::utils::sysinfo::format_uptime(snap.uptime_secs),
                state.voice.active_count(),
                state.assistants.healthy_count(), state.assistants.total_count(),
            );
            bot.send_message(msg.chat.id, text).parse_mode(ParseMode::Html).await?;
            return Ok(true);
        }
        "gitpull" | "up" | "update" => {
            do_gitpull(bot, msg).await?;
            return Ok(true);
        }
        "restart" => {
            bot.send_message(msg.chat.id, "♻️ Restarting… (hosting/supervisor will bring the bot back)").await?;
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
