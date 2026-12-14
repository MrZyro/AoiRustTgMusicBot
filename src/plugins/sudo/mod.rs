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
        "addsudo" if is_owner => {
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
        "delsudo" if is_owner => {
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
                let _ = state.db.blacklist_chat(cid).await;
                bot.send_message(msg.chat.id, format!("{} Blacklisted chat <code>{cid}</code>.", pe("CHECK_CIRCLE")))
                    .parse_mode(ParseMode::Html)
                    .await?;
            }
            return Ok(true);
        }
        "whitelistchat" => {
            if let Ok(cid) = args.trim().parse::<i64>() {
                let _ = state.db.unblacklist_chat(cid).await;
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
            let list: Vec<u64> = state.db.gbanned_cache.iter().map(|e| *e.key()).collect();
            let body = if list.is_empty() {
                "No gbanned users.".to_string()
            } else {
                list.iter().map(|id| format!("• <code>{id}</code>")).collect::<Vec<_>>().join("\n")
            };
            bot.send_message(msg.chat.id, format!("{} <b>GBANNED</b>\n{body}", pe("CHECK_CIRCLE")))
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
            if args.trim().is_empty() {
                bot.send_message(msg.chat.id, "Usage: <code>/broadcast &lt;message&gt;</code>")
                    .parse_mode(ParseMode::Html).await?;
                return Ok(true);
            }
            let chats = state.db.served_chat_ids().await;
            let (mut sent, mut failed) = (0usize, 0usize);
            for cid in chats.iter().take(500) {
                match bot.send_message(ChatId(*cid), args.trim()).await {
                    Ok(_) => sent += 1,
                    Err(_) => failed += 1,
                }
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
            bot.send_message(msg.chat.id, format!("{} Broadcast done: <b>{sent}</b> sent, <b>{failed}</b> failed.", pe("CHECK_CIRCLE")))
                .parse_mode(ParseMode::Html).await?;
            return Ok(true);
        }
        "usage" | "logs" => {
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
        "restart" if is_owner => {
            bot.send_message(msg.chat.id, "♻️ Restarting… (hosting/supervisor will bring the bot back)").await?;
            tokio::spawn(async {
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                std::process::exit(0);
            });
            return Ok(true);
        }
        "autoend" | "update" => {
            bot.send_message(
                msg.chat.id,
                "ℹ️ Ye command is build me implemented nahi hai. Update ke liye naya code deploy/redeploy karo.",
            )
            .await?;
            return Ok(true);
        }
        _ => {}
    }
    Ok(false)
}
