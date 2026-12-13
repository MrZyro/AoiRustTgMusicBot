//! Owner & Sudo system: /addsudo, /delsudo, /sudolist, /gban, /ungban, /gbannedusers,
//! /block, /unblock, /blacklistchat, /whitelistchat, /broadcast, /maintenance, /autoend,
//! /logs, /usage, /restart, /update (Aoi Hosting API), and owner-restricted /sh.

use crate::core::AppState;
use crate::utils::premium_emoji::{escape_html, pe, to_small_caps};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use teloxide::prelude::*;
use teloxide::types::ParseMode;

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

    if !is_sudo {
        return Ok(false);
    }

    match cmd {
        "addsudo" if is_owner => {
            if let Ok(target) = args.trim().parse::<u64>() {
                let _ = state.db.add_sudo(target).await;
                bot.send_message(msg.chat.id, format!("{} Added <code>{target}</code> to sudoers.", pe("CHECK_CIRCLE")))
                    .parse_mode(ParseMode::Html)
                    .await?;
            }
            return Ok(true);
        }
        "delsudo" if is_owner => {
            if let Ok(target) = args.trim().parse::<u64>() {
                let _ = state.db.remove_sudo(target).await;
                bot.send_message(msg.chat.id, format!("{} Removed <code>{target}</code> from sudoers.", pe("CHECK_CIRCLE")))
                    .parse_mode(ParseMode::Html)
                    .await?;
            }
            return Ok(true);
        }
        "sudolist" => {
            let mut list = state.config.owner_ids.clone();
            list.extend(state.db.get_sudoers());
            list.sort_unstable();
            list.dedup();
            let body = list
                .iter()
                .map(|id| format!("• <code>{id}</code>"))
                .collect::<Vec<_>>()
                .join("\n");
            bot.send_message(
                msg.chat.id,
                format!("{} <b>{}</b>\n{body}", pe("CHECK_CIRCLE"), to_small_caps("SUDO USERS")),
            )
            .parse_mode(ParseMode::Html)
            .await?;
            return Ok(true);
        }
        "gban" => {
            if let Ok(target) = args.trim().parse::<u64>() {
                let _ = state.db.add_gban(target).await;
                bot.send_message(msg.chat.id, format!("{} Globally banned <code>{target}</code>.", pe("CHECK_CIRCLE")))
                    .parse_mode(ParseMode::Html)
                    .await?;
            }
            return Ok(true);
        }
        "ungban" => {
            if let Ok(target) = args.trim().parse::<u64>() {
                let _ = state.db.remove_gban(target).await;
                bot.send_message(msg.chat.id, format!("{} Removed global ban for <code>{target}</code>.", pe("CHECK_CIRCLE")))
                    .parse_mode(ParseMode::Html)
                    .await?;
            }
            return Ok(true);
        }
        "maintenance" => {
            let next = match args.trim().to_ascii_lowercase().as_str() {
                "enable" | "on" => true,
                "disable" | "off" => false,
                _ => !state.db.maintenance_mode.load(Ordering::Relaxed),
            };
            state.db.maintenance_mode.store(next, Ordering::Relaxed);
            bot.send_message(
                msg.chat.id,
                format!("{} Maintenance mode: <b>{}</b>", pe("SLIDERS_EQ"), if next { "ON" } else { "OFF" }),
            )
            .parse_mode(ParseMode::Html)
            .await?;
            return Ok(true);
        }
        "blacklistchat" => {
            if let Ok(cid) = args.trim().parse::<i64>() {
                state.db.blacklisted_chats_cache.insert(cid, ());
                bot.send_message(msg.chat.id, format!("{} Blacklisted chat <code>{cid}</code>.", pe("CHECK_CIRCLE")))
                    .parse_mode(ParseMode::Html)
                    .await?;
            }
            return Ok(true);
        }
        "whitelistchat" => {
            if let Ok(cid) = args.trim().parse::<i64>() {
                state.db.blacklisted_chats_cache.remove(&cid);
                bot.send_message(msg.chat.id, format!("{} Whitelisted chat <code>{cid}</code>.", pe("CHECK_CIRCLE")))
                    .parse_mode(ParseMode::Html)
                    .await?;
            }
            return Ok(true);
        }
        "sh" if is_owner => {
            if args.trim().is_empty() {
                bot.send_message(msg.chat.id, "Usage: <code>/sh &lt;command&gt;</code>")
                    .parse_mode(ParseMode::Html)
                    .await?;
                return Ok(true);
            }
            let out = tokio::process::Command::new("sh")
                .arg("-c")
                .arg(args)
                .output()
                .await;
            let text = match out {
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
            };
            bot.send_message(msg.chat.id, text)
                .parse_mode(ParseMode::Html)
                .await?;
            return Ok(true);
        }
        _ => {}
    }
    Ok(false)
}
