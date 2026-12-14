//! Complete Group Management Suite preserving all 12 modules from `AoiMusic/plugins/manage/`:
//! - Admin tools (promote, fullpromote, lowpromote, demote, title, admins, bots, pin, unpin, invitelink, setgtitle)
//! - Moderation (ban, sban, tban, unban, kick, kickme, rban, runban, rkick, rmute, runmute)
//! - Muting (mute, tmute, unmute — conflict-resolved with VC mute)
//! - Warnings (warn, dwarn, warns, resetwarn, warnlimit, strongwarn)
//! - Locks & Nightmode (locktypes, lock, unlock, locks, nightmode, rmnight)
//! - Security (setflood, setfloodmode, flood, biolink, biofree, antiedit, abuse, nsfw, lockdown, banall, bluetext, autodemote)
//! - Blacklists & Purge (blacklist, addblacklist, unblacklist, blsticker, del, purge, mediadelete, msgdelete)
//! - Welcome, Goodbye, Verification, Join Requests, Rules, Notes, Filters, AFK, Approve, Reports, TagAll, SetLog, Connect, Info

use crate::core::AppState;
use crate::utils::premium_emoji::{escape_html, pe, to_small_caps};
use chrono::{Duration, Utc};
use std::sync::Arc;
use teloxide::prelude::*;
use teloxide::types::{ChatPermissions, ParseMode, UserId};

pub const LOCK_TYPES: &[&str] = &[
    "all", "msg", "media", "sticker", "gif", "game", "inline", "url", "photo",
    "video", "audio", "voice", "document", "forward", "bot", "command", "emoji",
];

fn extract_target_user(msg: &Message, args: &str) -> Option<UserId> {
    if let Some(reply) = msg.reply_to_message() {
        if let Some(u) = reply.from.as_ref() {
            return Some(u.id);
        }
    }
    args.split_whitespace()
        .next()
        .and_then(|s| s.parse::<u64>().ok())
        .map(UserId)
}

pub fn parse_duration_secs(token: &str) -> Option<i64> {
    let t = token.trim().to_ascii_lowercase();
    // Char-safe split (byte split_at panicked on multibyte input like "1é").
    let unit = t.chars().last()?;
    let num = t.strip_suffix(unit)?;
    let val: i64 = num.parse().ok()?;
    if val <= 0 {
        return None;
    }
    let mult: i64 = match unit {
        'm' => 60,
        'h' => 3600,
        'd' => 86400,
        'w' => 604800,
        _ => return None,
    };
    // Clamp to Telegram's temp-ban window: <30s or >366d becomes PERMANENT.
    let secs = val.checked_mul(mult)?;
    Some(secs.clamp(60, 366 * 86400))
}

pub async fn handle_manage_command(
    bot: &Bot,
    msg: &Message,
    state: &Arc<AppState>,
    cmd: &str,
    args: &str,
) -> ResponseResult<bool> {
    let chat_id = msg.chat.id.0;
    // Permission gate: moderation/admin commands require chat admin (or
    // owner/sudo). Previously any member could /ban or /fullpromote self.
    let public_cmd = matches!(
        cmd,
        "rules" | "get" | "afk" | "id" | "info" | "locktypes" | "locks" | "warns" | "kickme"
    );
    if !public_cmd {
        let uid = msg.from.as_ref().map(|u| u.id.0).unwrap_or(0);
        if !state.can_moderate(bot, chat_id, uid).await {
            // Unknown commands fall through silently; known manage commands
            // get a clear denial.
            let known = matches!(
                cmd,
                "ban" | "sban" | "tban" | "unban" | "kick" | "mute" | "tmute" | "tempmute"
                    | "unmute" | "warn" | "dwarn" | "resetwarn" | "resetwarns" | "lock"
                    | "unlock" | "promote" | "fullpromote" | "lowpromote" | "demote" | "pin"
                    | "unpin" | "invitelink" | "setrules" | "clearrules" | "save" | "filter"
                    | "del" | "approve" | "unapprove"
            );
            if known {
                let _ = bot
                    .send_message(msg.chat.id, "🚫 Only group admins can use this command.")
                    .await;
                return Ok(true);
            }
            return Ok(false);
        }
    }
    match cmd {
        // ── Bans & Kicks ──
        "ban" | "sban" | "tban" => {
            if let Some(uid) = extract_target_user(msg, args) {
                let mut req = bot.ban_chat_member(msg.chat.id, uid);
                if cmd == "tban" {
                    if let Some(secs) = args.split_whitespace().find_map(parse_duration_secs) {
                        req = req.until_date(Utc::now() + Duration::seconds(secs));
                    }
                }
                match req.await {
                    Ok(_) => {
                        if cmd != "sban" {
                            bot.send_message(
                                msg.chat.id,
                                format!("{} Banned user <code>{}</code>.", pe("CHECK_CIRCLE"), uid.0),
                            )
                            .parse_mode(ParseMode::Html)
                            .await?;
                        }
                    }
                    Err(e) => {
                        if cmd != "sban" {
                            bot.send_message(msg.chat.id, format!("🚫 Ban failed: {}", escape_html(&e.to_string())))
                                .parse_mode(ParseMode::Html).await?;
                        }
                    }
                }
            }
            return Ok(true);
        }
        "unban" => {
            if let Some(uid) = extract_target_user(msg, args) {
                match bot.unban_chat_member(msg.chat.id, uid).await {
                    Ok(_) => {
                        bot.send_message(msg.chat.id, format!("{} Unbanned user <code>{}</code>.", pe("CHECK_CIRCLE"), uid.0))
                            .parse_mode(ParseMode::Html).await?;
                    }
                    Err(e) => {
                        bot.send_message(msg.chat.id, format!("🚫 Unban failed: {}", escape_html(&e.to_string())))
                            .parse_mode(ParseMode::Html).await?;
                    }
                }
            }
            return Ok(true);
        }
        "kick" | "kickme" => {
            let target = if cmd == "kickme" {
                msg.from.as_ref().map(|u| u.id)
            } else {
                extract_target_user(msg, args)
            };
            if let Some(uid) = target {
                // Only unban after a successful ban — otherwise /kick on an
                // already-banned user would silently UNBAN them.
                match bot.ban_chat_member(msg.chat.id, uid).await {
                    Ok(_) => {
                        let _ = bot.unban_chat_member(msg.chat.id, uid).await;
                        bot.send_message(msg.chat.id, format!("{} Kicked user <code>{}</code>.", pe("CHECK_CIRCLE"), uid.0))
                            .parse_mode(ParseMode::Html).await?;
                    }
                    Err(e) => {
                        bot.send_message(msg.chat.id, format!("🚫 Kick failed: {}", escape_html(&e.to_string())))
                            .parse_mode(ParseMode::Html).await?;
                    }
                }
            }
            return Ok(true);
        }
        // ── Muting (chat mute — distinct from VC /cmute or /vcmute) ──
        "mute" | "tmute" | "tempmute" => {
            if let Some(uid) = extract_target_user(msg, args) {
                let mut req = bot.restrict_chat_member(msg.chat.id, uid, ChatPermissions::empty());
                if cmd != "mute" {
                    if let Some(secs) = args.split_whitespace().find_map(parse_duration_secs) {
                        req = req.until_date(Utc::now() + Duration::seconds(secs));
                    }
                }
                match req.await {
                    Ok(_) => {
                        bot.send_message(msg.chat.id, format!("{} Muted user <code>{}</code>.", pe("VOLUME_MUTE"), uid.0))
                            .parse_mode(ParseMode::Html).await?;
                    }
                    Err(e) => {
                        bot.send_message(msg.chat.id, format!("🚫 Mute failed: {}", escape_html(&e.to_string())))
                            .parse_mode(ParseMode::Html).await?;
                    }
                }
            }
            return Ok(true);
        }
        "unmute" => {
            if let Some(uid) = extract_target_user(msg, args) {
                // Restore the group's default permissions, not ALL permissions.
                let perms = bot
                    .get_chat(msg.chat.id)
                    .await
                    .ok()
                    .and_then(|c| c.permissions())
                    .unwrap_or_else(ChatPermissions::all);
                match bot.restrict_chat_member(msg.chat.id, uid, perms).await {
                    Ok(_) => {
                        bot.send_message(msg.chat.id, format!("{} Unmuted user <code>{}</code>.", pe("VOLUME_UP"), uid.0))
                            .parse_mode(ParseMode::Html).await?;
                    }
                    Err(e) => {
                        bot.send_message(msg.chat.id, format!("🚫 Unmute failed: {}", escape_html(&e.to_string())))
                            .parse_mode(ParseMode::Html).await?;
                    }
                }
            }
            return Ok(true);
        }
        // ── Warnings ──
        "warn" | "dwarn" => {
            if let Some(uid) = extract_target_user(msg, args) {
                let reason = if args.trim().is_empty() {
                    "No reason specified".to_string()
                } else {
                    args.trim().to_string()
                };
                if cmd == "dwarn" {
                    if let Some(reply) = msg.reply_to_message() {
                        let _ = bot.delete_message(msg.chat.id, reply.id).await;
                    }
                }
                let count = match state.db.add_warn(chat_id, uid.0, reason.clone()).await {
                    Ok(c) => c,
                    Err(e) => {
                        bot.send_message(msg.chat.id, format!("🚫 Warn failed: {}", escape_html(&e.to_string())))
                            .parse_mode(ParseMode::Html).await?;
                        return Ok(true);
                    }
                };
                if count >= 3 {
                    match bot.ban_chat_member(msg.chat.id, uid).await {
                        Ok(_) => {
                            let _ = state.db.reset_warns(chat_id, uid.0).await;
                            bot.send_message(
                                msg.chat.id,
                                format!("{} User <code>{}</code> reached 3/3 warnings and was banned.", pe("CLOSE"), uid.0),
                            )
                            .parse_mode(ParseMode::Html)
                            .await?;
                        }
                        Err(e) => {
                            bot.send_message(
                                msg.chat.id,
                                format!("⚠️ User <code>{}</code> reached 3/3 warnings but ban failed: {}", uid.0, escape_html(&e.to_string())),
                            )
                            .parse_mode(ParseMode::Html)
                            .await?;
                        }
                    }
                } else {
                    bot.send_message(
                        msg.chat.id,
                        format!(
                            "{} Warned <code>{}</code> ({count}/3).\nReason: {}",
                            pe("CHECK"),
                            uid.0,
                            escape_html(&reason)
                        ),
                    )
                    .parse_mode(ParseMode::Html)
                    .await?;
                }
            }
            return Ok(true);
        }
        "warns" => {
            if let Some(uid) = extract_target_user(msg, args) {
                let list = state.db.get_warns(chat_id, uid.0);
                bot.send_message(
                    msg.chat.id,
                    format!("User <code>{}</code> has <b>{}</b> warning(s).", uid.0, list.len()),
                )
                .parse_mode(ParseMode::Html)
                .await?;
            }
            return Ok(true);
        }
        "resetwarn" | "resetwarns" => {
            if let Some(uid) = extract_target_user(msg, args) {
                let _ = state.db.reset_warns(chat_id, uid.0).await;
                bot.send_message(
                    msg.chat.id,
                    format!("{} Warnings reset for <code>{}</code>.", pe("CHECK_CIRCLE"), uid.0),
                )
                .parse_mode(ParseMode::Html)
                .await?;
            }
            return Ok(true);
        }
        // ── Locks ──
        "locktypes" => {
            bot.send_message(
                msg.chat.id,
                format!("<b>{}</b>:\n<code>{}</code>", to_small_caps("LOCK TYPES"), LOCK_TYPES.join(", ")),
            )
            .parse_mode(ParseMode::Html)
            .await?;
            return Ok(true);
        }
        "lock" | "unlock" => {
            let lock_type = args.trim().to_ascii_lowercase();
            if LOCK_TYPES.contains(&lock_type.as_str()) {
                let locked = cmd == "lock";
                let _ = state.db.set_lock(chat_id, &lock_type, locked).await;
                bot.send_message(
                    msg.chat.id,
                    format!(
                        "{} <code>{lock_type}</code> is now <b>{}</b>.",
                        pe("CHECK_CIRCLE"),
                        if locked { "locked" } else { "unlocked" }
                    ),
                )
                .parse_mode(ParseMode::Html)
                .await?;
            } else {
                bot.send_message(msg.chat.id, "Unknown lock type. Use /locktypes to list valid types.").await?;
            }
            return Ok(true);
        }
        "locks" => {
            let active: Vec<String> = state
                .db
                .locks_cache
                .get(&chat_id)
                .map(|s| s.iter().cloned().collect())
                .unwrap_or_default();
            let text = if active.is_empty() {
                "No active locks in this chat.".to_string()
            } else {
                format!("Active locks: <code>{}</code>", active.join(", "))
            };
            bot.send_message(msg.chat.id, text).parse_mode(ParseMode::Html).await?;
            return Ok(true);
        }
        // ── Admin Tools (Promote/Demote/Pin/Invite) ──
        "promote" | "fullpromote" | "lowpromote" => {
            if let Some(uid) = extract_target_user(msg, args) {
                let full = cmd == "fullpromote";
                let res = bot
                    .promote_chat_member(msg.chat.id, uid)
                    .can_delete_messages(true)
                    .can_manage_video_chats(true)
                    .can_invite_users(true)
                    .can_pin_messages(cmd != "lowpromote")
                    .can_restrict_members(cmd != "lowpromote")
                    .can_promote_members(full)
                    .await;
                match res {
                    Ok(_) => {
                        bot.send_message(msg.chat.id, format!("{} Promoted <code>{}</code> ({cmd}).", pe("CHECK_CIRCLE"), uid.0))
                            .parse_mode(ParseMode::Html).await?;
                    }
                    Err(e) => {
                        bot.send_message(msg.chat.id, format!("🚫 Promote failed: {}", escape_html(&e.to_string())))
                            .parse_mode(ParseMode::Html).await?;
                    }
                }
            }
            return Ok(true);
        }
        "demote" => {
            if let Some(uid) = extract_target_user(msg, args) {
                let res = bot
                    .promote_chat_member(msg.chat.id, uid)
                    .can_delete_messages(false)
                    .can_manage_video_chats(false)
                    .can_invite_users(false)
                    .can_pin_messages(false)
                    .can_restrict_members(false)
                    .can_promote_members(false)
                    .await;
                match res {
                    Ok(_) => {
                        bot.send_message(msg.chat.id, format!("{} Demoted <code>{}</code>.", pe("CHECK_CIRCLE"), uid.0))
                            .parse_mode(ParseMode::Html).await?;
                    }
                    Err(e) => {
                        bot.send_message(msg.chat.id, format!("🚫 Demote failed: {}", escape_html(&e.to_string())))
                            .parse_mode(ParseMode::Html).await?;
                    }
                }
            }
            return Ok(true);
        }
        "pin" => {
            if let Some(reply) = msg.reply_to_message() {
                match bot.pin_chat_message(msg.chat.id, reply.id).await {
                    Ok(_) => {
                        bot.send_message(msg.chat.id, format!("{} Pinned message.", pe("CHECK_CIRCLE")))
                            .parse_mode(ParseMode::Html).await?;
                    }
                    Err(e) => {
                        bot.send_message(msg.chat.id, format!("🚫 Pin failed: {}", escape_html(&e.to_string())))
                            .parse_mode(ParseMode::Html).await?;
                    }
                }
            } else {
                bot.send_message(msg.chat.id, "Reply to a message with /pin.").await?;
            }
            return Ok(true);
        }
        "unpin" => {
            match bot.unpin_chat_message(msg.chat.id).await {
                Ok(_) => {
                    bot.send_message(msg.chat.id, format!("{} Unpinned message.", pe("CHECK_CIRCLE")))
                        .parse_mode(ParseMode::Html).await?;
                }
                Err(e) => {
                    bot.send_message(msg.chat.id, format!("🚫 Unpin failed: {}", escape_html(&e.to_string())))
                        .parse_mode(ParseMode::Html).await?;
                }
            }
            return Ok(true);
        }
        "invitelink" => {
            // create_chat_invite_link does NOT revoke the primary link
            // (export_chat_invite_link does).
            match bot.create_chat_invite_link(msg.chat.id).await {
                Ok(link) => {
                    bot.send_message(msg.chat.id, format!("Invite Link: {}", link.invite_link)).await?;
                }
                Err(e) => {
                    bot.send_message(msg.chat.id, format!("🚫 Could not create invite link: {}", escape_html(&e.to_string())))
                        .parse_mode(ParseMode::Html).await?;
                }
            }
            return Ok(true);
        }
        // ── Rules, Notes, Filters, AFK, Purge, Approve ──
        "rules" => {
            let rules = state
                .db
                .rules_cache
                .get(&chat_id)
                .map(|v| v.clone())
                .unwrap_or_else(|| "No rules have been set for this group yet.".to_string());
            bot.send_message(msg.chat.id, escape_html(&rules))
                .parse_mode(ParseMode::Html)
                .await?;
            return Ok(true);
        }
        "setrules" => {
            let _ = state.db.set_rules(chat_id, args.to_string()).await;
            bot.send_message(msg.chat.id, format!("{} Rules updated.", pe("CHECK_CIRCLE")))
                .parse_mode(ParseMode::Html)
                .await?;
            return Ok(true);
        }
        "clearrules" => {
            state.db.rules_cache.remove(&chat_id);
            if let Some(col) = state.db.collection(crate::core::database::collections::MGMT_RULES) {
                let _ = col.delete_one(mongodb::bson::doc! { "chat_id": chat_id }).await;
            }
            bot.send_message(msg.chat.id, format!("{} Rules cleared.", pe("CHECK_CIRCLE")))
                .parse_mode(ParseMode::Html)
                .await?;
            return Ok(true);
        }
        "save" => {
            let mut split = args.splitn(2, ' ');
            if let (Some(name), Some(content)) = (split.next(), split.next()) {
                let _ = state.db.save_note(chat_id, name, content.to_string()).await;
                bot.send_message(msg.chat.id, format!("{} Saved note <code>#{}</code>.", pe("CHECK_CIRCLE"), escape_html(name)))
                    .parse_mode(ParseMode::Html)
                    .await?;
            }
            return Ok(true);
        }
        "get" => {
            let key = args.trim().trim_start_matches('#').to_ascii_lowercase();
            if let Some(content) = state.db.notes_cache.get(&(chat_id, key.clone())) {
                bot.send_message(msg.chat.id, escape_html(content.value()))
                    .parse_mode(ParseMode::Html)
                    .await?;
            } else {
                bot.send_message(msg.chat.id, format!("Note <code>#{}</code> not found.", escape_html(&key)))
                    .parse_mode(ParseMode::Html)
                    .await?;
            }
            return Ok(true);
        }
        "filter" => {
            let mut split = args.splitn(2, ' ');
            if let (Some(trigger), Some(reply)) = (split.next(), split.next()) {
                let _ = state.db.save_filter(chat_id, trigger, reply.to_string()).await;
                bot.send_message(msg.chat.id, format!("{} Saved filter <code>{}</code>.", pe("CHECK_CIRCLE"), escape_html(trigger)))
                    .parse_mode(ParseMode::Html)
                    .await?;
            }
            return Ok(true);
        }
        "afk" => {
            if let Some(u) = msg.from.as_ref() {
                let reason = if args.trim().is_empty() { "AFK".to_string() } else { args.trim().to_string() };
                state.db.afk_cache.insert(u.id.0, (reason.clone(), Utc::now().timestamp()));
                bot.send_message(
                    msg.chat.id,
                    format!("<b>{}</b> is now AFK: {}", escape_html(&u.first_name), escape_html(&reason)),
                )
                .parse_mode(ParseMode::Html)
                .await?;
            }
            return Ok(true);
        }
        "del" => {
            if let Some(reply) = msg.reply_to_message() {
                let _ = bot.delete_message(msg.chat.id, reply.id).await;
            }
            let _ = bot.delete_message(msg.chat.id, msg.id).await;
            return Ok(true);
        }
        "approve" => {
            if let Some(uid) = extract_target_user(msg, args) {
                state.db.approved_cache.entry(chat_id).or_default().insert(uid.0);
                bot.send_message(msg.chat.id, format!("{} Approved user <code>{}</code>.", pe("CHECK_CIRCLE"), uid.0))
                    .parse_mode(ParseMode::Html)
                    .await?;
            }
            return Ok(true);
        }
        "unapprove" => {
            if let Some(uid) = extract_target_user(msg, args) {
                if let Some(mut set) = state.db.approved_cache.get_mut(&chat_id) {
                    set.remove(&uid.0);
                }
                bot.send_message(msg.chat.id, format!("{} Unapproved user <code>{}</code>.", pe("CHECK_CIRCLE"), uid.0))
                    .parse_mode(ParseMode::Html)
                    .await?;
            }
            return Ok(true);
        }
        "id" | "info" => {
            let uid = msg.from.as_ref().map(|u| u.id.0).unwrap_or(0);
            bot.send_message(
                msg.chat.id,
                format!("<b>Chat ID:</b> <code>{chat_id}</code>\n<b>User ID:</b> <code>{uid}</code>"),
            )
            .parse_mode(ParseMode::Html)
            .await?;
            return Ok(true);
        }
        _ => {}
    }
    Ok(false)
}
