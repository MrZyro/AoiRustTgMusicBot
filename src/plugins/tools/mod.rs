//! Bot UI & Tools plugins — 1:1 port of `AoiMusic/plugins/bot/{start,help,settings}.py`
//! and `AoiMusic/plugins/tools/{ping,languages,queue,stats}.py`.

use crate::core::database::collections;
use crate::core::AppState;
use crate::utils::inline;
use crate::utils::premium_emoji::{escape_html, pe, to_small_caps};
use crate::utils::rich_msg::{rich_rejected, rich_section, rich_table, format_lang, pbtn, pbtn_url, rich_md, BtnStyle, RichBtn, RichKeyboard};
use crate::utils::sysinfo::{collect_snapshot, format_uptime};
use std::sync::Arc;
use tracing::warn;
use teloxide::prelude::*;
use teloxide::types::{ChatKind, InputFile};

/// Localized string lookup (falls back to English, then the key itself).
fn t(state: &AppState, lang: &str, key: &str) -> String {
    state.i18n.get(lang, key)
}

/// Localized template with `{0}`, `{1}`, ... placeholders filled.
fn tf(state: &AppState, lang: &str, key: &str, args: &[&str]) -> String {
    format_lang(&state.i18n.get(lang, key), args)
}

/// Send photo (cached file_id -> URL -> download+upload) or fall back to
/// a text message with the same caption/keyboard. Failures are logged.
async fn send_photo_or_text(
    state: &AppState,
    chat_id: i64,
    photo_url: &str,
    caption: &str,
    kb: Option<&RichKeyboard>,
    reply_to: Option<i32>,
) {
    let mut html = rich_section(caption);
    if photo_url.starts_with("https://") {
        html.insert_str(0, &format!(r#"<img src="{}"/>"#, escape_html(photo_url)));
    }
    match state.tg_rich.send_rich_message(chat_id, &html, kb, reply_to).await {
        Ok(_) => return,
        Err(e) if rich_rejected(&e) => tracing::debug!("Rich panel unavailable: {e}"),
        Err(e) => {
            warn!("Could not send panel in {chat_id}: {e}");
            return;
        }
    }
    if let Err(e) = state
        .tg_rich
        .send_photo_cached(chat_id, photo_url, caption, kb, reply_to)
        .await
    {
        warn!("photo send failed chat={chat_id}, falling back to text: {e}");
        let _ = state
            .tg_rich
            .send_message(chat_id, caption, kb, reply_to, true)
            .await;
    }
}

const HELP_COLS: usize = 3;
const HELP_ROWS_PER_PAGE: usize = 4;

/// 9 Music help categories (exact order from `strings/helpers/en.yml`).
const MUSIC_HELPER_KEYS: &[&str] = &[
    "Auth", "Admin", "Active", "Play", "G-cast", "Bot", "P-List", "B-list", "Dev",
];

/// 12 Group Management modules (names are callback ids; help texts
/// are localized via `help_mgmt_*` keys).
const MANAGEMENT_MODULE_NAMES: &[&str] = &[
    "Admins", "AFK", "Bans", "Blacklists", "Group Tools", "Locks", "Muting", "Notes & Filters", "Purge", "Security", "Warns", "Welcome",
];

fn management_modules(state: &AppState, lang: &str) -> Vec<(&'static str, String)> {
    vec![
        ("Admins", format!("{} {}", pe("SHIELD_ADMIN"), t(state, lang, "help_mgmt_admins"))),
        ("AFK", format!("{} {}", pe("CLOCK_DURATION"), t(state, lang, "help_mgmt_afk"))),
        ("Bans", format!("{} {}", pe("BAN_BLOCK"), t(state, lang, "help_mgmt_bans"))),
        ("Blacklists", format!("{} {}", pe("BAN_BLOCK"), t(state, lang, "help_mgmt_blacklists"))),
        ("Group Tools", format!("{} {}", pe("SETTINGS"), t(state, lang, "help_mgmt_group_tools"))),
        ("Locks", format!("{} {}", pe("LOCK"), t(state, lang, "help_mgmt_locks"))),
        ("Muting", format!("{} {}", pe("VOLUME_MUTE"), t(state, lang, "help_mgmt_muting"))),
        ("Notes & Filters", format!("{} {}", pe("DOCUMENT_RULES"), t(state, lang, "help_mgmt_notes_filters"))),
        ("Purge", format!("{} {}", pe("TRASH_DELETE"), t(state, lang, "help_mgmt_purge"))),
        ("Security", format!("{} {}", pe("SHIELD_CHECK"), t(state, lang, "help_mgmt_security"))),
        ("Warns", format!("{} {}", pe("WARNING"), t(state, lang, "help_mgmt_warns"))),
        ("Welcome", format!("{} {}", pe("USERS_GROUP"), t(state, lang, "help_mgmt_welcome"))),
    ]
}

fn short_help_label(state: &AppState, lang: &str, raw: &str) -> String {
    let lower = raw.to_ascii_lowercase();
    let short: &str = match lower.as_str() {
        "notes & filters" => "notes",
        "group tools" => "tools",
        "blacklists" => "blist",
        "security" => "secure",
        "muting" => "mute",
        other => other,
    };
    let key = format!("help_cat_{}", short.replace('-', "_"));
    let label = t(state, lang, &key);
    // Until translations land the key itself comes back; show small caps.
    if label == key {
        to_small_caps(short)
    } else {
        label
    }
}

fn help_emoji_key(label: &str) -> &'static str {
    match label.to_ascii_lowercase().as_str() {
        "admin" => "HEADPHONES",
        "auth" => "KEY_ACCESS",
        "active" => "BROADCAST_LIVE",
        "play" => "PLAY",
        "g-cast" => "MEGAPHONE",
        "bot" => "BOT",
        "p-list" => "QUEUE_LIST",
        "b-list" => "BAN_BLOCK",
        "dev" => "TERMINAL_DEV",
        "admins" => "SHIELD_ADMIN",
        "bans" => "BAN_BLOCK",
        "muting" => "VOLUME_MUTE",
        "warns" => "WARNING",
        "locks" => "LOCK",
        "purge" => "TRASH_DELETE",
        "blacklists" => "BAN_BLOCK",
        "security" => "SHIELD_CHECK",
        "welcome" => "USERS_GROUP",
        "notes & filters" => "DOCUMENT_RULES",
        "group tools" => "SETTINGS",
        "afk" => "CLOCK_DURATION",
        _ => "MUSIC_NOTE",
    }
}

/// Build the exact 3×4 paginated Help keyboard matching `AoiMusic/plugins/bot/help.py:paginate_modules`.
pub fn paginate_help_keyboard(state: &AppState, lang: &str, page_n: usize, close: bool) -> RichKeyboard {
    let mut cells: Vec<RichBtn> = Vec::new();
    let close_int = if close { 1 } else { 0 };

    for &key in MUSIC_HELPER_KEYS {
        let safe_key = key.replace(',', "%44");
        cells.push(pbtn(
            short_help_label(state, lang, key),
            format!("help_helper({safe_key},{page_n},{close_int})"),
            Some(BtnStyle::Primary),
            Some(help_emoji_key(key)),
        ));
    }
    for mod_name in MANAGEMENT_MODULE_NAMES {
        cells.push(pbtn(
            short_help_label(state, lang, mod_name),
            format!("help_module({},{page_n},{close_int})", mod_name.to_ascii_lowercase()),
            Some(BtnStyle::Primary),
            Some(help_emoji_key(mod_name)),
        ));
    }

    let all_rows: Vec<Vec<RichBtn>> = cells.chunks(HELP_COLS).map(|c| c.to_vec()).collect();
    let max_pages = all_rows.len().div_ceil(HELP_ROWS_PER_PAGE);
    let page = page_n.min(max_pages.saturating_sub(1));

    let start = page * HELP_ROWS_PER_PAGE;
    let end = (start + HELP_ROWS_PER_PAGE).min(all_rows.len());
    let mut page_rows = all_rows[start..end].to_vec();

    let mut nav: Vec<RichBtn> = Vec::new();
    if page > 0 {
        nav.push(pbtn(
            t(state, lang, "help_prev_btn"),
            format!("help_prev({},{close_int})", page - 1),
            Some(BtnStyle::Primary),
            Some("LEFT_CHEVRON"),
        ));
    }
    nav.push(pbtn(
        if close {
            t(state, lang, "CLOSE_BUTTON")
        } else {
            t(state, lang, "BACK_BUTTON")
        },
        if close { "close" } else { "settingsback_helper" },
        Some(if close { BtnStyle::Danger } else { BtnStyle::Primary }),
        Some(if close { "CLOSE" } else { "BACK_ARROW" }),
    ));
    if page + 1 < max_pages {
        nav.push(pbtn(
            t(state, lang, "help_next_btn"),
            format!("help_next({},{close_int})", page + 1),
            Some(BtnStyle::Primary),
            Some("RIGHT_CHEVRON"),
        ));
    }
    page_rows.push(nav);
    page_rows
}

/// Format a Music helper text from `strings/helpers/<lang>.yml` using `strings/cmds/<lang>.yml`.
fn format_music_helper(state: &AppState, lang: &str, helper_key: &str) -> String {
    let raw = state
        .i18n
        .helpers
        .get(lang)
        .and_then(|m| m.get(helper_key))
        .or_else(|| state.i18n.helpers.get("en").and_then(|m| m.get(helper_key)))
        .cloned()
        .unwrap_or_default();
    if raw.is_empty() {
        return format!("{} <b>{}</b>", pe("INFO"), escape_html(helper_key));
    }
    let cmds = state
        .i18n
        .cmds
        .get(lang)
        .or_else(|| state.i18n.cmds.get("en"));
    let cmd = |k: &str| -> String {
        cmds.and_then(|m| m.get(k))
            .map(|list| list.iter().map(|c| format!("/{c}")).collect::<Vec<_>>().join(" "))
            .unwrap_or_else(|| format!("/{}", k.to_ascii_lowercase()))
    };

    let formatted = match helper_key {
        "Auth" => format_lang(
            &raw,
            &[&cmd("AUTH_COMMAND"), &cmd("UNAUTH_COMMAND"), &cmd("AUTHUSERS_COMMAND")],
        ),
        "Admin" => format_lang(
            &raw,
            &[
                &cmd("PAUSE_COMMAND"),
                &cmd("RESUME_COMMAND"),
                &cmd("MUTE_COMMAND"),
                &cmd("UNMUTE_COMMAND"),
                &cmd("SKIP_COMMAND"),
                &cmd("STOP_COMMAND"),
                &cmd("SHUFFLE_COMMAND"),
                &cmd("SEEK_COMMAND"),
                &cmd("SEEK_BACK_COMMAND"),
                &cmd("REBOOT_COMMAND"),
                &cmd("LOOP_COMMAND"),
            ],
        ),
        "Active" => format_lang(
            &raw,
            &[
                &cmd("ACTIVEVC_COMMAND"),
                &cmd("ACTIVEVIDEO_COMMAND"),
                &cmd("AC_COMMAND"),
                &cmd("STATS_COMMAND"),
            ],
        ),
        // Built directly: helpers/en.yml maps {1} (playmode) to the
        // force-play description, which is wrong.
        "Play" => tf(
            state,
            lang,
            "help_play_body",
            &[
                &cmd("PLAY_COMMAND"),
                &cmd("PLAYMODE_COMMAND"),
                &cmd("CHANNELPLAY_COMMAND"),
                &cmd("STREAM_COMMAND"),
            ],
        ),
        "G-cast" => format_lang(&raw, &[&cmd("BROADCAST_COMMAND")]),
        "Bot" => format_lang(
            &raw,
            &[
                &cmd("GSTATS_COMMAND"),
                &cmd("SUDOUSERS_COMMAND"),
                &cmd("LYRICS_COMMAND"),
                &cmd("SONG_COMMAND"),
                &cmd("QUEUE_COMMAND"),
                &cmd("AUTHORIZE_COMMAND"),
                &cmd("UNAUTHORIZE_COMMAND"),
                &cmd("AUTHORIZED_COMMAND"),
            ],
        ),
        // Audio/video lines get their own alias (helpers repeat one list).
        "P-List" => tf(
            state,
            lang,
            "help_plist_body",
            &[&cmd("PLAYLIST_COMMAND"), &cmd("DELETE_PLAYLIST_COMMAND")],
        ),
        "B-list" => format_lang(
            &raw,
            &[
                &cmd("BLACKLISTCHAT_COMMAND"),
                &cmd("WHITELISTCHAT_COMMAND"),
                &cmd("BLACKLISTEDCHAT_COMMAND"),
                &cmd("BLOCK_COMMAND"),
                &cmd("UNBLOCK_COMMAND"),
                &cmd("BLOCKED_COMMAND"),
                &cmd("GBAN_COMMAND"),
                &cmd("UNGBAN_COMMAND"),
                &cmd("GBANNED_COMMAND"),
            ],
        ),
        "Dev" => format_lang(
            &raw,
            &[
                &cmd("ADDSUDO_COMMAND"),
                &cmd("DELSUDO_COMMAND"),
                &cmd("SUDOUSERS_COMMAND"),
                &cmd("USAGE_COMMAND"),
                &cmd("GETVAR_COMMAND"),
                &cmd("DELVAR_COMMAND"),
                &cmd("SETVAR_COMMAND"),
                &cmd("RESTART_COMMAND"),
                &cmd("UPDATE_COMMAND"),
                &cmd("SPEEDTEST_COMMAND"),
                &cmd("MAINTENANCE_COMMAND"),
                &cmd("LOGGER_COMMAND"),
                &cmd("GETLOG_COMMAND"),
                &cmd("AUTOEND_COMMAND"),
            ],
        ),
        _ => raw,
    };
    // Commands that work but had no help mention, in their right category.
    let extra = match helper_key {
        "Admin" => t(state, lang, "help_extra_admin"),
        "Bot" => t(state, lang, "help_extra_bot"),
        "Dev" => t(state, lang, "help_extra_dev"),
        _ => String::new(),
    };
    rich_md(&format!("{formatted}{extra}"))
}

fn help_header_text(state: &AppState, lang: &str) -> String {
    let tpl = state.i18n.get(lang, "help_1");
    rich_md(&format_lang(&tpl, &[&state.config.support_group]))
}

fn settings_caption(state: &AppState, lang: &str, chat_title: &str, chat_id: i64) -> String {
    let tpl = state.i18n.get(lang, "setting_1");
    rich_md(&format_lang(&tpl, &[&escape_html(chat_title), &chat_id.to_string()]))
}

async fn render_queue(
    state: &AppState,
    lang: &str,
    chat_id: i64,
    msg_id: i32,
    cplay: &str,
    tracks: &[crate::core::music::QueuedTrack],
) {
    let mut lines = vec![tf(
        state,
        lang,
        "queued_tracks_title",
        &[&pe("QUEUE_LIST"), &tracks.len().to_string()],
    )];
    let mut kb: RichKeyboard = Vec::new();
    for (idx, t) in tracks.iter().take(15).enumerate() {
        let marker = if idx == 0 { "▶️" } else { "•" };
        lines.push(format!(
            "{marker} <b>{}.</b> {} <code>[{}]</code> — {}",
            idx + 1,
            escape_html(&t.title),
            escape_html(&t.duration_label),
            escape_html(&t.requested_by)
        ));
        if idx > 0 && idx <= 5 {
            kb.push(vec![pbtn(
                tf(state, lang, "remove_btn", &[&(idx + 1).to_string()]),
                format!("qdel {idx}|{cplay}"),
                Some(BtnStyle::Danger),
                Some("TRASH_DELETE"),
            )]);
        }
    }
    kb.extend(inline::queue_back_markup(&state.i18n, lang, cplay));
    let mut html = format!("<h2>{}</h2>", lines[0].trim());
    html.push_str(&rich_table(
        ["#", &t(state, lang, "panel_title_label"), &t(state, lang, "panel_np_duration"),
         &t(state, lang, "panel_np_played_by")],
        tracks.iter().take(15).enumerate().map(|(i, track)| [
            if i == 0 { "▶".into() } else { (i + 1).to_string() },
            track.title.clone(), track.duration_label.clone(), track.requested_by.clone(),
        ]),
    ));
    if tracks.len() > 15 {
        let more = tf(state, lang, "playlist_more", &[&(tracks.len() - 15).to_string()]);
        html.push_str(&format!("<footer>{more}</footer>"));
        lines.push(more);
    }
    // Keep timer edits from overwriting the queue until the user returns.
    if let Some(mut panel) = state.panels.active.get_mut(&chat_id) {
        if panel.message_id == msg_id {
            panel.queue_open = true;
        }
    }
    if state.tg_rich.edit_card(chat_id, msg_id, &html, &lines.join("\n"), Some(&kb)).await.is_err() {
        if let Some(mut panel) = state.panels.active.get_mut(&chat_id) {
            if panel.message_id == msg_id {
                panel.queue_open = false;
            }
        }
    }
}

fn playing_now_html(
    state: &AppState, lang: &str, track: &crate::core::music::QueuedTrack, queued: usize,
) -> String {
    let heading = escape_html(&t(state, lang, "panel_np_now_playing"));
    let title = escape_html(&track.title);
    let details = rich_table(
        [&t(state, lang, "panel_np_duration"), &t(state, lang, "panel_np_played_by"),
         &t(state, lang, "panel_np_queue")],
        [[track.duration_label.clone(), track.requested_by.clone(), queued.to_string()]],
    );
    format!("<h2>🎵 {heading}</h2><aside><b>{title}</b></aside>{details}")
}

fn playing_now_text(
    state: &AppState,
    lang: &str,
    cur: &crate::core::music::QueuedTrack,
    queued: usize,
) -> String {
    tf(
        state,
        lang,
        "queue_now_panel",
        &[
            &pe("QUEUE_LIST"),
            &pe("MUSIC_NOTE"),
            &escape_html(&cur.title),
            &pe("CLOCK_DURATION"),
            &escape_html(&cur.duration_label),
            &pe("USER"),
            &escape_html(&cur.requested_by),
            &pe("DOUBLE_MUSIC_NOTES"),
            &queued.to_string(),
        ],
    )
}

pub async fn handle_bot_and_tools_command(
    bot: &Bot,
    msg: &Message,
    state: &Arc<AppState>,
    cmd: &str,
    args: &str,
) -> ResponseResult<bool> {
    let chat_id = msg.chat.id.0;
    let is_private = matches!(msg.chat.kind, ChatKind::Private(_));
    let lang = state.db.get_lang(chat_id).await;

    // Resolve localized aliases from strings/cmds/*.yml
    let resolved = state
        .i18n
        .resolve_command_key(cmd)
        .unwrap_or(cmd);

    match (cmd, resolved) {
        ("start", _) | (_, "START_COMMAND") => {
            if let Some(u) = msg.from.as_ref() {
                let _ = state.db.add_served_user(u.id.0 as i64).await;
            }
            if !is_private {
                let _ = state.db.add_served_chat(chat_id).await;
                let uptime = format_uptime(state.started_at.elapsed().as_secs());
                let tpl = state.i18n.get(&lang, "start_7");
                let text = rich_md(&format_lang(&tpl, &[&uptime]));
                let kb = inline::start_pannel(&state.i18n, &lang, &state.config, &state.bot_username());
                send_photo_or_text(state, chat_id, &state.config.start_img_url, &text, Some(&kb), Some(msg.id.0)).await;
                return Ok(true);
            }

            // Private /start deep links: ?start=help
            if args.trim().eq_ignore_ascii_case("help") {
                let caption = help_header_text(state, &lang);
                let kb = paginate_help_keyboard(state, &lang, 0, true);
                send_photo_or_text(state, chat_id, &state.config.start_img_url, &caption, Some(&kb), Some(msg.id.0)).await;
                return Ok(true);
            }

            // Private /start main welcome card
            let bot_mention = state.bot_mention();
            let tpl = state.i18n.get(&lang, "start_1");
            let caption = rich_md(&format_lang(&tpl, &[&bot_mention]));
            let kb = inline::private_panel(&state.i18n, &lang, &state.config, &state.bot_username());
            send_photo_or_text(state, chat_id, &state.config.start_img_url, &caption, Some(&kb), Some(msg.id.0)).await;
            Ok(true)
        }

        ("help", _) | (_, "HELP_COMMAND") => {
            if is_private {
                let caption = help_header_text(state, &lang);
                let kb = paginate_help_keyboard(state, &lang, 0, true);
                send_photo_or_text(state, chat_id, &state.config.start_img_url, &caption, Some(&kb), Some(msg.id.0)).await;
            } else {
                let text = format!(
                    "{} <b>{}</b>\n\n{}",
                    pe("HELP_SUPPORT"),
                    t(state, &lang, "help_menu_title"),
                    rich_md(&state.i18n.get(&lang, "help_2"))
                );
                let kb = inline::private_help_panel(&state.i18n, &lang, &state.bot_username());
                if text.chars().count() <= 1024 {
                    send_photo_or_text(state, chat_id, &state.config.start_img_url, &text, Some(&kb), Some(msg.id.0)).await;
                } else {
                    let _ = state
                        .tg_rich
                        .send_message(chat_id, &text, Some(&kb), Some(msg.id.0), true)
                        .await;
                }
            }
            Ok(true)
        }

        ("settings", _) | ("setting", _) | (_, "SETTINGS_COMMAND") => {
            let title = msg
                .chat
                .title()
                .map(str::to_string)
                .unwrap_or_else(|| t(state, &lang, "private_chat"));
            let text = settings_caption(state, &lang, &title, chat_id);
            let kb = inline::setting_markup(&state.i18n, &lang);
            let _ = state
                .tg_rich
                .send_card(chat_id, &rich_section(&text), &text, Some(&kb), Some(msg.id.0))
                .await;
            Ok(true)
        }

        ("lang", _) | ("language", _) | ("langs", _) | ("setlang", _) | (_, "LANGUAGE_COMMAND") => {
            let text = rich_md(&state.i18n.get(&lang, "lang_1"));
            let kb = inline::languages_keyboard(&state.i18n, &lang);
            let _ = state
                .tg_rich
                .send_card(chat_id, &rich_section(&text), &text, Some(&kb), Some(msg.id.0))
                .await;
            Ok(true)
        }

        ("ping", _) | ("alive", _) | ("aalive", _) | (_, "PING_COMMAND") => {
            let t0 = std::time::Instant::now();
            let checking = format!(
                "{} <b>{}</b>\n\n{}",
                pe("WIFI_PING"),
                t(state, &lang, "ping_check_title"),
                rich_md(&format_lang(
                    &state.i18n.get(&lang, "ping_1"),
                    &[&state.bot_mention()]
                ))
            );
            // Measure a single Telegram round trip, not remote image loading.
            let msg_id = state.tg_rich
                .send_message(chat_id, &checking, None, Some(msg.id.0), true).await.ok();

            let latency_ms = t0.elapsed().as_millis();
            let sys = collect_snapshot(state.started_at);
            let final_caption = tf(
                state,
                &lang,
                "ping_status_panel",
                &[
                    &pe("WIFI_PING"),
                    &pe("BOLT_FAST"),
                    &latency_ms.to_string(),
                    &pe("CLOCK_DURATION"),
                    &format_uptime(sys.uptime_secs),
                    &pe("DATABASE"),
                    &format!("{:.1}", sys.ram_percent),
                    &pe("CPU_SERVER"),
                    &format!("{:.1}", sys.cpu_percent),
                    &pe("FOLDER"),
                    &format!("{:.1}", sys.disk_percent),
                ],
            );
            let kb = inline::support_group_markup(&state.i18n, &lang, &state.config);
            let html = rich_section(&final_caption);
            if let Some(mid) = msg_id {
                let _ = state.tg_rich.edit_card(chat_id, mid, &html, &final_caption, Some(&kb)).await;
            } else {
                let _ = state.tg_rich.send_card(chat_id, &html, &final_caption, Some(&kb), Some(msg.id.0)).await;
            }
            Ok(true)
        }

        ("stats", _) | ("gstats", _) | (_, "STATS_COMMAND") | (_, "GSTATS_COMMAND") => {
            let uid = msg.from.as_ref().map(|u| u.id.0).unwrap_or(0);
            let is_sudo = state.config.is_owner(uid) || state.db.sudoers_cache.contains_key(&uid);
            let tpl = state.i18n.get(&lang, "gstats_11");
            let caption = format!(
                "{} <b>{}</b>\n\n{}",
                pe("CHART_STATS"),
                t(state, &lang, "bot_statistics_title"),
                rich_md(&format_lang(&tpl, &[&state.bot_mention()]))
            );
            let kb = inline::stats_buttons(&state.i18n, &lang, is_sudo);
            send_photo_or_text(state, chat_id, &state.config.stats_img_url, &caption, Some(&kb), Some(msg.id.0)).await;
            Ok(true)
        }

        ("queue", _) | ("cqueue", _) | ("player", _) | ("playing", _) | ("cplayer", _)
        | ("cplaying", _) | (_, "QUEUE_COMMAND") => {
            let channel = matches!(cmd, "cqueue" | "cplayer" | "cplaying");
            let target_chat = if channel {
                state.db.get_cmode(chat_id).unwrap_or(chat_id)
            } else {
                chat_id
            };
            let tracks = state.queue.list(target_chat);
            if tracks.is_empty() {
                let text = rich_md(&state.i18n.get(&lang, "queue_2"));
                let _ = state
                    .tg_rich
                    .send_message(chat_id, &text, None, Some(msg.id.0), true)
                    .await;
                return Ok(true);
            }
            let cur = &tracks[0];
            let cplay = if channel { "c" } else { "g" };
            let text = playing_now_text(state, &lang, cur, tracks.len().saturating_sub(1));
            let kb = inline::queue_markup(&state.i18n, &lang, cplay);
            let _ = state
                .tg_rich
                .send_card(chat_id, &playing_now_html(state, &lang, cur, tracks.len() - 1), &text, Some(&kb), Some(msg.id.0))
                .await;
            Ok(true)
        }

        ("lyrics", _) | ("lyricsget", _) | ("lyricsfind", _) | (_, "LYRICS_COMMAND")
        | (_, "LYRICS_TEXT_COMMAND") => {
            if args.trim().is_empty() {
                // Bare /lyrics = synced-lyrics status panel (Python parity).
                let text = lyrics_status_text(state, &lang, chat_id);
                let kb = lyrics_status_keyboard(state, &lang, chat_id);
                let _ = state.tg_rich.send_message(chat_id, &text, Some(&kb), Some(msg.id.0), true).await;
            } else {
                let query = args.trim().to_string();
                let text = fetch_lyrics(state, &lang, &query).await;
                let _ = state.tg_rich.send_message(chat_id, &text, None, Some(msg.id.0), true).await;
            }
            Ok(true)
        }

        ("lyricsstatus", _) | (_, "LYRICS_STATUS_COMMAND") => {
            if !args.trim().is_empty() {
                let text = fetch_lyrics(state, &lang, args.trim()).await;
                let _ = state.tg_rich.send_message(chat_id, &text, None, Some(msg.id.0), true).await;
            } else {
                let text = lyrics_status_text(state, &lang, chat_id);
                let kb = lyrics_status_keyboard(state, &lang, chat_id);
                let _ = state.tg_rich.send_message(chat_id, &text, Some(&kb), Some(msg.id.0), true).await;
            }
            Ok(true)
        }

        // Python's lyricson/lyricsoff always crashed (decorator arg mismatch);
        // these work: admin/auth toggles the per-chat vc_lyrics setting.
        ("lyricson", _) | ("lyricsenable", _) | ("lyricsoff", _) | ("lyricsdisable", _)
        | (_, "LYRICS_ON_COMMAND") | (_, "LYRICS_OFF_COMMAND") | (_, "LYRICS_ENABLE_COMMAND")
        | (_, "LYRICS_DISABLE_COMMAND") => {
            let uid = msg.from.as_ref().map(|u| u.id.0).unwrap_or(0);
            if !state.can_control_playback(bot, chat_id, uid).await {
                let _ = state.tg_rich.send_message(chat_id, &t(state, &lang, "lyrics_admin_only"), None, Some(msg.id.0), true).await;
                return Ok(true);
            }
            let on = matches!(cmd, "lyricson" | "lyricsenable");
            state.db.set_setting(chat_id, "vc_lyrics", if on { "true" } else { "false" });
            let text = tf(
                state,
                &lang,
                "lyrics_toggled",
                &[
                    &pe(if on { "CHECK_CIRCLE" } else { "BAN_BLOCK" }),
                    &t(state, &lang, if on { "enabled_word" } else { "disabled_word" }),
                ],
            );
            let _ = state.tg_rich.send_message(chat_id, &text, None, Some(msg.id.0), true).await;
            Ok(true)
        }

        ("lyricslang", _) | ("lyricslanguage", _) | (_, "LYRICS_LANG_COMMAND") => {
            let arg = args.trim().to_ascii_lowercase();
            if arg.is_empty() {
                let cur = state.db.get_setting(chat_id, "vc_lyrics_lang").unwrap_or_else(|| "auto".into());
                let text = tf(state, &lang, "lyrics_lang_panel", &[&pe("MUSIC_NOTE"), &escape_html(&cur)]);
                let kb = vec![
                    vec![
                        pbtn(t(state, &lang, "lyrics_lang_auto_btn"), "lyricslang|auto", Some(BtnStyle::Primary), None),
                        pbtn(t(state, &lang, "lyrics_lang_hindi_btn"), "lyricslang|hindi", Some(BtnStyle::Primary), None),
                        pbtn(t(state, &lang, "lyrics_lang_english_btn"), "lyricslang|english", Some(BtnStyle::Primary), None),
                    ],
                    vec![pbtn(t(state, &lang, "CLOSE_BUTTON"), "close", Some(BtnStyle::Danger), Some("CLOSE"))],
                ];
                let _ = state.tg_rich.send_message(chat_id, &text, Some(&kb), Some(msg.id.0), true).await;
            } else if matches!(arg.as_str(), "auto" | "hindi" | "english" | "hi" | "en") {
                let uid = msg.from.as_ref().map(|u| u.id.0).unwrap_or(0);
                if !state.can_control_playback(bot, chat_id, uid).await {
                    let _ = state.tg_rich.send_message(chat_id, &t(state, &lang, "lyrics_lang_admin_only"), None, Some(msg.id.0), true).await;
                    return Ok(true);
                }
                let value = match arg.as_str() { "hi" => "hindi", "en" => "english", other => other };
                state.db.set_setting(chat_id, "vc_lyrics_lang", value);
                let _ = state.tg_rich.send_message(chat_id, &tf(state, &lang, "lyrics_lang_set", &[&pe("CHECK_CIRCLE"), value]), None, Some(msg.id.0), true).await;
            } else {
                let _ = state.tg_rich.send_message(chat_id, &t(state, &lang, "lyrics_lang_usage"), None, Some(msg.id.0), true).await;
            }
            Ok(true)
        }

        ("song", _) | ("video", _) | (_, "SONG_COMMAND") => {
            let want_video = cmd == "video";
            if args.trim().is_empty() {
                let text = if want_video {
                    t(state, &lang, "video_usage")
                } else {
                    rich_md(&state.i18n.get(&lang, "song_2"))
                };
                let _ = state.tg_rich.send_message(chat_id, &text, None, Some(msg.id.0), true).await;
            } else {
                let query = args.trim().to_string();
                let status = tf(
                    state,
                    &lang,
                    "download_fetching",
                    &[
                        &pe("DOWNLOAD"),
                        &t(state, &lang, if want_video { "video_word_caps" } else { "song_word_caps" }),
                        &escape_html(&query),
                    ],
                );
                let _ = state.tg_rich.send_message(chat_id, &status, None, Some(msg.id.0), true).await;
                let result: anyhow::Result<()> = async {
                    let meta = state.platforms.resolve_any(&query, want_video).await?;
                    if meta.duration_secs > state.config.song_download_duration_secs {
                        anyhow::bail!(t(state, &lang, "download_too_long"));
                    }
                    let height = crate::plugins::play::video_quality_height(
                        &state.db.get_video_quality(chat_id),
                    );
                    let path = if want_video {
                        // Real MP4 via media API /v1/download (type=video).
                        let source = if meta.source_url.trim().is_empty() {
                            format!("https://www.youtube.com/watch?v={}", meta.id)
                        } else {
                            meta.source_url.clone()
                        };
                        let dest = std::path::Path::new("downloads").join(format!("{}.mp4", meta.id));
                        match state.media_api.download_to(&source, &dest, "video", "", height).await {
                            Ok(p) => p,
                            Err(e1) => {
                                // Fallback: direct stream download, but only
                                // accept an actual video container — never
                                // silently send audio for /video.
                                let stream = meta.stream_url.clone().filter(|u| u.starts_with("http"))
                                    .ok_or_else(|| anyhow::anyhow!(tf(state, &lang, "video_download_failed", &[&e1.to_string()])))?;
                                let p = state.media_api
                                    .download_stream_to(&stream, std::path::Path::new("downloads"), &meta.id, true)
                                    .await
                                    .map_err(|e| anyhow::anyhow!(tf(state, &lang, "video_download_failed", &[&e.to_string()])))?;
                                let ext = p.extension().and_then(|x| x.to_str()).unwrap_or("").to_ascii_lowercase();
                                if !matches!(ext.as_str(), "mp4" | "mov" | "mkv" | "webm") {
                                    let _ = tokio::fs::remove_file(&p).await;
                                    anyhow::bail!(tf(state, &lang, "no_video_format", &[&ext]));
                                }
                                p
                            }
                        }
                    } else {
                        let stream = meta.stream_url.clone().filter(|u| !u.is_empty())
                            .ok_or_else(|| anyhow::anyhow!(t(state, &lang, "no_stream_song")))?;
                        state.media_api
                            .download_stream_to(&stream, std::path::Path::new("downloads"), &meta.id, false)
                            .await
                            .map_err(|e| anyhow::anyhow!("{e}"))?
                    };
                    let size = tokio::fs::metadata(&path).await.map(|m| m.len()).unwrap_or(0);
                    if size > 50 * 1024 * 1024 {
                        let _ = tokio::fs::remove_file(&path).await;
                        anyhow::bail!(tf(state, &lang, "file_over_50mb", &[&(size / (1024 * 1024)).to_string()]));
                    }
                    let send = if want_video {
                        bot.send_video(msg.chat.id, InputFile::file(&path))
                            .caption(meta.title.clone())
                            .duration(meta.duration_secs.min(u32::MAX as u64) as u32)
                            .await
                            .map(|_| ())
                    } else {
                        bot.send_audio(msg.chat.id, InputFile::file(&path))
                            .title(meta.title.clone())
                            .duration(meta.duration_secs.min(u32::MAX as u64) as u32)
                            .await
                            .map(|_| ())
                    };
                    let _ = tokio::fs::remove_file(&path).await;
                    send?;
                    Ok(())
                }
                .await;
                if let Err(e) = result {
                    let _ = state.tg_rich.send_message(
                        chat_id,
                        &tf(state, &lang, "download_failed", &[&t(state, &lang, if want_video { "video_word" } else { "song_word" }), &escape_html(&e.to_string())]),
                        None, Some(msg.id.0), true,
                    ).await;
                }
            }
            Ok(true)
        }

        ("id", _) => {
            let uid = msg.from.as_ref().map(|u| u.id.0).unwrap_or(0);
            let reply_uid = msg
                .reply_to_message()
                .and_then(|r| r.from.as_ref())
                .map(|u| u.id.0);
            let mut text = tf(
                state,
                &lang,
                "id_info_panel",
                &[&pe("INFO"), &chat_id.to_string(), &uid.to_string()],
            );
            if let Some(ru) = reply_uid {
                text.push_str(&tf(state, &lang, "id_replied_line", &[&ru.to_string()]));
            }
            let _ = state
                .tg_rich
                .send_card(chat_id, &rich_section(&text), &text, None, Some(msg.id.0))
                .await;
            Ok(true)
        }

        ("privacy", _) | (_, "PRIVACY_COMMAND") => {
            let mut text = tf(state, &lang, "privacy_panel", &[&pe("LOCK")]);
            let mut kb: RichKeyboard = Vec::new();
            if state.config.privacy_link.starts_with("http") {
                kb.push(vec![pbtn_url(t(state, &lang, "privacy_policy_btn"), state.config.privacy_link.clone(), Some(BtnStyle::Primary), Some("LOCK"))]);
            }
            if state.config.support_group.starts_with("http") {
                kb.push(vec![pbtn_url(t(state, &lang, "S_B_3"), state.config.support_group.clone(), Some(BtnStyle::Primary), Some("CHAT_BUBBLE"))]);
            }
            if state.config.support_channel.starts_with("http") {
                kb.push(vec![pbtn_url(t(state, &lang, "S_B_4"), state.config.support_channel.clone(), Some(BtnStyle::Primary), Some("MEGAPHONE"))]);
            }
            kb.push(vec![pbtn(t(state, &lang, "CLOSE_BUTTON"), "close", Some(BtnStyle::Danger), Some("CLOSE"))]);
            if kb.len() == 1 {
                text.push_str(&t(state, &lang, "privacy_no_links"));
            }
            let _ = state.tg_rich.send_card(chat_id, &rich_section(&text), &text, Some(&kb), Some(msg.id.0)).await;
            Ok(true)
        }

        // Python /reload had no admin check; here it is admin/sudo (safer).
        ("reload", _) | ("admincache", _) | (_, "RELOAD_COMMAND") => {
            let uid = msg.from.as_ref().map(|u| u.id.0).unwrap_or(0);
            if !state.can_moderate(bot, chat_id, uid).await {
                let _ = state.tg_rich.send_message(chat_id, &t(state, &lang, "reload_admin_only"), None, Some(msg.id.0), true).await;
                return Ok(true);
            }
            crate::core::bot::clear_admin_cache(chat_id);
            state.db.load_caches().await;
            let text = tf(
                state,
                &lang,
                "caches_reloaded",
                &[
                    &pe("CHECK_CIRCLE"),
                    &state.db.sudoers_cache.len().to_string(),
                    &state.db.auth_users_cache.len().to_string(),
                    &state.db.autoplay_cache.len().to_string(),
                ],
            );
            let _ = state.tg_rich.send_message(chat_id, &text, None, Some(msg.id.0), true).await;
            Ok(true)
        }

        ("hot", _) | ("topplayed", _) | (_, "HOT_COMMAND") => {
            let mut top = top_tracks(state, Some(chat_id), 10).await;
            let mut scope_key = "hot_scope_chat";
            if top.is_empty() {
                top = top_tracks(state, None, 10).await;
                scope_key = "hot_scope_global";
            }
            let text = if top.is_empty() {
                t(state, &lang, "hot_no_data")
            } else {
                let mut lines = vec![tf(state, &lang, "hot_title", &[&pe("TOP_PODIUM"), &t(state, &lang, scope_key)])];
                for (i, (title, count)) in top.iter().enumerate() {
                    lines.push(tf(state, &lang, "hot_line", &[&(i + 1).to_string(), &escape_html(title), &count.to_string()]));
                }
                lines.join("\n")
            };
            let html = if top.is_empty() {
                rich_section(&text)
            } else {
                let table = rich_table(
                    ["#", &t(state, &lang, "panel_title_label"), "▶"],
                    top.iter().enumerate().map(|(i, (title, count))| [
                        (i + 1).to_string(), title.clone(), count.to_string()
                    ]),
                );
                format!("<h2>{}</h2>{table}", text.lines().next().unwrap_or_default())
            };
            let _ = state.tg_rich.send_card(chat_id, &html, &text, None, Some(msg.id.0)).await;
            Ok(true)
        }

        ("disable", _) | ("enable", _) => {
            let uid = msg.from.as_ref().map(|u| u.id.0).unwrap_or(0);
            if is_private || !state.can_moderate(bot, chat_id, uid).await {
                let _ = state.tg_rich.send_message(chat_id, &t(state, &lang, "disable_admin_only"), None, Some(msg.id.0), true).await;
                return Ok(true);
            }
            let target = args.trim().trim_start_matches('/').to_ascii_lowercase();
            if target.is_empty() || !target.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                let _ = state.tg_rich.send_message(chat_id, &tf(state, &lang, "disable_usage", &[cmd]), None, Some(msg.id.0), true).await;
                return Ok(true);
            }
            if matches!(target.as_str(), "disable" | "enable" | "disabled" | "help" | "start") {
                let _ = state.tg_rich.send_message(chat_id, &t(state, &lang, "disable_locked"), None, Some(msg.id.0), true).await;
                return Ok(true);
            }
            let current = parse_disabled_cmds(state.db.get_setting(chat_id, "disabled_cmds").as_deref());
            let (next, changed) = if cmd == "disable" {
                add_disabled_cmd(&current, &target)
            } else {
                remove_disabled_cmd(&current, &target)
            };
            if changed {
                if next.is_empty() {
                    state.db.del_setting(chat_id, "disabled_cmds");
                } else {
                    state.db.set_setting(chat_id, "disabled_cmds", &next.join(","));
                }
            }
            let text = if !changed {
                tf(state, &lang, "disable_already", &[&target, &t(state, &lang, if cmd == "disable" { "disabled_word" } else { "enabled_word" })])
            } else if cmd == "disable" {
                tf(state, &lang, "disable_done", &[&target])
            } else {
                tf(state, &lang, "enable_done", &[&target])
            };
            let _ = state.tg_rich.send_message(chat_id, &text, None, Some(msg.id.0), true).await;
            Ok(true)
        }

        ("disabled", _) => {
            let list = parse_disabled_cmds(state.db.get_setting(chat_id, "disabled_cmds").as_deref());
            let text = if list.is_empty() {
                t(state, &lang, "disabled_none")
            } else {
                tf(
                    state,
                    &lang,
                    "disabled_list",
                    &[
                        &list.len().to_string(),
                        &list.iter().map(|c| format!("<code>/{c}</code>")).collect::<Vec<_>>().join(" "),
                    ],
                )
            };
            let _ = state.tg_rich.send_message(chat_id, &text, None, Some(msg.id.0), true).await;
            Ok(true)
        }

        // /approval = check approval status (Python). The /approved list
        // itself stays with the manage module to avoid shadowing it.
        ("approval", _) => {
            let target = msg.reply_to_message().and_then(|r| r.from.as_ref()).map(|u| u.id.0)
                .or_else(|| args.trim().parse::<u64>().ok())
                .or_else(|| msg.from.as_ref().map(|u| u.id.0))
                .unwrap_or(0);
            let approved = state.db.is_approved(chat_id, target);
            let text = tf(
                state,
                &lang,
                "approval_status",
                &[
                    &pe(if approved { "CHECK_CIRCLE" } else { "INFO" }),
                    &target.to_string(),
                    &t(state, &lang, if approved { "approved_word" } else { "not_approved_word" }),
                    &if approved { t(state, &lang, "approval_exempt") } else { String::new() },
                ],
            );
            let _ = state.tg_rich.send_message(chat_id, &text, None, Some(msg.id.0), true).await;
            Ok(true)
        }

        ("speedtest", _) | ("spt", _) | (_, "SPEEDTEST_COMMAND") => {
            let uid = msg.from.as_ref().map(|u| u.id.0).unwrap_or(0);
            if !state.is_owner_or_sudo(uid) {
                let _ = state.tg_rich.send_message(chat_id, &t(state, &lang, "sudo_only"), None, Some(msg.id.0), true).await;
                return Ok(true);
            }
            let _ = state.tg_rich.send_message(chat_id, &tf(state, &lang, "speedtest_running", &[&pe("LOADING")]), None, Some(msg.id.0), true).await;
            let measured = measure_download_speed().await;
            let sys = collect_snapshot(state.started_at);
            let speed_block = match measured {
                Ok((mbps, bytes, secs, ttfb_ms)) => tf(
                    state,
                    &lang,
                    "speedtest_download",
                    &[
                        &pe("DOWNLOAD"),
                        &format!("{mbps:.2}"),
                        &pe("CLOCK_DURATION"),
                        &format!("{:.1}", bytes as f64 / 1_000_000.0),
                        &format!("{secs:.2}"),
                        &pe("WIFI_PING"),
                        &ttfb_ms.to_string(),
                    ],
                ),
                Err(e) => tf(state, &lang, "speedtest_failed", &[&pe("WARNING"), &escape_html(&e)]),
            };
            let text = tf(
                state,
                &lang,
                "speedtest_panel",
                &[
                    &pe("BOLT_FAST"),
                    &speed_block,
                    &pe("CPU_SERVER"),
                    &format!("{:.1}", sys.cpu_percent),
                    &pe("DATABASE"),
                    &format!("{:.1}", sys.ram_percent),
                    &pe("FOLDER"),
                    &format!("{:.1}", sys.disk_percent),
                    &pe("CLOCK_DURATION"),
                    &format_uptime(sys.uptime_secs),
                ],
            );
            let _ = state.tg_rich.send_message(chat_id, &text, None, Some(msg.id.0), true).await;
            Ok(true)
        }

        _ => Ok(false),
    }
}


fn lyrics_status_text(state: &AppState, lang: &str, chat_id: i64) -> String {
    let on = state.db.setting_bool(chat_id, "vc_lyrics", state.config.vc_lyrics);
    let lyrics_lang = state.db.get_setting(chat_id, "vc_lyrics_lang").unwrap_or_else(|| "auto".into());
    tf(
        state,
        lang,
        "lyrics_status_panel",
        &[
            &pe("MUSIC_NOTE"),
            &t(state, lang, if on { "enabled_caps" } else { "disabled_caps" }),
            &escape_html(&lyrics_lang),
        ],
    )
}

fn lyrics_status_keyboard(state: &AppState, lang: &str, chat_id: i64) -> RichKeyboard {
    let on = state.db.setting_bool(chat_id, "vc_lyrics", state.config.vc_lyrics);
    vec![
        vec![
            pbtn(
                t(state, lang, if on { "lyrics_on_btn" } else { "lyrics_turn_on_btn" }),
                "lyrics|on",
                Some(BtnStyle::Primary),
                Some("CHECK_CIRCLE"),
            ),
            pbtn(
                t(state, lang, if on { "lyrics_turn_off_btn" } else { "lyrics_off_btn" }),
                "lyrics|off",
                Some(BtnStyle::Danger),
                Some("BAN_BLOCK"),
            ),
        ],
        vec![pbtn(t(state, lang, "CLOSE_BUTTON"), "close", Some(BtnStyle::Danger), Some("CLOSE"))],
    ]
}

/// Parse the `disabled_cmds` setting (comma-separated command names).
pub fn parse_disabled_cmds(raw: Option<&str>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for part in raw.unwrap_or("").split(',') {
        let c = part.trim().trim_start_matches('/').to_ascii_lowercase();
        if !c.is_empty() && !out.contains(&c) {
            out.push(c);
        }
    }
    out
}

pub fn add_disabled_cmd(list: &[String], cmd: &str) -> (Vec<String>, bool) {
    let c = cmd.trim().trim_start_matches('/').to_ascii_lowercase();
    if list.iter().any(|x| x == &c) {
        (list.to_vec(), false)
    } else {
        let mut next = list.to_vec();
        next.push(c);
        (next, true)
    }
}

pub fn remove_disabled_cmd(list: &[String], cmd: &str) -> (Vec<String>, bool) {
    let c = cmd.trim().trim_start_matches('/').to_ascii_lowercase();
    let next: Vec<String> = list.iter().filter(|x| *x != &c).cloned().collect();
    let changed = next.len() != list.len();
    (next, changed)
}

/// Megabits per second for `bytes` transferred in `secs`.
pub fn mbps(bytes: u64, secs: f64) -> f64 {
    if secs <= 0.0 {
        return 0.0;
    }
    (bytes as f64 * 8.0) / secs / 1_000_000.0
}

/// Real download-speed measurement against Cloudflare's speed endpoint.
/// Returns (Mbps, bytes, seconds, time-to-first-byte ms).
async fn measure_download_speed() -> Result<(f64, u64, f64, u128), String> {
    use futures::StreamExt;
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(60))
        .build()
        .map_err(|e| e.to_string())?;
    let t0 = std::time::Instant::now();
    let resp = client
        .get("https://speed.cloudflare.com/__down?bytes=10000000")
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Err(format!("HTTP {}", resp.status().as_u16()));
    }
    let ttfb_ms = t0.elapsed().as_millis();
    let mut stream = resp.bytes_stream();
    let mut bytes: u64 = 0;
    while let Some(chunk) = stream.next().await {
        bytes += chunk.map_err(|e| e.to_string())?.len() as u64;
    }
    let secs = t0.elapsed().as_secs_f64();
    if bytes == 0 {
        return Err("empty response".into());
    }
    Ok((mbps(bytes, secs), bytes, secs, ttfb_ms))
}

/// Aggregate (title, count) rows into a sorted top list (pure).
pub fn aggregate_top(rows: Vec<(String, i64)>, limit: usize) -> Vec<(String, i64)> {
    let mut map: std::collections::HashMap<String, i64> = std::collections::HashMap::new();
    for (title, count) in rows {
        let title = title.trim().to_string();
        if title.is_empty() {
            continue;
        }
        *map.entry(title).or_insert(0) += count.max(1);
    }
    let mut out: Vec<(String, i64)> = map.into_iter().collect();
    out.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    out.truncate(limit);
    out
}

fn doc_str(doc: &mongodb::bson::Document, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|k| doc.get_str(k).ok().map(|v| v.to_string()))
}

fn doc_i64(doc: &mongodb::bson::Document, keys: &[&str]) -> Option<i64> {
    keys.iter().find_map(|k| {
        doc.get_i64(k).ok()
            .or_else(|| doc.get_i32(k).ok().map(|v| v as i64))
            .or_else(|| doc.get_f64(k).ok().map(|v| v as i64))
    })
}

/// Top played tracks from the playstats/chatstats collections. Document
/// shapes vary across deployments, so fields are read flexibly; when no
/// usable data exists this returns empty (callers reply honestly).
async fn top_tracks(state: &AppState, chat_id: Option<i64>, limit: usize) -> Vec<(String, i64)> {
    use futures::StreamExt;
    let mut rows: Vec<(String, i64)> = Vec::new();
    for name in [collections::PLAY_STATS, collections::CHAT_STATS] {
        let Some(col) = state.db.collection(name) else { continue };
        let Ok(mut cursor) = col.find(mongodb::bson::doc! {}).await else { continue };
        let mut scanned = 0usize;
        while let Some(Ok(doc)) = cursor.next().await {
            scanned += 1;
            if scanned > 1000 {
                break;
            }
            if let Some(want) = chat_id {
                // Only rows attributable to this chat count for /hot.
                if doc_i64(&doc, &["chat_id", "chatId", "chat"]) != Some(want) {
                    continue;
                }
            }
            let title = doc_str(&doc, &["title", "name", "track_title", "track", "vidid", "video_id", "id"]);
            if let Some(title) = title {
                let count = doc_i64(&doc, &["count", "plays", "play_count", "total", "times"]).unwrap_or(1);
                rows.push((title, count));
            }
        }
        if !rows.is_empty() {
            break;
        }
    }
    aggregate_top(rows, limit)
}

/// Fetch plain lyrics from LRCLIB (free, no key). Returns ready HTML.
async fn fetch_lyrics(state: &AppState, lang: &str, query: &str) -> String {
    let client = match reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(15))
        .build()
    {
        Ok(c) => c,
        Err(_) => return t(state, lang, "lyrics_unavailable"),
    };
    let resp = client
        .get("https://lrclib.net/api/search")
        .query(&[("q", query)])
        .header("User-Agent", "AoiTgMusicBot (https://www.aoinetwork.in)")
        .send()
        .await;
    let items: Vec<serde_json::Value> = match resp {
        Ok(r) if r.status().is_success() => r.json().await.unwrap_or_default(),
        _ => return t(state, lang, "lyrics_not_found_service"),
    };
    for item in &items {
        if let Some(lyrics) = item.get("plainLyrics").and_then(|v| v.as_str()) {
            if !lyrics.trim().is_empty() {
                let title = item.get("trackName").and_then(|v| v.as_str()).unwrap_or(query);
                let artist = item.get("artistName").and_then(|v| v.as_str()).unwrap_or("");
                let body: String = lyrics.chars().take(3500).collect();
                return tf(
                    state,
                    lang,
                    "lyrics_result",
                    &[
                        &pe("MUSIC_NOTE"),
                        &escape_html(title),
                        &escape_html(artist),
                        &escape_html(&body),
                    ],
                );
            }
        }
    }
    tf(state, lang, "lyrics_not_found", &[&escape_html(query)])
}

/// Handle all Help, Settings, Language, Stats, and Queue callbacks matching `AoiTgMusicBot-main` 1:1.
pub async fn handle_tools_callback(
    bot: &Bot,
    q: &CallbackQuery,
    state: &Arc<AppState>,
    data: &str,
) -> ResponseResult<bool> {
    let Some(msg) = q.regular_message() else {
        return Ok(false);
    };
    let chat_id = msg.chat.id.0;
    let msg_id = msg.id.0;
    let is_private = matches!(msg.chat.kind, ChatKind::Private(_));
    let lang = state.db.get_lang(chat_id).await;
    let chat_title = msg
        .chat
        .title()
        .map(str::to_string)
        .unwrap_or_else(|| t(state, &lang, "private_chat"));
    let uid = q.from.id.0;
    let is_sudo = state.config.is_owner(uid) || state.db.sudoers_cache.contains_key(&uid);

    // ── Help menu navigation & categories ──
    if data == "settings_back_helper" {
        let caption = help_header_text(state, &lang);
        let kb = paginate_help_keyboard(state, &lang, 0, false);
        let _ = state
            .tg_rich
            .edit_card(chat_id, msg_id, &rich_section(&caption), &caption, Some(&kb))
            .await;
        let _ = state.tg_rich.answer_callback(&q.id.0, None, false).await;
        return Ok(true);
    }

    if data == "settingsback_helper" {
        if is_private {
            let bot_mention = state.bot_mention();
            let tpl = state.i18n.get(&lang, "start_1");
            let caption = rich_md(&format_lang(&tpl, &[&bot_mention]));
            let kb = inline::private_panel(&state.i18n, &lang, &state.config, &state.bot_username());
            let _ = state
                .tg_rich
                .edit_card(chat_id, msg_id, &rich_section(&caption), &caption, Some(&kb))
                .await;
        } else {
            let text = settings_caption(state, &lang, &chat_title, chat_id);
            let kb = inline::setting_markup(&state.i18n, &lang);
            let _ = state
                .tg_rich
                .edit_card(chat_id, msg_id, &rich_section(&text), &text, Some(&kb))
                .await;
        }
        let _ = state.tg_rich.answer_callback(&q.id.0, None, false).await;
        return Ok(true);
    }

    if data == "settings_helper" {
        let text = settings_caption(state, &lang, &chat_title, chat_id);
        let kb = inline::setting_markup(&state.i18n, &lang);
        let _ = state
            .tg_rich
            .edit_card(chat_id, msg_id, &rich_section(&text), &text, Some(&kb))
            .await;
        let _ = state.tg_rich.answer_callback(&q.id.0, None, false).await;
        return Ok(true);
    }

    if let Some(inner) = data.strip_prefix("help_prev(").and_then(|s| s.strip_suffix(')'))
        .or_else(|| data.strip_prefix("help_next(").and_then(|s| s.strip_suffix(')')))
    {
        let parts: Vec<&str> = inner.split(',').collect();
        let page = parts.first().and_then(|s| s.parse::<usize>().ok()).unwrap_or(0);
        let close = parts.get(1).map(|s| *s == "1").unwrap_or(true);
        let caption = help_header_text(state, &lang);
        let kb = paginate_help_keyboard(state, &lang, page, close);
        let _ = state
            .tg_rich
            .edit_card(chat_id, msg_id, &rich_section(&caption), &caption, Some(&kb))
            .await;
        let _ = state.tg_rich.answer_callback(&q.id.0, None, false).await;
        return Ok(true);
    }

    if let Some(inner) = data.strip_prefix("help_helper(").and_then(|s| s.strip_suffix(')')) {
        let parts: Vec<&str> = inner.split(',').collect();
        let key = parts.first().copied().unwrap_or("Play").replace("%44", ",");
        let page = parts.get(1).and_then(|s| s.parse::<usize>().ok()).unwrap_or(0);
        let close = parts.get(2).copied().unwrap_or("1");
        let text = format_music_helper(state, &lang, &key);
        let kb = vec![vec![pbtn(
            t(state, &lang, "BACK_BUTTON"),
            format!("help_prev({page},{close})"),
            Some(BtnStyle::Primary),
            Some("BACK_ARROW"),
        )]];
        let _ = state
            .tg_rich
            .edit_card(chat_id, msg_id, &rich_section(&text), &text, Some(&kb))
            .await;
        let _ = state.tg_rich.answer_callback(&q.id.0, None, false).await;
        return Ok(true);
    }

    if let Some(inner) = data.strip_prefix("help_module(").and_then(|s| s.strip_suffix(')')) {
        let parts: Vec<&str> = inner.split(',').collect();
        let mod_key = parts.first().copied().unwrap_or("");
        let page = parts.get(1).and_then(|s| s.parse::<usize>().ok()).unwrap_or(0);
        let close = parts.get(2).copied().unwrap_or("1");
        let text = management_modules(state, &lang)
            .into_iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(mod_key))
            .map(|(_, help)| help)
            .unwrap_or_else(|| format!("{} <b>{}</b>", pe("INFO"), escape_html(mod_key)));
        let kb = vec![vec![pbtn(
            t(state, &lang, "BACK_BUTTON"),
            format!("help_prev({page},{close})"),
            Some(BtnStyle::Primary),
            Some("BACK_ARROW"),
        )]];
        let _ = state
            .tg_rich
            .edit_card(chat_id, msg_id, &rich_section(&text), &text, Some(&kb))
            .await;
        let _ = state.tg_rich.answer_callback(&q.id.0, None, false).await;
        return Ok(true);
    }

    // ── Language selection ──
    if data == "LG" {
        let text = rich_md(&state.i18n.get(&lang, "lang_1"));
        let kb = inline::languages_keyboard(&state.i18n, &lang);
        let _ = state
            .tg_rich
            .edit_card(chat_id, msg_id, &rich_section(&text), &text, Some(&kb))
            .await;
        let _ = state.tg_rich.answer_callback(&q.id.0, None, false).await;
        return Ok(true);
    }

    // Settings-changing callbacks require admin (private chat = own settings).
    let settings_change = data.starts_with("languages:")
        || matches!(
            data,
            "AUTH" | "MODECHANGE" | "CHANNELMODECHANGE" | "PLAYTYPECHANGE" | "CLEANMODE"
                | "COMMANDELMODE" | "INSTANTPLAYCHANGE"
        )
        || matches!(
            data,
            "LOW" | "MEDIUM" | "HIGH" | "STUDIO" | "SD_360p" | "SD_480p" | "HD_720p"
                | "FHD_1080p" | "QHD_2K" | "UHD_4K"
        );
    if settings_change && !is_private && !state.can_moderate(bot, chat_id, uid).await {
        let _ = state
            .tg_rich
            .answer_callback(&q.id.0, Some(&t(state, &lang, "settings_admin_only")), true)
            .await;
        return Ok(true);
    }

    if let Some(code) = data.strip_prefix("languages:") {
        // Only languages that actually exist may be saved.
        if !state.i18n.available_languages().iter().any(|c| c == code) {
            let _ = state
                .tg_rich
                .answer_callback(&q.id.0, Some(&t(state, &lang, "lang_invalid")), true)
                .await;
            return Ok(true);
        }
        if code == lang {
            let _ = state
                .tg_rich
                .answer_callback(&q.id.0, Some(&t(state, &lang, "lang_same")), true)
                .await;
            return Ok(true);
        }
        if let Err(e) = state.db.set_lang(chat_id, code).await {
            // set_lang writes DB before cache, so the old language is
            // still in effect (rollback) — tell the user it failed.
            warn!("set_lang failed chat={chat_id} code={code}: {e}");
            let _ = state
                .tg_rich
                .answer_callback(&q.id.0, Some(&t(state, &lang, "lang_save_failed")), true)
                .await;
            return Ok(true);
        }
        let new_lang = code.to_string();
        let alert = state.i18n.get(&new_lang, "lang_2");
        let _ = state.tg_rich.answer_callback(&q.id.0, Some(&alert), true).await;
        let kb = inline::languages_keyboard(&state.i18n, &new_lang);
        let text = rich_md(&state.i18n.get(&new_lang, "lang_1"));
        if let Err(e) = state
            .tg_rich
            .edit_card(chat_id, msg_id, &rich_section(&text), &text, Some(&kb))
            .await
        {
            // Caption/text edit can fail (e.g. photo panel); send a fresh
            // panel instead of silently leaving the old language shown.
            warn!("language panel edit failed chat={chat_id}: {e}");
            let _ = state
                .tg_rich
                .send_message(chat_id, &text, Some(&kb), None, true)
                .await;
        }
        return Ok(true);
    }

    // ── Synced-lyrics panel callbacks (admin) ──
    if data == "lyrics|on" || data == "lyrics|off" || data.starts_with("lyricslang|") {
        if !is_private && !state.can_control_playback(bot, chat_id, uid).await {
            let _ = state.tg_rich.answer_callback(&q.id.0, Some(&t(state, &lang, "admin_only")), true).await;
            return Ok(true);
        }
        if let Some(code) = data.strip_prefix("lyricslang|") {
            if matches!(code, "auto" | "hindi" | "english") {
                state.db.set_setting(chat_id, "vc_lyrics_lang", code);
            }
        } else {
            state.db.set_setting(chat_id, "vc_lyrics", if data == "lyrics|on" { "true" } else { "false" });
        }
        let text = lyrics_status_text(state, &lang, chat_id);
        let kb = lyrics_status_keyboard(state, &lang, chat_id);
        let _ = state.tg_rich.edit_card(chat_id, msg_id, &rich_section(&text), &text, Some(&kb)).await;
        let _ = state.tg_rich.answer_callback(&q.id.0, Some(&t(state, &lang, "saved_ok")), false).await;
        return Ok(true);
    }

    // ── Settings sub-menus & toggles ──
    match data {
        "AQ" => {
            let cur = state.db.get_audio_quality(chat_id);
            let kb = inline::audio_quality_markup(&state.i18n, &lang, &cur);
            let _ = state.tg_rich.edit_reply_markup(chat_id, msg_id, &kb).await;
            let _ = state.tg_rich.answer_callback(&q.id.0, None, false).await;
            return Ok(true);
        }
        "LOW" | "MEDIUM" | "HIGH" | "STUDIO" => {
            state.db.set_audio_quality(chat_id, data);
            let kb = inline::audio_quality_markup(&state.i18n, &lang, data);
            let _ = state.tg_rich.edit_reply_markup(chat_id, msg_id, &kb).await;
            let _ = state
                .tg_rich
                .answer_callback(&q.id.0, Some(&tf(state, &lang, "audio_quality_set", &[data])), false)
                .await;
            return Ok(true);
        }
        "VQ" => {
            let cur = state.db.get_video_quality(chat_id);
            let kb = inline::video_quality_markup(&state.i18n, &lang, &cur);
            let _ = state.tg_rich.edit_reply_markup(chat_id, msg_id, &kb).await;
            let _ = state.tg_rich.answer_callback(&q.id.0, None, false).await;
            return Ok(true);
        }
        "SD_360p" | "SD_480p" | "HD_720p" | "FHD_1080p" | "QHD_2K" | "UHD_4K" => {
            state.db.set_video_quality(chat_id, data);
            let kb = inline::video_quality_markup(&state.i18n, &lang, data);
            let _ = state.tg_rich.edit_reply_markup(chat_id, msg_id, &kb).await;
            let _ = state
                .tg_rich
                .answer_callback(&q.id.0, Some(&tf(state, &lang, "video_quality_set", &[data])), false)
                .await;
            return Ok(true);
        }
        "AU" => {
            let everyone = state.db.is_nonadmin_chat(chat_id);
            let kb = inline::auth_users_markup(&state.i18n, &lang, everyone);
            let _ = state.tg_rich.edit_reply_markup(chat_id, msg_id, &kb).await;
            let _ = state.tg_rich.answer_callback(&q.id.0, None, false).await;
            return Ok(true);
        }
        "AUTH" => {
            let everyone = state.db.toggle_nonadmin_chat(chat_id);
            let kb = inline::auth_users_markup(&state.i18n, &lang, everyone);
            let _ = state.tg_rich.edit_reply_markup(chat_id, msg_id, &kb).await;
            let _ = state.tg_rich.answer_callback(&q.id.0, None, false).await;
            return Ok(true);
        }
        "AUTHLIST" => {
            let count = state
                .db
                .auth_users_cache
                .get(&chat_id)
                .map(|s| s.len())
                .unwrap_or(0);
            let _ = state
                .tg_rich
                .answer_callback(
                    &q.id.0,
                    Some(&tf(state, &lang, "auth_users_count", &[&count.to_string()])),
                    true,
                )
                .await;
            return Ok(true);
        }
        "PM" => {
            let kb = inline::playmode_users_markup(
                &state.i18n,
                &lang,
                state.db.is_direct_playmode(chat_id),
                state.db.is_nonadmin_chat(chat_id),
                state.db.is_playtype_everyone(chat_id),
            );
            let _ = state.tg_rich.edit_reply_markup(chat_id, msg_id, &kb).await;
            let _ = state.tg_rich.answer_callback(&q.id.0, None, false).await;
            return Ok(true);
        }
        "MODECHANGE" => {
            state.db.toggle_playmode(chat_id);
            let kb = inline::playmode_users_markup(
                &state.i18n,
                &lang,
                state.db.is_direct_playmode(chat_id),
                state.db.is_nonadmin_chat(chat_id),
                state.db.is_playtype_everyone(chat_id),
            );
            let _ = state.tg_rich.edit_reply_markup(chat_id, msg_id, &kb).await;
            let _ = state.tg_rich.answer_callback(&q.id.0, None, false).await;
            return Ok(true);
        }
        "CHANNELMODECHANGE" => {
            state.db.toggle_nonadmin_chat(chat_id);
            let kb = inline::playmode_users_markup(
                &state.i18n,
                &lang,
                state.db.is_direct_playmode(chat_id),
                state.db.is_nonadmin_chat(chat_id),
                state.db.is_playtype_everyone(chat_id),
            );
            let _ = state.tg_rich.edit_reply_markup(chat_id, msg_id, &kb).await;
            let _ = state.tg_rich.answer_callback(&q.id.0, None, false).await;
            return Ok(true);
        }
        "PLAYTYPECHANGE" => {
            state.db.toggle_playtype(chat_id);
            let kb = inline::playmode_users_markup(
                &state.i18n,
                &lang,
                state.db.is_direct_playmode(chat_id),
                state.db.is_nonadmin_chat(chat_id),
                state.db.is_playtype_everyone(chat_id),
            );
            let _ = state.tg_rich.edit_reply_markup(chat_id, msg_id, &kb).await;
            let _ = state.tg_rich.answer_callback(&q.id.0, None, false).await;
            return Ok(true);
        }
        "CM" => {
            let kb = inline::cleanmode_settings_markup(
                &state.i18n,
                &lang,
                state.db.is_cleanmode(chat_id),
                state.db.is_commanddelete(chat_id),
            );
            let _ = state.tg_rich.edit_reply_markup(chat_id, msg_id, &kb).await;
            let _ = state.tg_rich.answer_callback(&q.id.0, None, false).await;
            return Ok(true);
        }
        "CLEANMODE" => {
            state.db.toggle_cleanmode(chat_id);
            let kb = inline::cleanmode_settings_markup(
                &state.i18n,
                &lang,
                state.db.is_cleanmode(chat_id),
                state.db.is_commanddelete(chat_id),
            );
            let _ = state.tg_rich.edit_reply_markup(chat_id, msg_id, &kb).await;
            let _ = state.tg_rich.answer_callback(&q.id.0, None, false).await;
            return Ok(true);
        }
        "COMMANDELMODE" => {
            state.db.toggle_commanddelete(chat_id);
            let kb = inline::cleanmode_settings_markup(
                &state.i18n,
                &lang,
                state.db.is_cleanmode(chat_id),
                state.db.is_commanddelete(chat_id),
            );
            let _ = state.tg_rich.edit_reply_markup(chat_id, msg_id, &kb).await;
            let _ = state.tg_rich.answer_callback(&q.id.0, None, false).await;
            return Ok(true);
        }
        "IP" => {
            let enabled = state.db.is_instant_play(chat_id, state.config.instant_play);
            let kb = inline::instantplay_markup(&state.i18n, &lang, enabled);
            let _ = state.tg_rich.edit_reply_markup(chat_id, msg_id, &kb).await;
            let _ = state.tg_rich.answer_callback(&q.id.0, None, false).await;
            return Ok(true);
        }
        "INSTANTPLAYCHANGE" => {
            let enabled = state
                .db
                .toggle_instant_play(chat_id, state.config.instant_play);
            let kb = inline::instantplay_markup(&state.i18n, &lang, enabled);
            let _ = state.tg_rich.edit_reply_markup(chat_id, msg_id, &kb).await;
            let _ = state.tg_rich.answer_callback(&q.id.0, None, false).await;
            return Ok(true);
        }
        "SEARCHANSWER" => {
            let msg_txt = state.i18n.get(&lang, "setting_3");
            let _ = state.tg_rich.answer_callback(&q.id.0, Some(&msg_txt), true).await;
            return Ok(true);
        }
        "AUTHANSWER" => {
            let msg_txt = state.i18n.get(&lang, "setting_4");
            let _ = state.tg_rich.answer_callback(&q.id.0, Some(&msg_txt), true).await;
            return Ok(true);
        }
        "PLAYTYPEANSWER" => {
            let msg_txt = state.i18n.get(&lang, "setting_11");
            let _ = state.tg_rich.answer_callback(&q.id.0, Some(&msg_txt), true).await;
            return Ok(true);
        }
        "CMANSWER" => {
            let msg_txt = t(state, &lang, "cleanmode_help");
            let _ = state.tg_rich.answer_callback(&q.id.0, Some(&msg_txt), true).await;
            return Ok(true);
        }
        "COMMANDANSWER" => {
            let msg_txt = state.i18n.get(&lang, "setting_14");
            let _ = state.tg_rich.answer_callback(&q.id.0, Some(&msg_txt), true).await;
            return Ok(true);
        }
        "INSTANTPLAYANSWER" => {
            let msg_txt = t(state, &lang, "instantplay_help");
            let _ = state.tg_rich.answer_callback(&q.id.0, Some(&msg_txt), true).await;
            return Ok(true);
        }
        // ── Stats callbacks ──
        "GlobalStats" => {
            let tpl = state.i18n.get(&lang, "gstats_11");
            let caption = format!(
                "{} <b>{}</b>\n\n{}",
                pe("CHART_STATS"),
                t(state, &lang, "bot_statistics_title"),
                rich_md(&format_lang(&tpl, &[&state.bot_mention()]))
            );
            let kb = inline::stats_buttons(&state.i18n, &lang, is_sudo);
            let _ = state
                .tg_rich
                .edit_card(chat_id, msg_id, &rich_section(&caption), &caption, Some(&kb))
                .await;
            let _ = state.tg_rich.answer_callback(&q.id.0, None, false).await;
            return Ok(true);
        }
        "TopOverall" | "TOPMARKUPGET" | "GETSTATS" => {
            let users = state.db.count_collection(collections::TG_USERS).await;
            let chats = state.db.count_collection(collections::CHATS).await;
            let play_rows = state.db.count_collection(collections::PLAY_STATS).await;
            let text = tf(
                state,
                &lang,
                "overall_stats_panel",
                &[
                    &pe("TOP_PODIUM"),
                    &pe("USERS_GROUP"),
                    &chats.to_string(),
                    &pe("USER"),
                    &users.to_string(),
                    &pe("BROADCAST_LIVE"),
                    &state.voice.active_count().to_string(),
                    &pe("QUEUE_LIST"),
                    &state.queue.active_chats().len().to_string(),
                    &pe("BOT"),
                    &state.assistants.healthy_count().to_string(),
                    &state.assistants.count().to_string(),
                    &pe("MUSIC_NOTE"),
                    &play_rows.to_string(),
                    &pe("CLOCK_DURATION"),
                    &format_uptime(state.started_at.elapsed().as_secs()),
                ],
            );
            let kb = inline::get_stats_markup(&state.i18n, &lang);
            let _ = state.tg_rich.edit_card(chat_id, msg_id, &rich_section(&text), &text, Some(&kb)).await;
            let _ = state.tg_rich.answer_callback(&q.id.0, None, false).await;
            return Ok(true);
        }
        "bot_stats_sudo" => {
            if !is_sudo {
                let _ = state
                    .tg_rich
                    .answer_callback(&q.id.0, Some(&t(state, &lang, "sudo_only")), true)
                    .await;
                return Ok(true);
            }
            let sys = collect_snapshot(state.started_at);
            let users = state.db.count_collection(collections::TG_USERS).await;
            let chats = state.db.count_collection(collections::CHATS).await;
            let text = tf(
                state,
                &lang,
                "bot_stats_panel",
                &[
                    &pe("CHART_STATS"),
                    &pe("CPU_SERVER"),
                    &format!("{:.1}", sys.cpu_percent),
                    &pe("DATABASE"),
                    &format!("{:.1}", sys.ram_percent),
                    &pe("FOLDER"),
                    &format!("{:.1}", sys.disk_percent),
                    &pe("CLOCK_DURATION"),
                    &format_uptime(sys.uptime_secs),
                    &pe("USERS_GROUP"),
                    &chats.to_string(),
                    &users.to_string(),
                    &pe("BROADCAST_LIVE"),
                    &state.voice.active_count().to_string(),
                    &state.assistants.healthy_count().to_string(),
                    &state.assistants.count().to_string(),
                    &pe("SHIELD_ADMIN"),
                    &state.db.sudoers_cache.len().to_string(),
                    &state.db.gbanned_cache.len().to_string(),
                    &state.db.blocked_cache.len().to_string(),
                ],
            );
            let kb = inline::back_stats_buttons(&state.i18n, &lang);
            let _ = state
                .tg_rich
                .edit_card(chat_id, msg_id, &rich_section(&text), &text, Some(&kb))
                .await;
            let _ = state.tg_rich.answer_callback(&q.id.0, None, false).await;
            return Ok(true);
        }
        _ => {}
    }

    if let Some(what) = data.strip_prefix("GetStatsNow ") {
        let kind = what.split('|').next().unwrap_or(what).trim();
        let body = match kind {
            "Tracks" => {
                let top = top_tracks(state, None, 10).await;
                if top.is_empty() {
                    t(state, &lang, "stats_tracks_no_data")
                } else {
                    top.iter().enumerate()
                        .map(|(i, (title, c))| tf(state, &lang, "hot_line", &[&(i + 1).to_string(), &escape_html(title), &c.to_string()]))
                        .collect::<Vec<_>>().join("\n")
                }
            }
            "Chats" => {
                let chats = state.db.count_collection(collections::CHATS).await;
                tf(
                    state,
                    &lang,
                    "stats_chats_body",
                    &[
                        &chats.to_string(),
                        &state.voice.active_count().to_string(),
                        &state.queue.active_chats().len().to_string(),
                        &state.db.blacklisted_chats_cache.len().to_string(),
                    ],
                )
            }
            "Users" => {
                let users = state.db.count_collection(collections::TG_USERS).await;
                tf(
                    state,
                    &lang,
                    "stats_users_body",
                    &[
                        &users.to_string(),
                        &state.db.sudoers_cache.len().to_string(),
                        &state.db.gbanned_cache.len().to_string(),
                        &state.db.blocked_cache.len().to_string(),
                    ],
                )
            }
            "Here" => {
                let tracks = state.queue.list(chat_id);
                let current = tracks.first()
                    .map(|tr| format!("{} <code>[{}]</code>", escape_html(&tr.title), escape_html(&tr.duration_label)))
                    .unwrap_or_else(|| t(state, &lang, "stats_nothing_playing"));
                tf(
                    state,
                    &lang,
                    "stats_here_body",
                    &[
                        &chat_id.to_string(),
                        &current,
                        &tracks.len().to_string(),
                        &t(state, &lang, if state.voice.is_active(chat_id) { "yes_word" } else { "no_word" }),
                        &t(state, &lang, if state.db.is_autoplay(chat_id) { "on_word" } else { "off_word" }),
                        &t(state, &lang, if state.db.is_playtype_everyone(chat_id) { "everyone_word" } else { "admins_only_word" }),
                    ],
                )
            }
            other => tf(state, &lang, "stats_unknown_view", &[&escape_html(other)]),
        };
        let text = tf(
            state,
            &lang,
            "stats_view_title",
            &[&pe("CHART_STATS"), &escape_html(kind), &body],
        );
        let kb = inline::back_stats_buttons(&state.i18n, &lang);
        let _ = state.tg_rich.edit_card(chat_id, msg_id, &rich_section(&text), &text, Some(&kb)).await;
        let _ = state.tg_rich.answer_callback(&q.id.0, None, false).await;
        return Ok(true);
    }

    // ── Queue callbacks (GetQueued, qdel, queue_back_timer) ──
    if let Some(rest) = data.strip_prefix("GetQueued ") {
        let cplay = rest.split('|').next().unwrap_or("g");
        let target_chat = if cplay == "c" {
            state.db.get_cmode(chat_id).unwrap_or(chat_id)
        } else {
            chat_id
        };
        let tracks = state.queue.list(target_chat);
        if tracks.is_empty() {
            let _ = state
                .tg_rich
                .answer_callback(&q.id.0, Some(&t(state, &lang, "queue_2")), true)
                .await;
            return Ok(true);
        }
        render_queue(state, &lang, chat_id, msg_id, cplay, &tracks).await;
        let _ = state.tg_rich.answer_callback(&q.id.0, None, false).await;
        return Ok(true);
    }

    if let Some(rest) = data.strip_prefix("qdel ") {
        let mut parts = rest.split('|');
        let idx = parts.next().and_then(|s| s.parse::<usize>().ok());
        let cplay = parts.next().unwrap_or("g");
        let target_chat = if cplay == "c" {
            state.db.get_cmode(chat_id).unwrap_or(chat_id)
        } else {
            chat_id
        };
        if !state.can_control_playback(bot, target_chat, uid).await {
            let _ = state
                .tg_rich
                .answer_callback(&q.id.0, Some(&t(state, &lang, "admin_only")), true)
                .await;
            return Ok(true);
        }
        // idx 0 = currently playing; never remove it from queue alone.
        let removed = match idx {
            Some(i) if i > 0 => state.queue.remove_at(target_chat, i),
            _ => None,
        };
        if let Some(removed) = removed {
            let _ = state
                .tg_rich
                .answer_callback(&q.id.0, Some(&tf(state, &lang, "removed_track", &[&removed.title])), false)
                .await;
        } else {
            let _ = state
                .tg_rich
                .answer_callback(&q.id.0, Some(&t(state, &lang, "track_not_found")), false)
                .await;
        }
        let tracks = state.queue.list(target_chat);
        render_queue(state, &lang, chat_id, msg_id, cplay, &tracks).await;
        return Ok(true);
    }

    if let Some(cplay) = data.strip_prefix("queue_back_timer ") {
        let target_chat = if cplay == "c" {
            state.db.get_cmode(chat_id).unwrap_or(chat_id)
        } else {
            chat_id
        };
        // A queue opened from the player replaces its caption and controls.
        // Restore both so the live panel and its menu keep working.
        let is_player = state.panels.active.get(&chat_id).is_some_and(|p| p.message_id == msg_id);
        if is_player {
            state.panels.set_page(
                &state.tg_rich, &state.queue, chat_id, msg_id, None, state.db.is_autoplay(chat_id),
            ).await;
        } else if let Some(cur) = state.queue.current(target_chat) {
            let tracks = state.queue.list(target_chat);
            let text = playing_now_text(state, &lang, &cur, tracks.len().saturating_sub(1));
            let kb = inline::queue_markup(&state.i18n, &lang, cplay);
            let _ = state
                .tg_rich
                .edit_card(chat_id, msg_id, &playing_now_html(state, &lang, &cur, tracks.len().saturating_sub(1)), &text, Some(&kb))
                .await;
        }
        let _ = state.tg_rich.answer_callback(&q.id.0, None, false).await;
        return Ok(true);
    }

    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn help_pagination_matches_python_3x4_grid_and_21_categories() {
        // paginate_help_keyboard needs an AppState; test the grid math via
        // the category counts it is built from (9 music + 12 management).
        assert_eq!(MUSIC_HELPER_KEYS.len(), 9);
        assert_eq!(MANAGEMENT_MODULE_NAMES.len(), 12);
        let total = MUSIC_HELPER_KEYS.len() + MANAGEMENT_MODULE_NAMES.len();
        let rows = total.div_ceil(HELP_COLS);
        assert_eq!(rows, 7);
        assert_eq!(rows.div_ceil(HELP_ROWS_PER_PAGE), 2);
    }

    #[test]
    fn disabled_cmds_parse_add_remove() {
        assert_eq!(parse_disabled_cmds(None), Vec::<String>::new());
        assert_eq!(parse_disabled_cmds(Some("play, /Skip ,,play")), vec!["play", "skip"]);
        let (next, changed) = add_disabled_cmd(&["play".into()], "/queue");
        assert!(changed);
        assert_eq!(next, vec!["play", "queue"]);
        let (same, changed) = add_disabled_cmd(&next, "play");
        assert!(!changed);
        assert_eq!(same, next);
        let (next, changed) = remove_disabled_cmd(&next, "PLAY");
        assert!(changed);
        assert_eq!(next, vec!["queue"]);
        let (_, changed) = remove_disabled_cmd(&next, "nope");
        assert!(!changed);
    }

    #[test]
    fn speed_calc_mbps() {
        // 10 MB in 1s = 80 Mbps; 10 MB in 8s = 10 Mbps.
        assert!((mbps(10_000_000, 1.0) - 80.0).abs() < 0.001);
        assert!((mbps(10_000_000, 8.0) - 10.0).abs() < 0.001);
        assert_eq!(mbps(10_000_000, 0.0), 0.0);
        assert_eq!(mbps(0, 5.0), 0.0);
    }

    #[test]
    fn aggregate_top_sorts_and_merges() {
        let rows = vec![
            ("B song".to_string(), 2),
            ("A song".to_string(), 5),
            ("B song".to_string(), 4),
            ("  ".to_string(), 99),
            ("C song".to_string(), 0),
        ];
        assert_eq!(
            aggregate_top(rows, 2),
            vec![("B song".to_string(), 6), ("A song".to_string(), 5)]
        );
        assert!(aggregate_top(Vec::new(), 10).is_empty());
    }
}
