//! Complete Group Management Suite (parity with Python `AoiMusic/plugins/manage/`).
//!
//! Permission model (Python jaisa): public commands sabke liye, baaki
//! chat-admin/owner/sudo (`can_moderate`), remote-mod (`rban` family) aur
//! `lockdown` sirf owner/sudo. PM me `/connect <chat_id>` ke baad manage
//! commands connected group par chalte hain, replies PM me aate hain.
//! Settings keys `notes/plan.md` convention se hain; enforcement
//! (welcome/blacklist/flood watchers etc.) router/group-D side hai.

use crate::core::AppState;
use crate::utils::premium_emoji::{escape_html, pe, to_small_caps};
use crate::utils::rich_msg::{format_lang, rich_table};
use chrono::{Duration, Utc};
use std::collections::BTreeMap;
use std::sync::Arc;
use teloxide::net::Download;
use teloxide::prelude::*;
use teloxide::types::{
    ChatId, ChatKind, ChatMemberStatus, ChatPermissions, FileId, InputFile, MessageId, ParseMode,
    Recipient, ReplyParameters, UserId,
};

pub const LOCK_TYPES: &[&str] = &[
    "all", "msg", "media", "sticker", "gif", "game", "inline", "url", "photo",
    "video", "audio", "voice", "document", "forward", "bot", "command", "emoji",
    "text", "poll", "contact", "location",
];

/// Har manage command jo ye handler claim karta hai. Iske bahar ka command
/// `Ok(false)` se fall-through hota hai (silent), andar wala hamesha reply
/// deta hai — usage, denial ya result.
const ALL_MANAGE_CMDS: &[&str] = &[
    // admins
    "promote", "fullpromote", "lowpromote", "demote", "title", "settitle",
    "admintag", "settag", "admins", "staff", "bots", "pin", "unpin", "pinned",
    "invitelink", "setgtitle", "setdesc", "setdescription", "setgpic",
    "delgpic", "setsticker",
    // bans / mute / warns
    "ban", "sban", "tban", "unban", "kick", "kickme", "rban", "runban",
    "rkick", "rmute", "runmute", "mute", "tmute", "tempmute", "unmute",
    "warn", "dwarn", "warns", "resetwarn", "resetwarns", "warnlimit",
    "strongwarn",
    // blacklists / locks / security / purge
    "blacklist", "addblacklist", "unblacklist", "blacklistmode", "blsticker",
    "addblsticker", "unblsticker", "rmblsticker", "blstickermode",
    "locktypes", "lock", "unlock", "locks", "nightmode", "rmnight",
    "setflood", "setfloodmode", "flood", "biolink", "biofree", "biounfree",
    "biofreelist", "antiedit", "abuse", "abusestats", "nsfw", "nsfwfree",
    "nsfwunfree", "nsfwlist", "autodemote", "setautodemote", "cleanblue",
    "ignoreblue", "unignoreblue", "listblue", "lockdown", "del", "purge",
    "mediadelete", "setmediadelay", "mediastatus", "msgdelete",
    "setmsgdelay", "msgstatus",
    // notes / filters / rules / welcome / group tools / afk
    "rules", "setrules", "clearrules", "save", "get", "notes", "saved",
    "clear", "removeallnotes", "filter", "filters", "stopfilter",
    "delfilter", "removeallfilters", "welcome", "goodbye", "setwelcome",
    "setgoodbye", "resetwelcome", "resetgoodbye", "cleanwelcome",
    "cleanservice", "welcomemute", "joinrequest", "approve", "unapprove",
    "approved", "approval", "unapproveall", "reports", "report", "tagall",
    "all", "mentionall", "canceltag", "tagoff", "setlog", "unsetlog",
    "logchannel", "connect", "disconnect", "connection", "export", "import",
    "id", "info", "afk",
];

/// Python me bina admin check wale (U) commands.
const PUBLIC_CMDS: &[&str] = &[
    "admins", "staff", "bots", "pinned", "kickme", "warns", "blacklist",
    "blsticker", "locktypes", "locks", "flood", "biofreelist", "abusestats",
    "nsfwlist", "listblue", "mediastatus", "msgstatus", "rules", "get",
    "notes", "saved", "filters", "approved", "approval", "report",
    "logchannel", "disconnect", "connection", "id", "info", "afk",
    // connect ke andar target-group admin check hota hai.
    "connect",
];

const SUDO_ONLY_CMDS: &[&str] = &["rban", "runban", "rkick", "rmute", "runmute", "lockdown"];

// ── Pure helpers (unit-tested) ──────────────────────────────────────────────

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

pub fn parse_on_off(args: &str) -> Option<bool> {
    match args.trim().to_ascii_lowercase().as_str() {
        "on" | "enable" | "enabled" | "yes" | "true" | "1" => Some(true),
        "off" | "disable" | "disabled" | "no" | "false" | "0" => Some(false),
        _ => None,
    }
}

/// Punishment mode validate karo; `allowed` ke bahar ka value reject.
pub fn parse_mode<'a>(args: &str, allowed: &[&'a str]) -> Option<&'a str> {
    let v = args.trim().to_ascii_lowercase();
    allowed.iter().copied().find(|m| *m == v)
}

pub fn parse_csv(value: Option<&str>) -> Vec<String> {
    value
        .unwrap_or("")
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

/// CSV setting me item add; (nayi value, added?) return.
pub fn csv_add(current: Option<&str>, item: &str) -> (String, bool) {
    let mut items = parse_csv(current);
    if items.iter().any(|i| i.eq_ignore_ascii_case(item)) {
        return (items.join(","), false);
    }
    items.push(item.to_string());
    (items.join(","), true)
}

/// CSV setting se item remove; (nayi value, removed?) return.
pub fn csv_remove(current: Option<&str>, item: &str) -> (String, bool) {
    let items = parse_csv(current);
    let kept: Vec<String> = items
        .iter()
        .filter(|i| !i.eq_ignore_ascii_case(item))
        .cloned()
        .collect();
    let removed = kept.len() != items.len();
    (kept.join(","), removed)
}

pub fn mention_html(user_id: u64, name: &str, fallback: &str) -> String {
    let label = if name.trim().is_empty() { fallback } else { name.trim() };
    format!("<a href=\"tg://user?id={user_id}\">{}</a>", escape_html(label))
}

/// Media note encoding: `\x01media:<type>:<file_id>\n<caption>`.
/// Plain-text notes is prefix se kabhi shuru nahi hote (control char).
const MEDIA_NOTE_PREFIX: &str = "\u{1}media:";

pub fn encode_media_note(kind: &str, file_id: &str, caption: &str) -> String {
    format!("{MEDIA_NOTE_PREFIX}{kind}:{file_id}\n{caption}")
}

/// (kind, file_id, caption) — plain text note par None.
pub fn decode_media_note(content: &str) -> Option<(String, String, String)> {
    let rest = content.strip_prefix(MEDIA_NOTE_PREFIX)?;
    let (head, caption) = rest.split_once('\n').unwrap_or((rest, ""));
    let (kind, file_id) = head.split_once(':')?;
    if kind.is_empty() || file_id.is_empty() {
        return None;
    }
    Some((kind.to_string(), file_id.to_string(), caption.to_string()))
}

/// Purge ke liye message-id range (inclusive), ulta range khaali.
pub fn purge_id_range(from: i32, to: i32) -> Vec<i32> {
    if from > to {
        return Vec::new();
    }
    (from..=to).collect()
}

/// Export/import backup ka shape. Python export ke purane keys
/// (`welcome` string, notes sirf naam ki list) bhi parse hote hain.
#[derive(Debug, Default, PartialEq)]
pub struct ExportData {
    pub chat_id: i64,
    pub settings: BTreeMap<String, String>,
    pub notes: BTreeMap<String, String>,
    pub filters: BTreeMap<String, String>,
    pub rules: Option<String>,
    pub locks: Vec<String>,
    pub blacklist: Vec<String>,
}

pub fn build_export_json(data: &ExportData) -> String {
    serde_json::json!({
        "aoi_backup": 1,
        "chat_id": data.chat_id,
        "settings": data.settings,
        "notes": data.notes,
        "filters": data.filters,
        "rules": data.rules,
        "locks": data.locks,
        "blacklist": data.blacklist,
    })
    .to_string()
}

fn json_string_map(v: Option<&serde_json::Value>) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    if let Some(obj) = v.and_then(|x| x.as_object()) {
        for (k, val) in obj {
            match val {
                serde_json::Value::String(s) => {
                    out.insert(k.clone(), s.clone());
                }
                serde_json::Value::Bool(b) => {
                    out.insert(k.clone(), if *b { "1" } else { "0" }.to_string());
                }
                serde_json::Value::Number(n) => {
                    out.insert(k.clone(), n.to_string());
                }
                _ => {}
            }
        }
    }
    out
}

fn json_string_list(v: Option<&serde_json::Value>) -> Vec<String> {
    v.and_then(|x| x.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(|s| s.to_string()))
                .collect()
        })
        .unwrap_or_default()
}

pub fn parse_export_json(raw: &str) -> Option<ExportData> {
    let v: serde_json::Value = serde_json::from_str(raw).ok()?;
    let obj = v.as_object()?;
    let mut data = ExportData {
        chat_id: obj.get("chat_id").and_then(|x| x.as_i64()).unwrap_or(0),
        settings: json_string_map(obj.get("settings")),
        // Python export me notes sirf naamon ki list thi — content nahi hai,
        // to wo naam import nahi honge (khaali note banana fake hoga).
        notes: json_string_map(obj.get("notes")),
        filters: json_string_map(obj.get("filters")),
        rules: obj
            .get("rules")
            .and_then(|x| x.as_str())
            .map(|s| s.to_string()),
        locks: json_string_list(obj.get("locks")),
        blacklist: {
            let mut b = json_string_list(obj.get("blacklist"));
            if b.is_empty() {
                b = json_string_list(obj.get("blacklists"));
            }
            b
        },
    };
    // Python welcome/goodbye templates top-level strings the.
    for (key, setting) in [("welcome", "welcome_text"), ("goodbye", "goodbye_text")] {
        if let Some(text) = obj.get(key).and_then(|x| x.as_str()) {
            data.settings
                .entry(setting.to_string())
                .or_insert_with(|| text.to_string());
        }
    }
    Some(data)
}

// ── Async helpers ───────────────────────────────────────────────────────────

/// i18n shortcut: `state.i18n.get(lang, key)`.
fn tr(state: &Arc<AppState>, lang: &str, key: &str) -> String {
    state.i18n.get(lang, key)
}

/// i18n shortcut with `{0}`/`{1}` placeholders via `format_lang`.
fn trf(state: &Arc<AppState>, lang: &str, key: &str, args: &[&str]) -> String {
    format_lang(&state.i18n.get(lang, key), args)
}

async fn say(bot: &Bot, chat: ChatId, text: String) -> ResponseResult<()> {
    bot.send_message(chat, text).parse_mode(ParseMode::Html).await?;
    Ok(())
}

async fn usage(
    bot: &Bot,
    chat: ChatId,
    state: &Arc<AppState>,
    lang: &str,
    text: &str,
) -> ResponseResult<bool> {
    say(bot, chat, trf(state, lang, "manage_usage", &[&escape_html(text)])).await?;
    Ok(true)
}

/// Mod action ko set kiye hue log channel par bhejo (agar set hai).
async fn log_action(bot: &Bot, state: &Arc<AppState>, chat_id: i64, text: &str) {
    let log_chat = state.db.setting_i64(chat_id, "log_channel", 0);
    if log_chat != 0 {
        let lang = state.db.get_lang(chat_id).await;
        if let Err(e) = bot
            .send_message(
                ChatId(log_chat),
                trf(state, &lang, "manage_mod_log", &[&chat_id.to_string(), text]),
            )
            .parse_mode(ParseMode::Html)
            .await {
            tracing::warn!("Moderation log delivery to {log_chat} failed: {e}");
        }
    }
}

/// Target user resolve: reply > numeric id > @username (get_chat).
/// Return (user_id, bacha hua args text — reason/title/duration ke liye).
async fn resolve_target(bot: &Bot, msg: &Message, args: &str) -> Option<(UserId, String)> {
    if let Some(reply) = msg.reply_to_message() {
        if let Some(u) = reply.from.as_ref() {
            return Some((u.id, args.trim().to_string()));
        }
    }
    let mut split = args.trim().splitn(2, char::is_whitespace);
    let first = split.next()?.trim();
    let rest = split.next().unwrap_or("").trim().to_string();
    if let Ok(id) = first.parse::<u64>() {
        if id != 0 {
            return Some((UserId(id), rest));
        }
        return None;
    }
    if let Some(name) = first.strip_prefix('@') {
        if !name.is_empty() {
            if let Ok(chat) = bot
                .get_chat(Recipient::ChannelUsername(format!("@{name}")))
                .await
            {
                if chat.id.0 > 0 {
                    return Some((UserId(chat.id.0 as u64), rest));
                }
            }
        }
    }
    None
}

/// Reply message se media note content banao (type + file_id + caption),
/// warna reply ka text. Kuch na mile to None.
fn reply_note_content(msg: &Message) -> Option<String> {
    let reply = msg.reply_to_message()?;
    let caption = reply.caption().unwrap_or("");
    let media: Option<(&str, FileId)> = if let Some(photos) = reply.photo() {
        photos.last().map(|p| ("photo", p.file.id.clone()))
    } else if let Some(v) = reply.video() {
        Some(("video", v.file.id.clone()))
    } else if let Some(a) = reply.animation() {
        Some(("animation", a.file.id.clone()))
    } else if let Some(d) = reply.document() {
        Some(("document", d.file.id.clone()))
    } else if let Some(a) = reply.audio() {
        Some(("audio", a.file.id.clone()))
    } else if let Some(v) = reply.voice() {
        Some(("voice", v.file.id.clone()))
    } else if let Some(v) = reply.video_note() {
        Some(("video_note", v.file.id.clone()))
    } else if let Some(s) = reply.sticker() {
        Some(("sticker", s.file.id.clone()))
    } else {
        None
    };
    if let Some((kind, file_id)) = media {
        return Some(encode_media_note(kind, &file_id.0, caption));
    }
    reply.text().map(|t| t.to_string())
}

/// Saved note bhejo — media note file_id se, warna plain text.
async fn send_note(
    bot: &Bot,
    chat: ChatId,
    state: &Arc<AppState>,
    lang: &str,
    content: &str,
) -> ResponseResult<()> {
    if let Some((kind, file_id, caption)) = decode_media_note(content) {
        let file = InputFile::file_id(FileId(file_id));
        let cap = if caption.is_empty() { None } else { Some(caption) };
        let sent = match kind.as_str() {
            "photo" => bot.send_photo(chat, file).caption(cap.unwrap_or_default()).parse_mode(ParseMode::Html).await.map(|_| ()),
            "video" => bot.send_video(chat, file).caption(cap.unwrap_or_default()).parse_mode(ParseMode::Html).await.map(|_| ()),
            "animation" => bot.send_animation(chat, file).caption(cap.unwrap_or_default()).parse_mode(ParseMode::Html).await.map(|_| ()),
            "document" => bot.send_document(chat, file).caption(cap.unwrap_or_default()).parse_mode(ParseMode::Html).await.map(|_| ()),
            "audio" => bot.send_audio(chat, file).caption(cap.unwrap_or_default()).parse_mode(ParseMode::Html).await.map(|_| ()),
            "voice" => bot.send_voice(chat, file).caption(cap.unwrap_or_default()).parse_mode(ParseMode::Html).await.map(|_| ()),
            "video_note" => bot.send_video_note(chat, file).await.map(|_| ()),
            "sticker" => bot.send_sticker(chat, file).await.map(|_| ()),
            _ => {
                return say(
                    bot,
                    chat,
                    trf(state, lang, "manage_unknown_media_type", &[&escape_html(&kind)]),
                )
                .await;
            }
        };
        match sent {
            Ok(()) => return Ok(()),
            Err(e) => {
                return say(
                    bot,
                    chat,
                    trf(state, lang, "manage_saved_media_failed", &[&escape_html(&e.to_string())]),
                )
                .await;
            }
        }
    }
    say(bot, chat, escape_html(content)).await
}

fn default_chat_permissions() -> ChatPermissions {
    ChatPermissions::SEND_MESSAGES
        | ChatPermissions::SEND_POLLS
        | ChatPermissions::SEND_OTHER_MESSAGES
        | ChatPermissions::ADD_WEB_PAGE_PREVIEWS
        | ChatPermissions::INVITE_USERS
        | ChatPermissions::SEND_MEDIA_MESSAGES
}

/// Nightmode/lockdown ON par current permissions save karke sab band karo;
/// OFF par saved (ya default) permissions wapas.
async fn set_chat_lockdown_perms(
    bot: &Bot,
    state: &Arc<AppState>,
    chat_id: i64,
    target: ChatId,
    key: &str,
    on: bool,
) -> Result<(), String> {
    if on {
        if let Ok(chat) = bot.get_chat(target).await {
            if let Some(perms) = chat.permissions() {
                state
                    .db
                    .set_setting(chat_id, &format!("{key}_prev_perms"), &perms.bits().to_string());
            }
        }
        bot.set_chat_permissions(target, ChatPermissions::empty())
            .await
            .map_err(|e| e.to_string())?;
    } else {
        let prev = state
            .db
            .setting_i64(chat_id, &format!("{key}_prev_perms"), -1);
        let perms = if prev >= 0 {
            ChatPermissions::from_bits_truncate(prev as u16)
        } else {
            default_chat_permissions()
        };
        bot.set_chat_permissions(target, perms)
            .await
            .map_err(|e| e.to_string())?;
        state.db.del_setting(chat_id, &format!("{key}_prev_perms"));
    }
    Ok(())
}

/// on/off toggle command ka common flow; bina arg ke status.
async fn handle_toggle(
    bot: &Bot,
    reply_chat: ChatId,
    state: &Arc<AppState>,
    lang: &str,
    chat_id: i64,
    key: &str,
    label: &str,
    args: &str,
    default: bool,
) -> ResponseResult<bool> {
    if args.trim().is_empty() {
        let cur = state.db.setting_bool(chat_id, key, default);
        say(
            bot,
            reply_chat,
            format!(
                "{} {}",
                pe("CHECK"),
                trf(
                    state,
                    lang,
                    "manage_toggle_status",
                    &[label, &tr(state, lang, if cur { "manage_on" } else { "manage_off" })],
                )
            ),
        )
        .await?;
        return Ok(true);
    }
    match parse_on_off(args) {
        Some(on) => {
            state.db.set_setting(chat_id, key, if on { "1" } else { "0" });
            say(
                bot,
                reply_chat,
                format!(
                "{} {}",
                pe("CHECK_CIRCLE"),
                trf(
                    state,
                    lang,
                    "manage_toggle_set",
                    &[label, &tr(state, lang, if on { "manage_on" } else { "manage_off" })],
                )
            ),
            )
            .await?;
            Ok(true)
        }
        None => {
            usage(
                bot,
                reply_chat,
                state,
                lang,
                &trf(state, lang, "manage_usage_toggle", &[label]),
            )
            .await
        }
    }
}

/// Mode setting (blacklistmode/strongwarn/…) ka common flow.
async fn handle_mode(
    bot: &Bot,
    reply_chat: ChatId,
    state: &Arc<AppState>,
    lang: &str,
    chat_id: i64,
    key: &str,
    label: &str,
    args: &str,
    allowed: &[&str],
    default: &str,
) -> ResponseResult<bool> {
    if args.trim().is_empty() {
        let cur = state.db.get_setting(chat_id, key).unwrap_or_else(|| default.to_string());
        say(
            bot,
            reply_chat,
            format!(
                "{} {}",
                pe("CHECK"),
                trf(
                    state,
                    lang,
                    "manage_mode_status",
                    &[label, &escape_html(&cur), &allowed.join(" | ")],
                )
            ),
        )
        .await?;
        return Ok(true);
    }
    match parse_mode(args, allowed) {
        Some(mode) => {
            state.db.set_setting(chat_id, key, mode);
            say(
                bot,
                reply_chat,
                format!(
                "{} {}",
                pe("CHECK_CIRCLE"),
                trf(state, lang, "manage_mode_set", &[label, mode])
            ),
            )
            .await?;
            Ok(true)
        }
        None => {
            usage(
                bot,
                reply_chat,
                state,
                lang,
                &trf(state, lang, "manage_usage_mode", &[label, &allowed.join("|")]),
            )
            .await
        }
    }
}

/// Lambi list ko Telegram ke 4096-char limit ke andar rakho.
fn truncate_lines(
    state: &Arc<AppState>,
    lang: &str,
    lines: &[String],
    header: &str,
) -> String {
    let mut out = header.to_string();
    for line in lines {
        if out.len() + line.len() + 1 > 3900 {
            out.push_str(&tr(state, lang, "manage_list_truncated"));
            break;
        }
        out.push('\n');
        out.push_str(line);
    }
    out
}

// ── Main handler ────────────────────────────────────────────────────────────

pub async fn handle_manage_command(
    bot: &Bot,
    msg: &Message,
    state: &Arc<AppState>,
    cmd: &str,
    args: &str,
) -> ResponseResult<bool> {
    if !ALL_MANAGE_CMDS.contains(&cmd) {
        return Ok(false);
    }
    let reply_chat = msg.chat.id;
    let raw_chat_id = msg.chat.id.0;
    let uid = msg.from.as_ref().map(|u| u.id.0).unwrap_or(0);
    let is_private = matches!(msg.chat.kind, ChatKind::Private(_));

    // PM connect: private chat me connected group hi effective target hai
    // (connect/disconnect/connection/afk/info khud PM par rehte hain).
    let connected: Option<i64> = if is_private {
        state
            .db
            .get_setting(0, &format!("connect:{uid}"))
            .and_then(|v| v.parse().ok())
    } else {
        None
    };
    let chat_id: i64 = match (is_private, connected) {
        (true, Some(target))
            if !matches!(cmd, "connect" | "disconnect" | "connection" | "afk" | "info" | "id") =>
        {
            target
        }
        _ => raw_chat_id,
    };
    let target_chat = ChatId(chat_id);
    let via_connect = chat_id != raw_chat_id;
    // Replies user jis chat me hai (PM connect me PM) usi ki language me;
    // group/log-channel me jaane wale messages group ki language me.
    let lang = state.db.get_lang(raw_chat_id).await;
    let group_lang = if chat_id == raw_chat_id {
        lang.clone()
    } else {
        state.db.get_lang(chat_id).await
    };

    // Permission gate.
    if SUDO_ONLY_CMDS.contains(&cmd) {
        if !state.is_owner_or_sudo(uid) {
            say(bot, reply_chat, tr(state, &lang, "sudo_only")).await?;
            return Ok(true);
        }
    } else if !PUBLIC_CMDS.contains(&cmd) {
        if is_private && connected.is_none() && !state.is_owner_or_sudo(uid) {
            say(
                bot,
                reply_chat,
                tr(state, &lang, "manage_pm_connect_hint"),
            )
            .await?;
            return Ok(true);
        }
        if !state.can_moderate(bot, chat_id, uid).await {
            say(bot, reply_chat, tr(state, &lang, "admin_only")).await?;
            return Ok(true);
        }
    }

    match cmd {
        // ── Admin tools ──
        "promote" | "fullpromote" | "lowpromote" => {
            let Some((target, rest)) = resolve_target(bot, msg, args).await else {
                return usage(
                    bot,
                    reply_chat,
                    state,
                    &lang,
                    &trf(state, &lang, "manage_usage_promote", &[cmd]),
                )
                .await;
            };
            let full = cmd == "fullpromote";
            let res = bot
                .promote_chat_member(target_chat, target)
                .can_delete_messages(true)
                .can_manage_video_chats(true)
                .can_invite_users(true)
                .can_pin_messages(cmd != "lowpromote")
                .can_restrict_members(cmd != "lowpromote")
                .can_promote_members(full)
                .await;
            match res {
                Ok(_) => {
                    let mut note = String::new();
                    if !rest.is_empty() {
                        let title: String = rest.chars().take(16).collect();
                        match bot
                            .set_chat_administrator_custom_title(target_chat, target, title.clone())
                            .await
                        {
                            Ok(_) => {
                                note = trf(state, &lang, "manage_title_note", &[&escape_html(&title)])
                            }
                            Err(e) => {
                                note = trf(
                                    state,
                                    &lang,
                                    "manage_title_note_failed",
                                    &[&escape_html(&e.to_string())],
                                )
                            }
                        }
                    }
                    say(
                        bot,
                        reply_chat,
                        format!(
                            "{} {}",
                            pe("CHECK_CIRCLE"),
                            trf(
                                state,
                                &lang,
                                "manage_promoted",
                                &[&target.0.to_string(), cmd, &note],
                            )
                        ),
                    )
                    .await?;
                    log_action(
                        bot,
                        state,
                        chat_id,
                        &trf(
                            state,
                            &group_lang,
                            "manage_log_promoted",
                            &[&target.0.to_string(), cmd, &uid.to_string()],
                        ),
                    )
                    .await;
                }
                Err(e) => {
                    say(bot, reply_chat, trf(state, &lang, "manage_promote_failed", &[&escape_html(&e.to_string())])).await?;
                }
            }
        }
        "demote" => {
            let Some((target, _)) = resolve_target(bot, msg, args).await else {
                return usage(
                    bot,
                    reply_chat,
                    state,
                    &lang,
                    &trf(state, &lang, "manage_usage_user_reply", &["demote"]),
                )
                .await;
            };
            let res = bot
                .promote_chat_member(target_chat, target)
                .can_delete_messages(false)
                .can_manage_video_chats(false)
                .can_invite_users(false)
                .can_pin_messages(false)
                .can_restrict_members(false)
                .can_promote_members(false)
                .await;
            match res {
                Ok(_) => {
                    say(
                        bot,
                        reply_chat,
                        format!(
                            "{} {}",
                            pe("CHECK_CIRCLE"),
                            trf(state, &lang, "manage_demoted", &[&target.0.to_string()])
                        ),
                    )
                    .await?;
                    log_action(
                        bot,
                        state,
                        chat_id,
                        &trf(
                            state,
                            &group_lang,
                            "manage_log_demoted",
                            &[&target.0.to_string(), &uid.to_string()],
                        ),
                    )
                    .await;
                }
                Err(e) => {
                    say(bot, reply_chat, trf(state, &lang, "manage_demote_failed", &[&escape_html(&e.to_string())])).await?;
                }
            }
        }
        "title" | "settitle" | "admintag" | "settag" => {
            let Some((target, rest)) = resolve_target(bot, msg, args).await else {
                return usage(
                    bot,
                    reply_chat,
                    state,
                    &lang,
                    &trf(state, &lang, "manage_usage_title", &[cmd]),
                )
                .await;
            };
            if rest.is_empty() {
                return usage(
                    bot,
                    reply_chat,
                    state,
                    &lang,
                    &trf(state, &lang, "manage_usage_title", &[cmd]),
                )
                .await;
            }
            let title: String = rest.chars().take(16).collect();
            match bot
                .set_chat_administrator_custom_title(target_chat, target, title.clone())
                .await
            {
                Ok(_) => {
                    say(bot, reply_chat, format!("{} {}", pe("CHECK_CIRCLE"), trf(state, &lang, "manage_title_set", &[&target.0.to_string(), &escape_html(&title)]))).await?;
                }
                Err(e) => {
                    say(bot, reply_chat, trf(state, &lang, "manage_title_set_failed", &[&escape_html(&e.to_string())])).await?;
                }
            }
        }
        "admins" | "staff" => {
            match bot.get_chat_administrators(target_chat).await {
                Ok(members) => {
                    let mut lines: Vec<String> = Vec::new();
                    for m in members.iter().filter(|m| m.status() == ChatMemberStatus::Owner) {
                        lines.push(format!(
                            "👑 {} (<code>{}</code>)",
                            mention_html(
                                m.user.id.0,
                                &m.user.full_name(),
                                &tr(state, &lang, "manage_user_label"),
                            ),
                            m.user.id.0
                        ));
                    }
                    for m in members.iter().filter(|m| m.status() != ChatMemberStatus::Owner) {
                        let title = m
                            .custom_title()
                            .map(|t| format!(" — {}", escape_html(t)))
                            .unwrap_or_default();
                        let bot_mark = if m.user.is_bot { " 🤖" } else { "" };
                        lines.push(format!(
                            "• {} (<code>{}</code>){title}{bot_mark}",
                            mention_html(
                                m.user.id.0,
                                &m.user.full_name(),
                                &tr(state, &lang, "manage_user_label"),
                            ),
                            m.user.id.0
                        ));
                    }
                    let header = trf(
                        state,
                        &lang,
                        "manage_list_header",
                        &[
                            &to_small_caps(&tr(state, &lang, "manage_title_admins")),
                            &members.len().to_string(),
                        ],
                    );
                    say(bot, reply_chat, truncate_lines(state, &lang, &lines, &header)).await?;
                }
                Err(e) => {
                    say(bot, reply_chat, trf(state, &lang, "manage_admin_list_failed", &[&escape_html(&e.to_string())])).await?;
                }
            }
        }
        "bots" => {
            // Bot API poori member list nahi deta — sirf admin bots dikh sakte hain.
            match bot.get_chat_administrators(target_chat).await {
                Ok(members) => {
                    let bots: Vec<String> = members
                        .iter()
                        .filter(|m| m.user.is_bot)
                        .map(|m| {
                            let uname = m
                                .user
                                .username
                                .as_ref()
                                .map(|u| format!(" (@{})", escape_html(u)))
                                .unwrap_or_default();
                            format!("🤖 {} (<code>{}</code>){uname}", escape_html(&m.user.full_name()), m.user.id.0)
                        })
                        .collect();
                    let header = trf(
                        state,
                        &lang,
                        "manage_bots_header",
                        &[&to_small_caps(&tr(state, &lang, "manage_title_bots"))],
                    );
                    let text = if bots.is_empty() {
                        format!("{header}\n{}", tr(state, &lang, "manage_no_admin_bots"))
                    } else {
                        truncate_lines(state, &lang, &bots, &header)
                    };
                    say(bot, reply_chat, text).await?;
                }
                Err(e) => {
                    say(bot, reply_chat, trf(state, &lang, "manage_bot_list_failed", &[&escape_html(&e.to_string())])).await?;
                }
            }
        }
        "pin" => {
            if via_connect {
                say(bot, reply_chat, tr(state, &lang, "manage_pin_pm_hint")).await?;
                return Ok(true);
            }
            let Some(reply) = msg.reply_to_message() else {
                return usage(bot, reply_chat, state, &lang, &tr(state, &lang, "manage_usage_pin")).await;
            };
            let loud = args
                .split_whitespace()
                .any(|t| matches!(t.to_ascii_lowercase().as_str(), "loud" | "notify" | "violent"));
            match bot
                .pin_chat_message(target_chat, reply.id)
                .disable_notification(!loud)
                .await
            {
                Ok(_) => {
                    say(bot, reply_chat, format!("{} {}", pe("CHECK_CIRCLE"), trf(state, &lang, "manage_pinned", &[&if loud { tr(state, &lang, "manage_pinned_loud") } else { String::new() }]))).await?;
                }
                Err(e) => {
                    say(bot, reply_chat, trf(state, &lang, "manage_pin_failed", &[&escape_html(&e.to_string())])).await?;
                }
            }
        }
        "unpin" => {
            let all = args.trim().eq_ignore_ascii_case("all");
            let res = if all {
                bot.unpin_all_chat_messages(target_chat).await
            } else if let Some(reply) = msg.reply_to_message().filter(|_| !via_connect) {
                bot.unpin_chat_message(target_chat).message_id(reply.id).await
            } else {
                bot.unpin_chat_message(target_chat).await
            };
            match res {
                Ok(_) => {
                    say(bot, reply_chat, format!("{} {}", pe("CHECK_CIRCLE"), tr(state, &lang, if all { "manage_unpinned_all" } else { "manage_unpinned" }))).await?;
                }
                Err(e) => {
                    say(bot, reply_chat, trf(state, &lang, "manage_unpin_failed", &[&escape_html(&e.to_string())])).await?;
                }
            }
        }
        "pinned" => {
            match bot.get_chat(target_chat).await {
                Ok(chat) => match chat.pinned_message {
                    Some(pinned) => {
                        let preview = pinned
                            .text()
                            .or_else(|| pinned.caption())
                            .map(|t| {
                                let short: String = t.chars().take(300).collect();
                                escape_html(&short)
                            })
                            .unwrap_or_else(|| tr(state, &lang, "manage_media_message"));
                        let link = if chat_id < -1_000_000_000_000 {
                            format!(
                                "\nhttps://t.me/c/{}/{}",
                                chat_id.to_string().trim_start_matches("-100"),
                                pinned.id.0
                            )
                        } else {
                            String::new()
                        };
                        say(bot, reply_chat, trf(state, &lang, "manage_pinned_message", &[&pinned.id.0.to_string(), &preview, &link])).await?;
                    }
                    None => {
                        say(bot, reply_chat, tr(state, &lang, "manage_no_pinned")).await?;
                    }
                },
                Err(e) => {
                    say(bot, reply_chat, trf(state, &lang, "manage_pinned_failed", &[&escape_html(&e.to_string())])).await?;
                }
            }
        }
        "invitelink" => {
            // create_chat_invite_link primary link revoke NAHI karta
            // (export_chat_invite_link karta hai).
            match bot.create_chat_invite_link(target_chat).await {
                Ok(link) => {
                    say(bot, reply_chat, trf(state, &lang, "manage_invite_link", &[&escape_html(&link.invite_link)])).await?;
                }
                Err(e) => {
                    say(bot, reply_chat, trf(state, &lang, "manage_invite_link_failed", &[&escape_html(&e.to_string())])).await?;
                }
            }
        }
        "setgtitle" => {
            let title = args.trim();
            if title.is_empty() {
                return usage(bot, reply_chat, state, &lang, &tr(state, &lang, "manage_usage_setgtitle")).await;
            }
            let title: String = title.chars().take(128).collect();
            match bot.set_chat_title(target_chat, title.clone()).await {
                Ok(_) => {
                    say(bot, reply_chat, format!("{} {}", pe("CHECK_CIRCLE"), trf(state, &lang, "manage_group_title_set", &[&escape_html(&title)]))).await?;
                }
                Err(e) => {
                    say(bot, reply_chat, trf(state, &lang, "manage_group_title_failed", &[&escape_html(&e.to_string())])).await?;
                }
            }
        }
        "setdesc" | "setdescription" => {
            let desc = args.trim();
            if desc.is_empty() {
                return usage(bot, reply_chat, state, &lang, &trf(state, &lang, "manage_usage_setdesc", &[cmd])).await;
            }
            let desc = if desc.eq_ignore_ascii_case("clear") { "" } else { desc };
            let desc: String = desc.chars().take(255).collect();
            match bot.set_chat_description(target_chat).description(desc).await {
                Ok(_) => {
                    say(bot, reply_chat, format!("{} {}", pe("CHECK_CIRCLE"), tr(state, &lang, "manage_group_desc_updated"))).await?;
                }
                Err(e) => {
                    say(bot, reply_chat, trf(state, &lang, "manage_group_desc_failed", &[&escape_html(&e.to_string())])).await?;
                }
            }
        }
        "setgpic" => {
            let Some(photo) = msg
                .reply_to_message()
                .and_then(|r| r.photo())
                .and_then(|p| p.last())
            else {
                return usage(bot, reply_chat, state, &lang, &tr(state, &lang, "manage_usage_setgpic")).await;
            };
            // setChatPhoto file_id reuse accept nahi karta — bytes download karke upload karo.
            let downloaded = async {
                let file = bot.get_file(photo.file.id.clone()).await?;
                let mut bytes: Vec<u8> = Vec::new();
                bot.download_file(&file.path, &mut bytes).await?;
                Ok::<Vec<u8>, teloxide::RequestError>(bytes)
            }
            .await;
            match downloaded {
                Ok(bytes) => {
                    match bot
                        .set_chat_photo(target_chat, InputFile::memory(bytes).file_name("group.jpg"))
                        .await
                    {
                        Ok(_) => {
                            say(bot, reply_chat, format!("{} {}", pe("CHECK_CIRCLE"), tr(state, &lang, "manage_group_photo_updated"))).await?;
                        }
                        Err(e) => {
                            say(bot, reply_chat, trf(state, &lang, "manage_group_photo_set_failed", &[&escape_html(&e.to_string())])).await?;
                        }
                    }
                }
                Err(e) => {
                    say(bot, reply_chat, trf(state, &lang, "manage_photo_download_failed", &[&escape_html(&e.to_string())])).await?;
                }
            }
        }
        "delgpic" => {
            match bot.delete_chat_photo(target_chat).await {
                Ok(_) => {
                    say(bot, reply_chat, format!("{} {}", pe("CHECK_CIRCLE"), tr(state, &lang, "manage_group_photo_removed"))).await?;
                }
                Err(e) => {
                    say(bot, reply_chat, trf(state, &lang, "manage_photo_remove_failed", &[&escape_html(&e.to_string())])).await?;
                }
            }
        }
        "setsticker" => {
            let set_name = msg
                .reply_to_message()
                .and_then(|r| r.sticker())
                .and_then(|s| s.set_name.clone())
                .or_else(|| {
                    let a = args.trim();
                    if a.is_empty() { None } else { Some(a.to_string()) }
                });
            let Some(set_name) = set_name else {
                return usage(bot, reply_chat, state, &lang, &tr(state, &lang, "manage_usage_setsticker")).await;
            };
            match bot.set_chat_sticker_set(target_chat, set_name.clone()).await {
                Ok(_) => {
                    say(bot, reply_chat, format!("{} {}", pe("CHECK_CIRCLE"), trf(state, &lang, "manage_sticker_set_set", &[&escape_html(&set_name)]))).await?;
                }
                Err(e) => {
                    say(
                        bot,
                        reply_chat,
                        trf(
                            state,
                            &lang,
                            "manage_sticker_set_failed",
                            &[&escape_html(&set_name), &escape_html(&e.to_string())],
                        ),
                    )
                    .await?;
                }
            }
        }

        // ── Bans & kicks ──
        "ban" | "sban" | "tban" => {
            let Some((target, rest)) = resolve_target(bot, msg, args).await else {
                if cmd == "sban" {
                    let _ = bot.delete_message(reply_chat, msg.id).await;
                }
                return usage(
                    bot,
                    reply_chat,
                    state,
                    &lang,
                    &trf(
                        state,
                        &lang,
                        "manage_usage_ban",
                        &[
                            cmd,
                            &tr(
                                state,
                                &lang,
                                if cmd == "tban" {
                                    "manage_usage_tban_suffix"
                                } else {
                                    "manage_usage_reason_suffix"
                                },
                            ),
                        ],
                    ),
                )
                .await;
            };
            let mut req = bot.ban_chat_member(target_chat, target);
            let mut reason = rest.clone();
            if cmd == "tban" {
                let Some(secs) = rest.split_whitespace().find_map(parse_duration_secs) else {
                    return usage(bot, reply_chat, state, &lang, &tr(state, &lang, "manage_usage_tban")).await;
                };
                req = req.until_date(Utc::now() + Duration::seconds(secs));
                reason = rest
                    .split_whitespace()
                    .filter(|t| parse_duration_secs(t).is_none())
                    .collect::<Vec<_>>()
                    .join(" ");
            }
            match req.await {
                Ok(_) => {
                    if cmd == "sban" {
                        let _ = bot.delete_message(reply_chat, msg.id).await;
                    } else {
                        let reason_text = if reason.is_empty() {
                            String::new()
                        } else {
                            trf(state, &lang, "manage_reason", &[&escape_html(&reason)])
                        };
                        say(bot, reply_chat, format!("{} {}", pe("CHECK_CIRCLE"), trf(state, &lang, "manage_banned", &[&target.0.to_string(), &reason_text]))).await?;
                    }
                    log_action(
                        bot,
                        state,
                        chat_id,
                        &trf(
                            state,
                            &group_lang,
                            "manage_log_banned",
                            &[
                                &target.0.to_string(),
                                &uid.to_string(),
                                &if reason.is_empty() {
                                    String::new()
                                } else {
                                    trf(state, &group_lang, "manage_log_reason", &[&escape_html(&reason)])
                                },
                            ],
                        ),
                    )
                    .await;
                }
                Err(e) => {
                    if cmd == "sban" {
                        let _ = bot.delete_message(reply_chat, msg.id).await;
                    }
                    say(bot, reply_chat, trf(state, &lang, "manage_ban_failed", &[&escape_html(&e.to_string())])).await?;
                }
            }
        }
        "unban" => {
            let Some((target, _)) = resolve_target(bot, msg, args).await else {
                return usage(bot, reply_chat, state, &lang, &trf(state, &lang, "manage_usage_user_reply", &["unban"])).await;
            };
            match bot.unban_chat_member(target_chat, target).await {
                Ok(_) => {
                    say(bot, reply_chat, format!("{} {}", pe("CHECK_CIRCLE"), trf(state, &lang, "manage_unbanned", &[&target.0.to_string()]))).await?;
                    log_action(bot, state, chat_id, &trf(state, &group_lang, "manage_log_unbanned", &[&target.0.to_string(), &uid.to_string()])).await;
                }
                Err(e) => {
                    say(bot, reply_chat, trf(state, &lang, "manage_unban_failed", &[&escape_html(&e.to_string())])).await?;
                }
            }
        }
        "kick" | "kickme" => {
            let target = if cmd == "kickme" {
                msg.from.as_ref().map(|u| (u.id, String::new()))
            } else {
                resolve_target(bot, msg, args).await
            };
            let Some((target, reason)) = target else {
                return usage(bot, reply_chat, state, &lang, &tr(state, &lang, "manage_usage_kick")).await;
            };
            if cmd == "kickme" && state.can_moderate(bot, chat_id, target.0).await {
                say(bot, reply_chat, tr(state, &lang, "manage_kickme_admin_denied")).await?;
                return Ok(true);
            }
            // Sirf successful ban ke baad unban — warna already-banned user
            // par /kick use silently UNBAN kar dega.
            match bot.ban_chat_member(target_chat, target).await {
                Ok(_) => {
                    let _ = bot.unban_chat_member(target_chat, target).await;
                    let reason_text = if reason.is_empty() {
                        String::new()
                    } else {
                        trf(state, &lang, "manage_reason", &[&escape_html(&reason)])
                    };
                    say(bot, reply_chat, format!("{} {}", pe("CHECK_CIRCLE"), trf(state, &lang, "manage_kicked", &[&target.0.to_string(), &reason_text]))).await?;
                    log_action(bot, state, chat_id, &trf(state, &group_lang, "manage_log_kicked", &[&target.0.to_string(), &uid.to_string()])).await;
                }
                Err(e) => {
                    say(bot, reply_chat, trf(state, &lang, "manage_kick_failed", &[&escape_html(&e.to_string())])).await?;
                }
            }
        }
        // ── Remote moderation (sudo): /rban <chat_id> <user> ──
        "rban" | "runban" | "rkick" | "rmute" | "runmute" => {
            let mut split = args.trim().splitn(2, char::is_whitespace);
            let remote_chat: Option<i64> = split.next().and_then(|s| s.trim().parse().ok());
            let rest = split.next().unwrap_or("").trim().to_string();
            let Some(remote_chat) = remote_chat else {
                return usage(bot, reply_chat, state, &lang, &trf(state, &lang, "manage_usage_remote", &[cmd])).await;
            };
            let Some((target, _)) = resolve_target(bot, msg, &rest).await else {
                return usage(bot, reply_chat, state, &lang, &trf(state, &lang, "manage_usage_remote", &[cmd])).await;
            };
            let rc = ChatId(remote_chat);
            let res: Result<(), String> = match cmd {
                "rban" => bot.ban_chat_member(rc, target).await.map(|_| ()).map_err(|e| e.to_string()),
                "runban" => bot.unban_chat_member(rc, target).await.map(|_| ()).map_err(|e| e.to_string()),
                "rkick" => match bot.ban_chat_member(rc, target).await {
                    Ok(_) => bot.unban_chat_member(rc, target).await.map(|_| ()).map_err(|e| e.to_string()),
                    Err(e) => Err(e.to_string()),
                },
                "rmute" => bot
                    .restrict_chat_member(rc, target, ChatPermissions::empty())
                    .await
                    .map(|_| ())
                    .map_err(|e| e.to_string()),
                _ => {
                    // runmute: us chat ke default permissions restore karo.
                    let perms = bot
                        .get_chat(rc)
                        .await
                        .ok()
                        .and_then(|c| c.permissions())
                        .unwrap_or_else(default_chat_permissions);
                    bot.restrict_chat_member(rc, target, perms)
                        .await
                        .map(|_| ())
                        .map_err(|e| e.to_string())
                }
            };
            match res {
                Ok(()) => {
                    say(bot, reply_chat, format!("{} {}", pe("CHECK_CIRCLE"), trf(state, &lang, "manage_remote_done", &[cmd, &target.0.to_string(), &remote_chat.to_string()]))).await?;
                    log_action(
                        bot,
                        state,
                        remote_chat,
                        &trf(
                            state,
                            &state.db.get_lang(remote_chat).await,
                            "manage_log_remote",
                            &[cmd, &target.0.to_string(), &uid.to_string()],
                        ),
                    )
                    .await;
                }
                Err(e) => {
                    say(bot, reply_chat, trf(state, &lang, "manage_remote_failed", &[cmd, &escape_html(&e)])).await?;
                }
            }
        }

        // ── Muting (chat mute — VC mute se alag; routing group D) ──
        "mute" | "tmute" | "tempmute" => {
            let Some((target, rest)) = resolve_target(bot, msg, args).await else {
                return usage(
                    bot,
                    reply_chat,
                    state,
                    &lang,
                    &trf(
                        state,
                        &lang,
                        "manage_usage_mute",
                        &[
                            cmd,
                            &tr(
                                state,
                                &lang,
                                if cmd == "mute" {
                                    "manage_usage_reason_suffix"
                                } else {
                                    "manage_usage_duration_suffix"
                                },
                            ),
                        ],
                    ),
                )
                .await;
            };
            let mut req = bot.restrict_chat_member(target_chat, target, ChatPermissions::empty());
            if cmd != "mute" {
                let Some(secs) = rest.split_whitespace().find_map(parse_duration_secs) else {
                    return usage(bot, reply_chat, state, &lang, &trf(state, &lang, "manage_usage_tmute", &[cmd])).await;
                };
                req = req.until_date(Utc::now() + Duration::seconds(secs));
            }
            match req.await {
                Ok(_) => {
                    say(bot, reply_chat, format!("{} {}", pe("VOLUME_MUTE"), trf(state, &lang, "manage_muted", &[&target.0.to_string()]))).await?;
                    log_action(bot, state, chat_id, &trf(state, &group_lang, "manage_log_muted", &[&target.0.to_string(), &uid.to_string()])).await;
                }
                Err(e) => {
                    say(bot, reply_chat, trf(state, &lang, "manage_mute_failed", &[&escape_html(&e.to_string())])).await?;
                }
            }
        }
        "unmute" => {
            let Some((target, _)) = resolve_target(bot, msg, args).await else {
                return usage(bot, reply_chat, state, &lang, &trf(state, &lang, "manage_usage_user_reply", &["unmute"])).await;
            };
            // Group ke default permissions restore karo, ALL nahi.
            let perms = bot
                .get_chat(target_chat)
                .await
                .ok()
                .and_then(|c| c.permissions())
                .unwrap_or_else(default_chat_permissions);
            match bot.restrict_chat_member(target_chat, target, perms).await {
                Ok(_) => {
                    say(bot, reply_chat, format!("{} {}", pe("VOLUME_UP"), trf(state, &lang, "manage_unmuted", &[&target.0.to_string()]))).await?;
                    log_action(bot, state, chat_id, &trf(state, &group_lang, "manage_log_unmuted", &[&target.0.to_string(), &uid.to_string()])).await;
                }
                Err(e) => {
                    say(bot, reply_chat, trf(state, &lang, "manage_unmute_failed", &[&escape_html(&e.to_string())])).await?;
                }
            }
        }

        // ── Warnings ──
        "warn" | "dwarn" => {
            let Some((target, rest)) = resolve_target(bot, msg, args).await else {
                return usage(bot, reply_chat, state, &lang, &trf(state, &lang, "manage_usage_warn", &[cmd])).await;
            };
            let reason = if rest.is_empty() {
                tr(state, &lang, "manage_no_reason")
            } else {
                rest
            };
            if cmd == "dwarn" && !via_connect {
                if let Some(reply) = msg.reply_to_message() {
                    let _ = bot.delete_message(reply_chat, reply.id).await;
                }
            }
            let count = match state.db.add_warn(chat_id, target.0, reason.clone()).await {
                Ok(c) => c,
                Err(e) => {
                    say(bot, reply_chat, trf(state, &lang, "manage_warn_failed", &[&escape_html(&e.to_string())])).await?;
                    return Ok(true);
                }
            };
            let limit = state.db.setting_i64(chat_id, "warn_limit", 3).clamp(1, 20) as usize;
            let action = state
                .db
                .get_setting(chat_id, "warn_action")
                .filter(|a| matches!(a.as_str(), "ban" | "kick" | "mute"))
                .unwrap_or_else(|| "ban".to_string());
            log_action(
                bot,
                state,
                chat_id,
                &trf(
                    state,
                    &group_lang,
                    "manage_log_warned",
                    &[
                        &target.0.to_string(),
                        &count.to_string(),
                        &limit.to_string(),
                        &uid.to_string(),
                        &escape_html(&reason),
                    ],
                ),
            )
            .await;
            if count >= limit {
                let punished: Result<(), String> = match action.as_str() {
                    "kick" => match bot.ban_chat_member(target_chat, target).await {
                        Ok(_) => bot.unban_chat_member(target_chat, target).await.map(|_| ()).map_err(|e| e.to_string()),
                        Err(e) => Err(e.to_string()),
                    },
                    "mute" => bot
                        .restrict_chat_member(target_chat, target, ChatPermissions::empty())
                        .await
                        .map(|_| ())
                        .map_err(|e| e.to_string()),
                    _ => bot.ban_chat_member(target_chat, target).await.map(|_| ()).map_err(|e| e.to_string()),
                };
                match punished {
                    Ok(()) => {
                        let _ = state.db.reset_warns(chat_id, target.0).await;
                        say(
                            bot,
                            reply_chat,
                            format!(
                                "{} {}",
                                pe("CLOSE"),
                                trf(
                                    state,
                                    &lang,
                                    "manage_warn_punished",
                                    &[
                                        &target.0.to_string(),
                                        &count.to_string(),
                                        &limit.to_string(),
                                        &action,
                                    ],
                                )
                            ),
                        )
                        .await?;
                    }
                    Err(e) => {
                        say(
                            bot,
                            reply_chat,
                            trf(
                                state,
                                &lang,
                                "manage_warn_punish_failed",
                                &[
                                    &target.0.to_string(),
                                    &count.to_string(),
                                    &limit.to_string(),
                                    &action,
                                    &escape_html(&e),
                                ],
                            ),
                        )
                        .await?;
                    }
                }
            } else {
                say(
                    bot,
                    reply_chat,
                    format!(
                        "{} {}",
                        pe("CHECK"),
                        trf(
                            state,
                            &lang,
                            "manage_warned",
                            &[
                                &target.0.to_string(),
                                &count.to_string(),
                                &limit.to_string(),
                                &escape_html(&reason),
                            ],
                        )
                    ),
                )
                .await?;
            }
        }
        "warns" => {
            let target = match resolve_target(bot, msg, args).await {
                Some((t, _)) => t,
                None => UserId(uid),
            };
            let list = state.db.get_warns(chat_id, target.0);
            let limit = state.db.setting_i64(chat_id, "warn_limit", 3).clamp(1, 20);
            if list.is_empty() {
                say(bot, reply_chat, trf(state, &lang, "manage_warns_none", &[&target.0.to_string(), &limit.to_string()])).await?;
            } else {
                let lines: Vec<String> = list
                    .iter()
                    .enumerate()
                    .map(|(i, r)| format!("{}. {}", i + 1, escape_html(r)))
                    .collect();
                let header = trf(
                    state,
                    &lang,
                    "manage_warns_header",
                    &[&target.0.to_string(), &list.len().to_string(), &limit.to_string()],
                );
                say(bot, reply_chat, truncate_lines(state, &lang, &lines, &header)).await?;
            }
        }
        "resetwarn" | "resetwarns" => {
            let Some((target, _)) = resolve_target(bot, msg, args).await else {
                return usage(bot, reply_chat, state, &lang, &trf(state, &lang, "manage_usage_user_reply", &[cmd])).await;
            };
            let _ = state.db.reset_warns(chat_id, target.0).await;
            say(bot, reply_chat, format!("{} {}", pe("CHECK_CIRCLE"), trf(state, &lang, "manage_warns_reset", &[&target.0.to_string()]))).await?;
        }
        "warnlimit" => {
            if args.trim().is_empty() {
                let limit = state.db.setting_i64(chat_id, "warn_limit", 3).clamp(1, 20);
                say(bot, reply_chat, format!("{} {}", pe("CHECK"), trf(state, &lang, "manage_warn_limit", &[&limit.to_string()]))).await?;
            } else {
                match args.trim().parse::<i64>() {
                    Ok(n) if (1..=20).contains(&n) => {
                        state.db.set_setting(chat_id, "warn_limit", &n.to_string());
                        say(bot, reply_chat, format!("{} {}", pe("CHECK_CIRCLE"), trf(state, &lang, "manage_warn_limit_set", &[&n.to_string()]))).await?;
                    }
                    _ => return usage(bot, reply_chat, state, &lang, &tr(state, &lang, "manage_usage_warnlimit")).await,
                }
            }
        }
        "strongwarn" => {
            return handle_mode(bot, reply_chat, state, &lang, chat_id, "warn_action", "strongwarn", args, &["ban", "kick", "mute"], "ban").await;
        }

        // ── Blacklists ──
        "blacklist" => {
            let words = state.db.blacklist_words(chat_id);
            if words.is_empty() {
                say(bot, reply_chat, tr(state, &lang, "manage_no_blacklist_words")).await?;
            } else {
                let lines: Vec<String> = words.iter().map(|w| format!("• <code>{}</code>", escape_html(w))).collect();
                let mode = state.db.get_setting(chat_id, "blacklist_mode").unwrap_or_else(|| "delete".to_string());
                let header = trf(
                    state,
                    &lang,
                    "manage_blacklist_header",
                    &[
                        &to_small_caps(&tr(state, &lang, "manage_title_blacklisted_words")),
                        &words.len().to_string(),
                        &mode,
                    ],
                );
                say(bot, reply_chat, truncate_lines(state, &lang, &lines, &header)).await?;
            }
        }
        "addblacklist" | "unblacklist" => {
            let words: Vec<String> = args
                .split(|c: char| c.is_whitespace() || c == ',')
                .map(|w| w.trim().to_ascii_lowercase())
                .filter(|w| !w.is_empty())
                .collect();
            if words.is_empty() {
                return usage(bot, reply_chat, state, &lang, &trf(state, &lang, "manage_usage_word", &[cmd])).await;
            }
            let n = if cmd == "addblacklist" {
                state.db.add_blacklist_words(chat_id, &words)
            } else {
                state.db.remove_blacklist_words(chat_id, &words)
            };
            say(
                bot,
                reply_chat,
                format!(
                    "{} {}",
                    pe("CHECK_CIRCLE"),
                    trf(
                        state,
                        &lang,
                        if cmd == "addblacklist" {
                            "manage_blacklist_added"
                        } else {
                            "manage_blacklist_removed"
                        },
                        &[&n.to_string(), &escape_html(&words.join(", "))],
                    )
                ),
            )
            .await?;
        }
        "blacklistmode" => {
            return handle_mode(bot, reply_chat, state, &lang, chat_id, "blacklist_mode", "blacklistmode", args, &["delete", "mute", "kick", "ban"], "delete").await;
        }
        "blsticker" => {
            let packs = parse_csv(state.db.get_setting(chat_id, "blstickers").as_deref());
            if packs.is_empty() {
                say(bot, reply_chat, tr(state, &lang, "manage_no_blacklist_stickers")).await?;
            } else {
                let lines: Vec<String> = packs.iter().map(|p| format!("• <code>{}</code>", escape_html(p))).collect();
                let mode = state.db.get_setting(chat_id, "blsticker_mode").unwrap_or_else(|| "delete".to_string());
                let header = trf(
                    state,
                    &lang,
                    "manage_blacklist_header",
                    &[
                        &to_small_caps(&tr(state, &lang, "manage_title_blacklisted_stickers")),
                        &packs.len().to_string(),
                        &mode,
                    ],
                );
                say(bot, reply_chat, truncate_lines(state, &lang, &lines, &header)).await?;
            }
        }
        "addblsticker" | "unblsticker" | "rmblsticker" => {
            let pack = msg
                .reply_to_message()
                .and_then(|r| r.sticker())
                .and_then(|s| s.set_name.clone())
                .or_else(|| {
                    let a = args.trim();
                    if a.is_empty() { None } else { Some(a.to_string()) }
                });
            let Some(pack) = pack else {
                return usage(bot, reply_chat, state, &lang, &trf(state, &lang, "manage_usage_blsticker", &[cmd])).await;
            };
            let current = state.db.get_setting(chat_id, "blstickers");
            let (value, changed) = if cmd == "addblsticker" {
                csv_add(current.as_deref(), &pack)
            } else {
                csv_remove(current.as_deref(), &pack)
            };
            if value.is_empty() {
                state.db.del_setting(chat_id, "blstickers");
            } else {
                state.db.set_setting(chat_id, "blstickers", &value);
            }
            say(
                bot,
                reply_chat,
                format!(
                    "{} {}",
                    pe("CHECK_CIRCLE"),
                    trf(
                        state,
                        &lang,
                        match (cmd == "addblsticker", changed) {
                            (true, true) => "manage_blsticker_added",
                            (true, false) => "manage_blsticker_already",
                            (false, true) => "manage_blsticker_removed",
                            (false, false) => "manage_blsticker_not_present",
                        },
                        &[&escape_html(&pack)],
                    )
                ),
            )
            .await?;
        }
        "blstickermode" => {
            return handle_mode(bot, reply_chat, state, &lang, chat_id, "blsticker_mode", "blstickermode", args, &["delete", "mute", "kick", "ban"], "delete").await;
        }

        // ── Locks & nightmode ──
        "locktypes" | "locks" => {
            let mut active: Vec<String> = state.db.locks_cache.get(&chat_id)
                .map(|s| s.iter().cloned().collect()).unwrap_or_default();
            active.sort();
            let heading = tr(state, &lang, "manage_title_lock_types");
            let text = if cmd == "locktypes" {
                trf(state, &lang, "manage_lock_types", &[&to_small_caps(&heading), &LOCK_TYPES.join(", ")])
            } else if active.is_empty() {
                tr(state, &lang, "manage_no_active_locks")
            } else {
                trf(state, &lang, "manage_active_locks", &[&escape_html(&active.join(", "))])
            };
            let mut html = format!("<h2>🔐 {}</h2>", escape_html(&heading));
            if cmd == "locks" && active.is_empty() {
                html.push_str(&format!("<aside>{text}</aside>"));
            } else {
                let table = rich_table(
                    ["/lock", "🔒"],
                    LOCK_TYPES.iter().filter(|name| cmd == "locktypes" || state.db.is_locked(chat_id, name))
                        .map(|name| {
                            let locked = state.db.is_locked(chat_id, name);
                            [name.to_string(), tr(state, &lang, if locked { "manage_on" } else { "manage_off" })]
                        }),
                );
                html.push_str(&table);
            }
            if let Err(e) = state.tg_rich.send_card(raw_chat_id, &html, &text, None, Some(msg.id.0)).await {
                tracing::warn!("Could not send /{cmd} in {raw_chat_id}: {e}");
            }
        }
        "lock" | "unlock" => {
            let types: Vec<String> = args
                .split(|c: char| c.is_whitespace() || c == ',')
                .filter(|t| !t.is_empty())
                .map(|t| match t.to_ascii_lowercase().as_str() {
                    "links" | "link" | "urls" => "url".to_string(),
                    "stickers" => "sticker".to_string(),
                    "gifs" => "gif".to_string(),
                    other => other.to_string(),
                })
                .collect();
            if types.is_empty() {
                return usage(bot, reply_chat, state, &lang, &trf(state, &lang, "manage_usage_lock", &[cmd])).await;
            }
            let locked = cmd == "lock";
            let mut done: Vec<String> = Vec::new();
            let mut unknown: Vec<String> = Vec::new();
            for t in &types {
                if LOCK_TYPES.contains(&t.as_str()) {
                    if let Err(e) = state.db.set_lock(chat_id, t, locked).await {
                        tracing::warn!("Could not persist /{cmd} {t} in {chat_id}: {e}");
                        say(bot, reply_chat, trf(state, &lang, "failed_error", &[&escape_html(t)])).await?;
                    } else {
                        done.push(t.clone());
                    }
                } else {
                    unknown.push(t.clone());
                }
            }
            let mut text = if done.is_empty() {
                tr(state, &lang, "manage_no_valid_lock")
            } else {
                format!(
                    "{} {}",
                    pe("CHECK_CIRCLE"),
                    trf(
                        state,
                        &lang,
                        if locked { "manage_locked" } else { "manage_unlocked" },
                        &[&escape_html(&done.join(", "))],
                    )
                )
            };
            if !unknown.is_empty() {
                text.push_str(&trf(
                    state,
                    &lang,
                    "manage_unknown_lock_types",
                    &[&escape_html(&unknown.join(", "))],
                ));
            }
            if !done.is_empty() && state.db.setting_i64(chat_id, "log_channel", 0) != raw_chat_id {
                log_action(bot, state, chat_id,
                    &format!("<code>/{cmd} {}</code> · 👤 <code>{uid}</code>", done.join(", "))).await;
            }
            say(bot, reply_chat, text).await?;
        }
        "nightmode" | "rmnight" => {
            // /nightmode [on|off] (bina arg = ON, Python jaisa), /rmnight = OFF.
            let on = if cmd == "rmnight" {
                false
            } else {
                parse_on_off(args).unwrap_or(true)
            };
            if !args.trim().is_empty() && cmd == "nightmode" && parse_on_off(args).is_none() {
                return usage(bot, reply_chat, state, &lang, &tr(state, &lang, "manage_usage_nightmode")).await;
            }
            match set_chat_lockdown_perms(bot, state, chat_id, target_chat, "nightmode", on).await {
                Ok(()) => {
                    state.db.set_setting(chat_id, "nightmode", if on { "1" } else { "0" });
                    say(
                        bot,
                        reply_chat,
                        format!(
                            "{} {}",
                            pe("CHECK_CIRCLE"),
                            tr(
                                state,
                                &lang,
                                if on {
                                    "manage_nightmode_on"
                                } else {
                                    "manage_nightmode_off"
                                },
                            )
                        ),
                    )
                    .await?;
                }
                Err(e) => {
                    say(bot, reply_chat, trf(state, &lang, "manage_nightmode_failed", &[&escape_html(&e)])).await?;
                }
            }
        }

        // ── Security ──
        "setflood" => {
            let a = args.trim().to_ascii_lowercase();
            if a.is_empty() {
                let limit = state.db.setting_i64(chat_id, "flood_limit", 0);
                say(bot, reply_chat, format!("{} {}", pe("CHECK"), trf(state, &lang, "manage_flood_limit", &[&if limit > 0 { limit.to_string() } else { tr(state, &lang, "manage_off_lower") }]))).await?;
            } else if matches!(a.as_str(), "off" | "0" | "disable") {
                state.db.set_setting(chat_id, "flood_limit", "0");
                say(bot, reply_chat, format!("{} {}", pe("CHECK_CIRCLE"), tr(state, &lang, "manage_antiflood_off"))).await?;
            } else {
                match a.parse::<i64>() {
                    Ok(n) if (2..=100).contains(&n) => {
                        state.db.set_setting(chat_id, "flood_limit", &n.to_string());
                        say(bot, reply_chat, format!("{} {}", pe("CHECK_CIRCLE"), trf(state, &lang, "manage_flood_limit_set", &[&n.to_string()]))).await?;
                    }
                    _ => return usage(bot, reply_chat, state, &lang, &tr(state, &lang, "manage_usage_setflood")).await,
                }
            }
        }
        "setfloodmode" => {
            return handle_mode(bot, reply_chat, state, &lang, chat_id, "flood_mode", "setfloodmode", args, &["mute", "kick", "ban"], "mute").await;
        }
        "flood" => {
            let limit = state.db.setting_i64(chat_id, "flood_limit", 0);
            let mode = state.db.get_setting(chat_id, "flood_mode").unwrap_or_else(|| "mute".to_string());
            say(
                bot,
                reply_chat,
                trf(
                    state,
                    &lang,
                    "manage_flood_status",
                    &[
                        &if limit > 0 {
                            trf(state, &lang, "manage_flood_on", &[&limit.to_string()])
                        } else {
                            tr(state, &lang, "manage_flood_off")
                        },
                        &mode,
                    ],
                ),
            )
            .await?;
        }
        "biolink" => {
            return handle_toggle(bot, reply_chat, state, &lang, chat_id, "biolink", "biolink", args, false).await;
        }
        "biofree" | "biounfree" => {
            let Some((target, _)) = resolve_target(bot, msg, args).await else {
                return usage(bot, reply_chat, state, &lang, &trf(state, &lang, "manage_usage_user_reply", &[cmd])).await;
            };
            let current = state.db.get_setting(chat_id, "biofree");
            let (value, changed) = if cmd == "biofree" {
                csv_add(current.as_deref(), &target.0.to_string())
            } else {
                csv_remove(current.as_deref(), &target.0.to_string())
            };
            if value.is_empty() {
                state.db.del_setting(chat_id, "biofree");
            } else {
                state.db.set_setting(chat_id, "biofree", &value);
            }
            say(
                bot,
                reply_chat,
                format!(
                    "{} {}",
                    pe("CHECK_CIRCLE"),
                    trf(
                        state,
                        &lang,
                        match (cmd == "biofree", changed) {
                            (true, true) => "manage_biofree_added",
                            (true, false) => "manage_biofree_already",
                            (false, true) => "manage_biofree_removed",
                            (false, false) => "manage_biofree_not_present",
                        },
                        &[&target.0.to_string()],
                    )
                ),
            )
            .await?;
        }
        "biofreelist" => {
            let users = parse_csv(state.db.get_setting(chat_id, "biofree").as_deref());
            if users.is_empty() {
                say(bot, reply_chat, tr(state, &lang, "manage_biofree_empty")).await?;
            } else {
                let lines: Vec<String> = users.iter().map(|u| format!("• <code>{}</code>", escape_html(u))).collect();
                say(bot, reply_chat, truncate_lines(state, &lang, &lines, &trf(state, &lang, "manage_list_header", &[&to_small_caps(&tr(state, &lang, "manage_title_biolink_exempt")), &users.len().to_string()]))).await?;
            }
        }
        "antiedit" => {
            return handle_toggle(bot, reply_chat, state, &lang, chat_id, "antiedit", "antiedit", args, false).await;
        }
        "abuse" => {
            return handle_toggle(bot, reply_chat, state, &lang, chat_id, "abuse", "abuse", args, false).await;
        }
        "abusestats" => {
            let on = state.db.setting_bool(chat_id, "abuse", false);
            let count = state.db.setting_i64(chat_id, "abuse_count", 0);
            say(
                bot,
                reply_chat,
                trf(
                    state,
                    &lang,
                    "manage_abuse_stats",
                    &[
                        &tr(state, &lang, if on { "manage_on" } else { "manage_off" }),
                        &count.to_string(),
                    ],
                ),
            )
            .await?;
        }
        "nsfw" => {
            return handle_toggle(bot, reply_chat, state, &lang, chat_id, "nsfw", "nsfw", args, false).await;
        }
        "nsfwfree" | "nsfwunfree" => {
            let Some((target, _)) = resolve_target(bot, msg, args).await else {
                return usage(bot, reply_chat, state, &lang, &trf(state, &lang, "manage_usage_user_reply", &[cmd])).await;
            };
            let current = state.db.get_setting(chat_id, "nsfwfree");
            let (value, changed) = if cmd == "nsfwfree" {
                csv_add(current.as_deref(), &target.0.to_string())
            } else {
                csv_remove(current.as_deref(), &target.0.to_string())
            };
            if value.is_empty() {
                state.db.del_setting(chat_id, "nsfwfree");
            } else {
                state.db.set_setting(chat_id, "nsfwfree", &value);
            }
            say(
                bot,
                reply_chat,
                format!(
                    "{} {}",
                    pe("CHECK_CIRCLE"),
                    trf(
                        state,
                        &lang,
                        match (cmd == "nsfwfree", changed) {
                            (true, true) => "manage_nsfwfree_added",
                            (true, false) => "manage_nsfwfree_already",
                            (false, true) => "manage_nsfwfree_removed",
                            (false, false) => "manage_nsfwfree_not_present",
                        },
                        &[&target.0.to_string()],
                    )
                ),
            )
            .await?;
        }
        "nsfwlist" => {
            let users = parse_csv(state.db.get_setting(chat_id, "nsfwfree").as_deref());
            if users.is_empty() {
                say(bot, reply_chat, tr(state, &lang, "manage_nsfwfree_empty")).await?;
            } else {
                let lines: Vec<String> = users.iter().map(|u| format!("• <code>{}</code>", escape_html(u))).collect();
                say(bot, reply_chat, truncate_lines(state, &lang, &lines, &trf(state, &lang, "manage_list_header", &[&to_small_caps(&tr(state, &lang, "manage_title_nsfw_exempt")), &users.len().to_string()]))).await?;
            }
        }
        "autodemote" | "setautodemote" => {
            return handle_toggle(bot, reply_chat, state, &lang, chat_id, "autodemote", "autodemote", args, false).await;
        }
        "cleanblue" => {
            return handle_toggle(bot, reply_chat, state, &lang, chat_id, "cleanblue", "cleanblue", args, false).await;
        }
        "ignoreblue" | "unignoreblue" => {
            // Python: <cmd> exempt; plan.md blue_ignore me user ids bhi ho
            // sakte hain — numeric arg user-id ke roop me, word command ke
            // roop me store hota hai, dono ek hi CSV me.
            let item = args.trim().trim_start_matches('/').to_ascii_lowercase();
            if item.is_empty() || item.contains(char::is_whitespace) {
                return usage(bot, reply_chat, state, &lang, &trf(state, &lang, "manage_usage_ignoreblue", &[cmd])).await;
            }
            let current = state.db.get_setting(chat_id, "blue_ignore");
            let (value, changed) = if cmd == "ignoreblue" {
                csv_add(current.as_deref(), &item)
            } else {
                csv_remove(current.as_deref(), &item)
            };
            if value.is_empty() {
                state.db.del_setting(chat_id, "blue_ignore");
            } else {
                state.db.set_setting(chat_id, "blue_ignore", &value);
            }
            say(
                bot,
                reply_chat,
                format!(
                    "{} {}",
                    pe("CHECK_CIRCLE"),
                    trf(
                        state,
                        &lang,
                        match (cmd == "ignoreblue", changed) {
                            (true, true) => "manage_ignoreblue_added",
                            (true, false) => "manage_ignoreblue_already",
                            (false, true) => "manage_ignoreblue_removed",
                            (false, false) => "manage_ignoreblue_not_present",
                        },
                        &[&escape_html(&item)],
                    )
                ),
            )
            .await?;
        }
        "listblue" => {
            let on = state.db.setting_bool(chat_id, "cleanblue", false);
            let ignored = parse_csv(state.db.get_setting(chat_id, "blue_ignore").as_deref());
            let list = if ignored.is_empty() {
                tr(state, &lang, "manage_none")
            } else {
                format!("<code>{}</code>", escape_html(&ignored.join(", ")))
            };
            say(bot, reply_chat, trf(state, &lang, "manage_listblue", &[&tr(state, &lang, if on { "manage_on" } else { "manage_off" }), &list])).await?;
        }
        "lockdown" => {
            // Owner/sudo only (gate upar). Bina arg = status.
            if args.trim().is_empty() {
                let on = state.db.setting_bool(chat_id, "lockdown", false);
                say(bot, reply_chat, trf(state, &lang, "manage_lockdown_status", &[&tr(state, &lang, if on { "manage_on" } else { "manage_off" })])).await?;
                return Ok(true);
            }
            let Some(on) = parse_on_off(args) else {
                return usage(bot, reply_chat, state, &lang, &tr(state, &lang, "manage_usage_lockdown")).await;
            };
            match set_chat_lockdown_perms(bot, state, chat_id, target_chat, "lockdown", on).await {
                Ok(()) => {
                    state.db.set_setting(chat_id, "lockdown", if on { "1" } else { "0" });
                    say(
                        bot,
                        reply_chat,
                        format!(
                            "{} {}",
                            pe("CHECK_CIRCLE"),
                            tr(
                                state,
                                &lang,
                                if on {
                                    "manage_lockdown_on"
                                } else {
                                    "manage_lockdown_off"
                                },
                            )
                        ),
                    )
                    .await?;
                    log_action(
                        bot,
                        state,
                        chat_id,
                        &trf(
                            state,
                            &group_lang,
                            "manage_log_lockdown",
                            &[
                                &tr(
                                    state,
                                    &group_lang,
                                    if on { "manage_on" } else { "manage_off" },
                                ),
                                &uid.to_string(),
                            ],
                        ),
                    )
                    .await;
                }
                Err(e) => {
                    say(bot, reply_chat, trf(state, &lang, "manage_lockdown_failed", &[&escape_html(&e)])).await?;
                }
            }
        }

        // ── Purge & auto-delete ──
        "del" => {
            if via_connect {
                say(bot, reply_chat, tr(state, &lang, "manage_del_pm_hint")).await?;
                return Ok(true);
            }
            if let Some(reply) = msg.reply_to_message() {
                let _ = bot.delete_message(reply_chat, reply.id).await;
            }
            let _ = bot.delete_message(reply_chat, msg.id).await;
        }
        "purge" => {
            if via_connect {
                say(bot, reply_chat, tr(state, &lang, "manage_purge_pm_hint")).await?;
                return Ok(true);
            }
            let Some(reply) = msg.reply_to_message() else {
                return usage(bot, reply_chat, state, &lang, &tr(state, &lang, "manage_usage_purge")).await;
            };
            let ids = purge_id_range(reply.id.0, msg.id.0);
            if ids.is_empty() {
                say(bot, reply_chat, tr(state, &lang, "manage_purge_empty")).await?;
                return Ok(true);
            }
            const MAX_PURGE: usize = 10_000;
            let total = ids.len().min(MAX_PURGE);
            let mut deleted = 0usize;
            let mut failed_chunks = 0usize;
            for chunk in ids[..total].chunks(100) {
                let mids: Vec<MessageId> = chunk.iter().map(|i| MessageId(*i)).collect();
                match bot.delete_messages(target_chat, mids).await {
                    Ok(_) => deleted += chunk.len(),
                    Err(_) => failed_chunks += 1,
                }
            }
            let mut text = trf(state, &lang, "manage_purged", &[&deleted.to_string()]);
            if ids.len() > MAX_PURGE {
                text.push_str(&trf(
                    state,
                    &lang,
                    "manage_purge_truncated",
                    &[&MAX_PURGE.to_string()],
                ));
            }
            if failed_chunks > 0 {
                text.push_str(&tr(state, &lang, "manage_purge_failed_old"));
            }
            say(bot, reply_chat, text).await?;
        }
        "mediadelete" => {
            return handle_toggle(bot, reply_chat, state, &lang, chat_id, "mediadelete", "mediadelete", args, false).await;
        }
        "setmediadelay" => {
            match args.trim().parse::<i64>() {
                Ok(n) if (5..=3600).contains(&n) => {
                    state.db.set_setting(chat_id, "mediadelay", &n.to_string());
                    say(bot, reply_chat, format!("{} {}", pe("CHECK_CIRCLE"), trf(state, &lang, "manage_media_delay_set", &[&n.to_string()]))).await?;
                }
                _ => return usage(bot, reply_chat, state, &lang, &tr(state, &lang, "manage_usage_setmediadelay")).await,
            }
        }
        "mediastatus" => {
            let on = state.db.setting_bool(chat_id, "mediadelete", false);
            let delay = state.db.setting_i64(chat_id, "mediadelay", 60);
            say(bot, reply_chat, trf(state, &lang, "manage_media_status", &[&tr(state, &lang, if on { "manage_on" } else { "manage_off" }), &delay.to_string()])).await?;
        }
        "msgdelete" => {
            return handle_toggle(bot, reply_chat, state, &lang, chat_id, "msgdelete", "msgdelete", args, false).await;
        }
        "setmsgdelay" => {
            match args.trim().parse::<i64>() {
                Ok(n) if (5..=3600).contains(&n) => {
                    state.db.set_setting(chat_id, "msgdelay", &n.to_string());
                    say(bot, reply_chat, format!("{} {}", pe("CHECK_CIRCLE"), trf(state, &lang, "manage_msg_delay_set", &[&n.to_string()]))).await?;
                }
                _ => return usage(bot, reply_chat, state, &lang, &tr(state, &lang, "manage_usage_setmsgdelay")).await,
            }
        }
        "msgstatus" => {
            let on = state.db.setting_bool(chat_id, "msgdelete", false);
            let delay = state.db.setting_i64(chat_id, "msgdelay", 60);
            say(bot, reply_chat, trf(state, &lang, "manage_msg_status", &[&tr(state, &lang, if on { "manage_on" } else { "manage_off" }), &delay.to_string()])).await?;
        }

        // ── Rules, notes, filters ──
        "rules" => {
            let rules = state
                .db
                .rules_cache
                .get(&chat_id)
                .map(|v| v.clone())
                .unwrap_or_else(|| tr(state, &lang, "manage_no_rules"));
            say(bot, reply_chat, escape_html(&rules)).await?;
        }
        "setrules" => {
            let text = if !args.trim().is_empty() {
                args.trim().to_string()
            } else if let Some(reply) = msg.reply_to_message() {
                reply.text().or_else(|| reply.caption()).unwrap_or("").to_string()
            } else {
                String::new()
            };
            if text.is_empty() {
                return usage(bot, reply_chat, state, &lang, &tr(state, &lang, "manage_usage_setrules")).await;
            }
            let _ = state.db.set_rules(chat_id, text).await;
            say(bot, reply_chat, format!("{} {}", pe("CHECK_CIRCLE"), tr(state, &lang, "manage_rules_updated"))).await?;
        }
        "clearrules" => {
            state.db.rules_cache.remove(&chat_id);
            if let Some(col) = state.db.collection(crate::core::database::collections::MGMT_RULES) {
                let _ = col.delete_one(mongodb::bson::doc! { "chat_id": chat_id }).await;
            }
            say(bot, reply_chat, format!("{} {}", pe("CHECK_CIRCLE"), tr(state, &lang, "manage_rules_cleared"))).await?;
        }
        "save" => {
            let mut split = args.trim().splitn(2, char::is_whitespace);
            let Some(name) = split.next().filter(|n| !n.is_empty()) else {
                return usage(bot, reply_chat, state, &lang, &tr(state, &lang, "manage_usage_save")).await;
            };
            let name = name.trim_start_matches('#').to_ascii_lowercase();
            let explicit = split.next().unwrap_or("").trim();
            let content = if !explicit.is_empty() {
                Some(explicit.to_string())
            } else {
                reply_note_content(msg)
            };
            let Some(content) = content else {
                return usage(bot, reply_chat, state, &lang, &tr(state, &lang, "manage_usage_save")).await;
            };
            let is_media = decode_media_note(&content).is_some();
            match state.db.save_note(chat_id, &name, content).await {
                Ok(()) => {
                    say(bot, reply_chat, format!("{} {}", pe("CHECK_CIRCLE"), trf(state, &lang, "manage_note_saved", &[&tr(state, &lang, if is_media { "manage_media_word" } else { "manage_text_word" }), &escape_html(&name)]))).await?;
                }
                Err(e) => {
                    say(bot, reply_chat, trf(state, &lang, "manage_note_save_failed", &[&escape_html(&e.to_string())])).await?;
                }
            }
        }
        "get" => {
            let key = args.trim().trim_start_matches('#').to_ascii_lowercase();
            if key.is_empty() {
                return usage(bot, reply_chat, state, &lang, &tr(state, &lang, "manage_usage_get")).await;
            }
            match state.db.get_note(chat_id, &key) {
                Some(content) => send_note(bot, reply_chat, state, &lang, &content).await?,
                None => {
                    say(bot, reply_chat, trf(state, &lang, "manage_note_not_found", &[&escape_html(&key)])).await?;
                }
            }
        }
        "notes" | "saved" => {
            let names = state.db.list_notes(chat_id);
            if names.is_empty() {
                say(bot, reply_chat, tr(state, &lang, "manage_no_notes")).await?;
            } else {
                let lines: Vec<String> = names.iter().map(|n| format!("• <code>#{}</code>", escape_html(n))).collect();
                say(bot, reply_chat, truncate_lines(state, &lang, &lines, &trf(state, &lang, "manage_list_header", &[&to_small_caps(&tr(state, &lang, "manage_title_saved_notes")), &names.len().to_string()]))).await?;
            }
        }
        "clear" => {
            let name = args.trim().trim_start_matches('#').to_ascii_lowercase();
            if name.is_empty() {
                return usage(bot, reply_chat, state, &lang, &tr(state, &lang, "manage_usage_clear")).await;
            }
            if state.db.delete_note(chat_id, &name).await {
                say(bot, reply_chat, format!("{} {}", pe("CHECK_CIRCLE"), trf(state, &lang, "manage_note_deleted", &[&escape_html(&name)]))).await?;
            } else {
                say(bot, reply_chat, trf(state, &lang, "manage_note_not_found_short", &[&escape_html(&name)])).await?;
            }
        }
        "removeallnotes" => {
            let n = state.db.clear_notes(chat_id).await;
            say(bot, reply_chat, format!("{} {}", pe("CHECK_CIRCLE"), trf(state, &lang, "manage_notes_deleted", &[&n.to_string()]))).await?;
        }
        "filter" => {
            let mut split = args.trim().splitn(2, char::is_whitespace);
            let Some(trigger) = split.next().filter(|t| !t.is_empty()) else {
                return usage(bot, reply_chat, state, &lang, &tr(state, &lang, "manage_usage_filter")).await;
            };
            let explicit = split.next().unwrap_or("").trim();
            let reply_text = if !explicit.is_empty() {
                Some(explicit.to_string())
            } else {
                msg.reply_to_message()
                    .and_then(|r| r.text().or_else(|| r.caption()))
                    .map(|t| t.to_string())
            };
            let Some(reply_text) = reply_text else {
                return usage(bot, reply_chat, state, &lang, &tr(state, &lang, "manage_usage_filter")).await;
            };
            match state.db.save_filter(chat_id, trigger, reply_text).await {
                Ok(()) => {
                    say(bot, reply_chat, format!("{} {}", pe("CHECK_CIRCLE"), trf(state, &lang, "manage_filter_saved", &[&escape_html(trigger)]))).await?;
                }
                Err(e) => {
                    say(bot, reply_chat, trf(state, &lang, "manage_filter_save_failed", &[&escape_html(&e.to_string())])).await?;
                }
            }
        }
        "filters" => {
            let triggers = state.db.list_filters(chat_id);
            if triggers.is_empty() {
                say(bot, reply_chat, tr(state, &lang, "manage_no_filters")).await?;
            } else {
                let lines: Vec<String> = triggers.iter().map(|t| format!("• <code>{}</code>", escape_html(t))).collect();
                say(bot, reply_chat, truncate_lines(state, &lang, &lines, &trf(state, &lang, "manage_list_header", &[&to_small_caps(&tr(state, &lang, "manage_title_filters")), &triggers.len().to_string()]))).await?;
            }
        }
        "stopfilter" | "delfilter" => {
            let trigger = args.trim().to_ascii_lowercase();
            if trigger.is_empty() {
                return usage(bot, reply_chat, state, &lang, &trf(state, &lang, "manage_usage_keyword", &[cmd])).await;
            }
            if state.db.delete_filter(chat_id, &trigger).await {
                say(bot, reply_chat, format!("{} {}", pe("CHECK_CIRCLE"), trf(state, &lang, "manage_filter_deleted", &[&escape_html(&trigger)]))).await?;
            } else {
                say(bot, reply_chat, trf(state, &lang, "manage_filter_not_found", &[&escape_html(&trigger)])).await?;
            }
        }
        "removeallfilters" => {
            let n = state.db.clear_filters(chat_id).await;
            say(bot, reply_chat, format!("{} {}", pe("CHECK_CIRCLE"), trf(state, &lang, "manage_filters_deleted", &[&n.to_string()]))).await?;
        }

        // ── Welcome / goodbye (settings; enforcement group D) ──
        "welcome" => {
            return handle_toggle(bot, reply_chat, state, &lang, chat_id, "welcome_on", "welcome", args, true).await;
        }
        "goodbye" => {
            return handle_toggle(bot, reply_chat, state, &lang, chat_id, "goodbye_on", "goodbye", args, true).await;
        }
        "setwelcome" | "setgoodbye" => {
            let text = if !args.trim().is_empty() {
                args.trim().to_string()
            } else if let Some(reply) = msg.reply_to_message() {
                reply.text().or_else(|| reply.caption()).unwrap_or("").to_string()
            } else {
                String::new()
            };
            if text.is_empty() {
                return usage(bot, reply_chat, state, &lang, &trf(state, &lang, "manage_usage_setwelcome", &[cmd])).await;
            }
            let (text_key, on_key, label) = if cmd == "setwelcome" {
                ("welcome_text", "welcome_on", tr(state, &lang, "manage_welcome_label"))
            } else {
                ("goodbye_text", "goodbye_on", tr(state, &lang, "manage_goodbye_label"))
            };
            state.db.set_setting(chat_id, text_key, &text);
            state.db.set_setting(chat_id, on_key, "1");
            say(bot, reply_chat, format!("{} {}", pe("CHECK_CIRCLE"), trf(state, &lang, "manage_welcome_set", &[&label, &escape_html(&text)]))).await?;
        }
        "resetwelcome" | "resetgoodbye" => {
            let (text_key, label) = if cmd == "resetwelcome" {
                ("welcome_text", tr(state, &lang, "manage_welcome_label"))
            } else {
                ("goodbye_text", tr(state, &lang, "manage_goodbye_label"))
            };
            state.db.del_setting(chat_id, text_key);
            say(bot, reply_chat, format!("{} {}", pe("CHECK_CIRCLE"), trf(state, &lang, "manage_welcome_reset", &[&label]))).await?;
        }
        "cleanwelcome" => {
            return handle_toggle(bot, reply_chat, state, &lang, chat_id, "cleanwelcome", "cleanwelcome", args, false).await;
        }
        "cleanservice" => {
            return handle_toggle(bot, reply_chat, state, &lang, chat_id, "cleanservice", "cleanservice", args, false).await;
        }
        "welcomemute" => {
            return handle_toggle(bot, reply_chat, state, &lang, chat_id, "welcomemute", "welcomemute", args, false).await;
        }
        "joinrequest" => {
            return handle_toggle(bot, reply_chat, state, &lang, chat_id, "joinrequest", "joinrequest", args, false).await;
        }

        // ── Approve ──
        "approve" | "unapprove" => {
            let Some((target, _)) = resolve_target(bot, msg, args).await else {
                return usage(bot, reply_chat, state, &lang, &trf(state, &lang, "manage_usage_user_reply", &[cmd])).await;
            };
            state.db.set_approved(chat_id, target.0, cmd == "approve");
            say(
                bot,
                reply_chat,
                format!(
                    "{} {}",
                    pe("CHECK_CIRCLE"),
                    trf(
                        state,
                        &lang,
                        if cmd == "approve" {
                            "manage_approved"
                        } else {
                            "manage_unapproved"
                        },
                        &[&target.0.to_string()],
                    )
                ),
            )
            .await?;
        }
        "approved" => {
            let mut users = state.db.approved_users(chat_id);
            users.sort_unstable();
            if users.is_empty() {
                say(bot, reply_chat, tr(state, &lang, "manage_no_approved")).await?;
            } else {
                let user_label = tr(state, &lang, "manage_user_label");
                let lines: Vec<String> = users
                    .iter()
                    .map(|u| format!("• {} (<code>{u}</code>)", mention_html(*u, &user_label, &user_label)))
                    .collect();
                say(bot, reply_chat, truncate_lines(state, &lang, &lines, &trf(state, &lang, "manage_list_header", &[&to_small_caps(&tr(state, &lang, "manage_title_approved_users")), &users.len().to_string()]))).await?;
            }
        }
        "approval" => {
            let target = match resolve_target(bot, msg, args).await {
                Some((t, _)) => t,
                None => UserId(uid),
            };
            let approved = state.db.is_approved(chat_id, target.0);
            say(
                bot,
                reply_chat,
                trf(
                    state,
                    &lang,
                    "manage_approval_status",
                    &[
                        &target.0.to_string(),
                        &tr(
                            state,
                            &lang,
                            if approved {
                                "manage_approved_word"
                            } else {
                                "manage_not_approved_word"
                            },
                        ),
                    ],
                ),
            )
            .await?;
        }
        "unapproveall" => {
            let n = state.db.clear_approved(chat_id);
            say(bot, reply_chat, format!("{} {}", pe("CHECK_CIRCLE"), trf(state, &lang, "manage_approved_removed", &[&n.to_string()]))).await?;
        }

        // ── Reports ──
        "reports" => {
            return handle_toggle(bot, reply_chat, state, &lang, chat_id, "reports", "reports", args, true).await;
        }
        "report" => {
            if !state.db.setting_bool(chat_id, "reports", true) {
                say(bot, reply_chat, tr(state, &lang, "manage_reports_off")).await?;
                return Ok(true);
            }
            match bot.get_chat_administrators(target_chat).await {
                Ok(members) => {
                    let mentions: Vec<String> = members
                        .iter()
                        .filter(|m| !m.user.is_bot && m.user.id.0 != uid)
                        .map(|m| {
                            mention_html(
                                m.user.id.0,
                                &m.user.full_name(),
                                &tr(state, &group_lang, "manage_user_label"),
                            )
                        })
                        .collect();
                    if mentions.is_empty() {
                        say(bot, reply_chat, tr(state, &lang, "manage_report_no_admin")).await?;
                        return Ok(true);
                    }
                    let reporter = msg
                        .from
                        .as_ref()
                        .map(|u| {
                            mention_html(
                                u.id.0,
                                &u.full_name(),
                                &tr(state, &group_lang, "manage_user_label"),
                            )
                        })
                        .unwrap_or_else(|| tr(state, &group_lang, "manage_someone"));
                    let reason = if args.trim().is_empty() {
                        String::new()
                    } else {
                        trf(state, &group_lang, "manage_reason", &[&escape_html(args.trim())])
                    };
                    let text = trf(
                        state,
                        &group_lang,
                        "manage_report_body",
                        &[&reporter, &reason, &mentions.join(" ")],
                    );
                    // Report group me jata hai (connected PM se bhi), warna
                    // admins ko mention notification hi nahi milega.
                    let dest = if via_connect { target_chat } else { reply_chat };
                    let mut req = bot.send_message(dest, text).parse_mode(ParseMode::Html);
                    if !via_connect {
                        if let Some(reply) = msg.reply_to_message() {
                            req = req.reply_parameters(ReplyParameters::new(reply.id));
                        }
                    }
                    match req.await {
                        Ok(_) => {
                            if via_connect {
                                say(bot, reply_chat, format!("{} {}", pe("CHECK_CIRCLE"), tr(state, &lang, "manage_report_sent"))).await?;
                            }
                        }
                        Err(e) => {
                            say(bot, reply_chat, trf(state, &lang, "manage_report_failed", &[&escape_html(&e.to_string())])).await?;
                        }
                    }
                }
                Err(e) => {
                    say(bot, reply_chat, trf(state, &lang, "manage_admin_list_failed", &[&escape_html(&e.to_string())])).await?;
                }
            }
        }

        // ── TagAll ──
        "tagall" | "all" | "mentionall" => {
            state.db.set_setting(chat_id, "tagging", "1");
            let (members, from_userbot) = tagall_members(bot, state, chat_id, target_chat).await;
            let members: Vec<(u64, String)> = members
                .into_iter()
                .filter(|(id, _)| *id != uid)
                .collect();
            if members.is_empty() {
                state.db.set_setting(chat_id, "tagging", "0");
                say(bot, reply_chat, tr(state, &lang, "manage_tagall_no_members")).await?;
                return Ok(true);
            }
            let note = if from_userbot {
                String::new()
            } else {
                tr(state, &lang, "manage_tagall_note")
            };
            say(
                bot,
                reply_chat,
                trf(state, &lang, "manage_tagging", &[&members.len().to_string(), &note]),
            )
            .await?;
            let text = if args.trim().is_empty() {
                tr(state, &group_lang, "manage_tagall_attention")
            } else {
                escape_html(args.trim())
            };
            let bot2 = bot.clone();
            let state2 = Arc::clone(state);
            let user_label = tr(state, &group_lang, "manage_user_label");
            tokio::spawn(async move {
                for batch in members.chunks(5) {
                    if !state2.db.setting_bool(chat_id, "tagging", false) {
                        break;
                    }
                    let mentions: Vec<String> = batch
                        .iter()
                        .map(|(id, name)| mention_html(*id, name, &user_label))
                        .collect();
                    let _ = bot2
                        .send_message(target_chat, format!("{text}\n{}", mentions.join(" ")))
                        .parse_mode(ParseMode::Html)
                        .await;
                    tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                }
                state2.db.set_setting(chat_id, "tagging", "0");
            });
        }
        "canceltag" | "tagoff" => {
            let was = state.db.setting_bool(chat_id, "tagging", false);
            state.db.set_setting(chat_id, "tagging", "0");
            say(
                bot,
                reply_chat,
                tr(
                    state,
                    &lang,
                    if was {
                        "manage_tagging_stopped"
                    } else {
                        "manage_no_tagging_session"
                    },
                ),
            )
            .await?;
        }

        // ── Log channel ──
        "setlog" => {
            let Some(log_chat) = args.trim().parse::<i64>().ok().filter(|id| *id != 0) else {
                return usage(bot, reply_chat, state, &lang, &tr(state, &lang, "manage_usage_setlog")).await;
            };
            match bot.get_chat(ChatId(log_chat)).await {
                Ok(chat) => {
                    let title = chat
                        .title()
                        .map(|t| t.to_string())
                        .unwrap_or_else(|| tr(state, &lang, "manage_log_chat_fallback"));
                    if let Err(e) = bot
                        .send_message(
                            ChatId(log_chat),
                            trf(
                                state,
                                &group_lang,
                                "manage_modlog_set_announce",
                                &[&chat_id.to_string()],
                            ),
                        )
                        .parse_mode(ParseMode::Html)
                        .await {
                        say(bot, reply_chat, trf(state, &lang, "manage_log_channel_unreachable", &[&escape_html(&e.to_string())])).await?;
                        return Ok(true);
                    }
                    state.db.set_setting(chat_id, "log_channel", &log_chat.to_string());
                    say(bot, reply_chat, format!("{} {}", pe("CHECK_CIRCLE"), trf(state, &lang, "manage_log_channel_set", &[&escape_html(&title), &log_chat.to_string()]))).await?;
                }
                Err(e) => {
                    say(bot, reply_chat, trf(state, &lang, "manage_log_channel_unreachable", &[&escape_html(&e.to_string())])).await?;
                }
            }
        }
        "unsetlog" => {
            state.db.del_setting(chat_id, "log_channel");
            say(bot, reply_chat, format!("{} {}", pe("CHECK_CIRCLE"), tr(state, &lang, "manage_log_channel_unset"))).await?;
        }
        "logchannel" => {
            let log_chat = state.db.setting_i64(chat_id, "log_channel", 0);
            if log_chat == 0 {
                say(bot, reply_chat, tr(state, &lang, "manage_no_log_channel")).await?;
            } else {
                say(bot, reply_chat, trf(state, &lang, "manage_log_channel", &[&log_chat.to_string()])).await?;
            }
        }

        // ── Connect (PM se group manage) ──
        "connect" => {
            let target_id: Option<i64> = if !args.trim().is_empty() {
                args.trim().parse().ok()
            } else if !is_private {
                Some(raw_chat_id)
            } else {
                None
            };
            let Some(target_id) = target_id else {
                return usage(bot, reply_chat, state, &lang, &tr(state, &lang, "manage_usage_connect")).await;
            };
            if !state.can_moderate(bot, target_id, uid).await {
                say(bot, reply_chat, tr(state, &lang, "manage_connect_not_admin")).await?;
                return Ok(true);
            }
            state.db.set_setting(0, &format!("connect:{uid}"), &target_id.to_string());
            let title = bot
                .get_chat(ChatId(target_id))
                .await
                .ok()
                .and_then(|c| c.title().map(|t| t.to_string()))
                .unwrap_or_else(|| target_id.to_string());
            say(
                bot,
                reply_chat,
                format!(
                    "{} {}",
                    pe("CHECK_CIRCLE"),
                    trf(
                        state,
                        &lang,
                        "manage_connected",
                        &[&escape_html(&title), &target_id.to_string()],
                    )
                ),
            )
            .await?;
        }
        "disconnect" => {
            let had = state.db.get_setting(0, &format!("connect:{uid}"));
            state.db.del_setting(0, &format!("connect:{uid}"));
            say(
                bot,
                reply_chat,
                match had {
                    Some(id) => format!(
                        "{} {}",
                        pe("CHECK_CIRCLE"),
                        trf(state, &lang, "manage_disconnected", &[&escape_html(&id)])
                    ),
                    None => tr(state, &lang, "manage_not_connected"),
                },
            )
            .await?;
        }
        "connection" => {
            match state.db.get_setting(0, &format!("connect:{uid}")) {
                Some(id) => {
                    let name = match id.parse::<i64>() {
                        Ok(cid) => bot
                            .get_chat(ChatId(cid))
                            .await
                            .ok()
                            .and_then(|c| c.title().map(|t| t.to_string())),
                        Err(_) => None,
                    };
                    say(
                        bot,
                        reply_chat,
                        trf(
                            state,
                            &lang,
                            "manage_connection",
                            &[
                                &name
                                    .map(|n| format!("<b>{}</b>", escape_html(&n)))
                                    .unwrap_or_else(|| tr(state, &lang, "manage_a_group")),
                                &escape_html(&id),
                            ],
                        ),
                    )
                    .await?;
                }
                None => {
                    say(bot, reply_chat, tr(state, &lang, "manage_no_connection")).await?;
                }
            }
        }

        // ── Export / import ──
        "export" => {
            let settings: BTreeMap<String, String> = state
                .db
                .chat_settings(chat_id)
                .into_iter()
                .filter(|(k, _)| k != "tagging")
                .collect();
            let notes: BTreeMap<String, String> = state
                .db
                .list_notes(chat_id)
                .into_iter()
                .filter_map(|n| state.db.get_note(chat_id, &n).map(|c| (n, c)))
                .collect();
            let filters: BTreeMap<String, String> = state
                .db
                .filters_cache
                .iter()
                .filter(|e| e.key().0 == chat_id)
                .map(|e| (e.key().1.clone(), e.value().clone()))
                .collect();
            let mut locks: Vec<String> = state
                .db
                .locks_cache
                .get(&chat_id)
                .map(|s| s.iter().cloned().collect())
                .unwrap_or_default();
            locks.sort();
            let data = ExportData {
                chat_id,
                settings,
                notes,
                filters,
                rules: state.db.rules_cache.get(&chat_id).map(|v| v.clone()),
                locks,
                blacklist: state.db.blacklist_words(chat_id),
            };
            let json = build_export_json(&data);
            let caption = trf(
                state,
                &lang,
                "manage_export_caption",
                &[
                    &chat_id.to_string(),
                    &data.settings.len().to_string(),
                    &data.notes.len().to_string(),
                    &data.filters.len().to_string(),
                    &data.locks.len().to_string(),
                    &data.blacklist.len().to_string(),
                ],
            );
            match bot
                .send_document(
                    reply_chat,
                    InputFile::memory(json.into_bytes()).file_name(format!("aoi-backup-{chat_id}.json")),
                )
                .caption(caption)
                .await
            {
                Ok(_) => {}
                Err(e) => {
                    say(bot, reply_chat, trf(state, &lang, "manage_export_failed", &[&escape_html(&e.to_string())])).await?;
                }
            }
        }
        "import" => {
            let Some(doc) = msg.reply_to_message().and_then(|r| r.document()) else {
                return usage(bot, reply_chat, state, &lang, &tr(state, &lang, "manage_usage_import")).await;
            };
            if doc.file.size > 5 * 1024 * 1024 {
                say(bot, reply_chat, tr(state, &lang, "manage_import_too_big")).await?;
                return Ok(true);
            }
            let downloaded = async {
                let file = bot.get_file(doc.file.id.clone()).await?;
                let mut bytes: Vec<u8> = Vec::new();
                bot.download_file(&file.path, &mut bytes).await?;
                Ok::<Vec<u8>, teloxide::RequestError>(bytes)
            }
            .await;
            let bytes = match downloaded {
                Ok(b) => b,
                Err(e) => {
                    say(bot, reply_chat, trf(state, &lang, "manage_import_download_failed", &[&escape_html(&e.to_string())])).await?;
                    return Ok(true);
                }
            };
            let Some(data) = std::str::from_utf8(&bytes).ok().and_then(parse_export_json) else {
                say(bot, reply_chat, tr(state, &lang, "manage_import_invalid")).await?;
                return Ok(true);
            };
            // Settings (runtime/global keys chhodkar), notes, filters,
            // rules, locks, blacklist — sab apply hota hai (Python locks/
            // blacklist/notes ignore kar deta tha, ye nahi karta).
            let mut applied_settings = 0usize;
            for (key, value) in &data.settings {
                if key == "tagging" || key.starts_with("connect:") || key.starts_with("var:") {
                    continue;
                }
                state.db.set_setting(chat_id, key, value);
                applied_settings += 1;
            }
            for (name, content) in &data.notes {
                let _ = state.db.save_note(chat_id, name, content.clone()).await;
            }
            for (trigger, reply) in &data.filters {
                let _ = state.db.save_filter(chat_id, trigger, reply.clone()).await;
            }
            if let Some(rules) = &data.rules {
                let _ = state.db.set_rules(chat_id, rules.clone()).await;
            }
            let mut applied_locks = 0usize;
            for lock in &data.locks {
                if LOCK_TYPES.contains(&lock.as_str()) {
                    let _ = state.db.set_lock(chat_id, lock, true).await;
                    applied_locks += 1;
                }
            }
            let applied_blacklist = state.db.add_blacklist_words(chat_id, &data.blacklist);
            say(
                bot,
                reply_chat,
                format!(
                    "{} {}",
                    pe("CHECK_CIRCLE"),
                    trf(
                        state,
                        &lang,
                        "manage_import_done",
                        &[
                            &applied_settings.to_string(),
                            &data.notes.len().to_string(),
                            &data.filters.len().to_string(),
                            &tr(
                                state,
                                &lang,
                                if data.rules.is_some() {
                                    "manage_rules_restored"
                                } else {
                                    "manage_rules_unchanged"
                                },
                            ),
                            &applied_locks.to_string(),
                            &applied_blacklist.to_string(),
                        ],
                    )
                ),
            )
            .await?;
        }

        // ── Info / AFK ──
        "id" | "info" => {
            // Tools wala /id pehle route hota hai; ye arm info ke saath
            // merged hai taaki routing badle to bhi profile mile.
            let (target, _) = match resolve_target(bot, msg, args).await {
                Some(t) => t,
                None => (UserId(uid), String::new()),
            };
            let reply_user = msg
                .reply_to_message()
                .and_then(|r| r.from.as_ref())
                .filter(|u| u.id == target)
                .cloned()
                .or_else(|| msg.from.as_ref().filter(|u| u.id == target).cloned());
            let member = if chat_id < 0 {
                bot.get_chat_member(target_chat, target).await.ok()
            } else {
                None
            };
            let user = member.as_ref().map(|m| m.user.clone()).or(reply_user);
            let mut lines: Vec<String> = Vec::new();
            if let Some(u) = &user {
                lines.push(trf(state, &lang, "manage_info_name", &[&escape_html(&u.full_name())]));
                if let Some(uname) = &u.username {
                    lines.push(trf(state, &lang, "manage_info_username", &[&escape_html(uname)]));
                }
                lines.push(trf(
                    state,
                    &lang,
                    "manage_info_bot",
                    &[&tr(state, &lang, if u.is_bot { "manage_yes_bot" } else { "manage_no" })],
                ));
                if let Some(code) = &u.language_code {
                    lines.push(trf(state, &lang, "manage_info_language", &[&escape_html(code)]));
                }
            }
            lines.push(trf(state, &lang, "manage_info_user_id", &[&target.0.to_string()]));
            lines.push(trf(state, &lang, "manage_info_chat_id", &[&chat_id.to_string()]));
            if let Some(m) = &member {
                let status = tr(
                    state,
                    &lang,
                    match m.status() {
                        ChatMemberStatus::Owner => "manage_status_owner",
                        ChatMemberStatus::Administrator => "manage_status_admin",
                        ChatMemberStatus::Member => "manage_status_member",
                        ChatMemberStatus::Restricted => "manage_status_restricted",
                        ChatMemberStatus::Left => "manage_status_left",
                        ChatMemberStatus::Banned => "manage_status_banned",
                    },
                );
                lines.push(trf(state, &lang, "manage_info_status", &[&status]));
                if let Some(title) = m.custom_title() {
                    lines.push(trf(state, &lang, "manage_info_admin_title", &[&escape_html(title)]));
                }
            }
            if let Ok(chat) = bot.get_chat(ChatId(target.0 as i64)).await {
                if let Some(bio) = chat.bio() {
                    if !bio.is_empty() {
                        lines.push(trf(state, &lang, "manage_info_bio", &[&escape_html(bio)]));
                    }
                }
            }
            if user.is_none() && member.is_none() {
                lines.push(tr(state, &lang, "manage_info_no_profile"));
            }
            say(bot, reply_chat, lines.join("\n")).await?;
        }
        "afk" => {
            if let Some(u) = msg.from.as_ref() {
                let reason = if args.trim().is_empty() {
                    "AFK".to_string()
                } else {
                    args.trim().to_string()
                };
                state
                    .db
                    .afk_cache
                    .insert(u.id.0, (reason.clone(), Utc::now().timestamp()));
                say(
                    bot,
                    reply_chat,
                    trf(
                        state,
                        &lang,
                        "manage_afk",
                        &[&escape_html(&u.first_name), &escape_html(&reason)],
                    ),
                )
                .await?;
            }
        }
        _ => return Ok(false),
    }
    Ok(true)
}

/// TagAll ke members: pehle assistant userbot (MTProto `get_participants`,
/// Python bhi userbot se leta tha), warna admins + auth users.
/// Return (members, userbot se mile?).
async fn tagall_members(
    bot: &Bot,
    state: &Arc<AppState>,
    chat_id: i64,
    target_chat: ChatId,
) -> (Vec<(u64, String)>, bool) {
    let lang = state.db.get_lang(chat_id).await;
    #[cfg(feature = "mtproto")]
    {
        if let Some(inst) = state.assistants.assign_for_chat(chat_id) {
            if let Some(client) = state.assistants.get_client(inst.index) {
                if let Ok(participants) = client.get_participants(chat_id, 1000).await {
                    let members: Vec<(u64, String)> = participants
                        .into_iter()
                        .filter(|p| {
                            !p.user.bot
                                && p.user.id > 0
                                && !matches!(
                                    p.status,
                                    ferogram::ParticipantStatus::Left
                                        | ferogram::ParticipantStatus::Banned
                                )
                        })
                        .map(|p| {
                            (
                                p.user.id as u64,
                                p.user
                                    .first_name
                                    .clone()
                                    .unwrap_or_else(|| tr(state, &lang, "manage_user_label")),
                            )
                        })
                        .collect();
                    if !members.is_empty() {
                        return (members, true);
                    }
                }
            }
        }
    }
    // Fallback: Bot API full member list nahi deta.
    let mut members: Vec<(u64, String)> = Vec::new();
    if let Ok(admins) = bot.get_chat_administrators(target_chat).await {
        for m in admins.iter().filter(|m| !m.user.is_bot) {
            members.push((m.user.id.0, m.user.full_name()));
        }
    }
    if let Some(auth) = state.db.auth_users_cache.get(&chat_id) {
        for id in auth.iter() {
            if !members.iter().any(|(m, _)| m == id) {
                members.push((*id, tr(state, &lang, "manage_user_label")));
            }
        }
    }
    (members, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duration_parsing() {
        assert_eq!(parse_duration_secs("30m"), Some(1800));
        assert_eq!(parse_duration_secs("2h"), Some(7200));
        assert_eq!(parse_duration_secs("3d"), Some(259200));
        assert_eq!(parse_duration_secs("1w"), Some(604800));
        assert_eq!(parse_duration_secs("0m"), None);
        assert_eq!(parse_duration_secs("abc"), None);
        assert_eq!(parse_duration_secs("10x"), None);
        // Multibyte unit par panic nahi hona chahiye.
        assert_eq!(parse_duration_secs("1é"), None);
        // 366 din se zyada clamp (warna permanent ban ban jata).
        assert_eq!(parse_duration_secs("9999d"), Some(366 * 86400));
    }

    #[test]
    fn on_off_and_mode_parsing() {
        assert_eq!(parse_on_off("on"), Some(true));
        assert_eq!(parse_on_off(" OFF "), Some(false));
        assert_eq!(parse_on_off("enable"), Some(true));
        assert_eq!(parse_on_off("maybe"), None);
        assert_eq!(parse_mode("BAN", &["delete", "mute", "kick", "ban"]), Some("ban"));
        assert_eq!(parse_mode("warn", &["delete", "mute", "kick", "ban"]), None);
    }

    #[test]
    fn csv_add_remove() {
        let (v, added) = csv_add(None, "pack1");
        assert_eq!(v, "pack1");
        assert!(added);
        let (v, added) = csv_add(Some(&v), "PACK1");
        assert_eq!(v, "pack1");
        assert!(!added);
        let (v, _) = csv_add(Some(&v), "pack2");
        assert_eq!(v, "pack1,pack2");
        let (v, removed) = csv_remove(Some(&v), "pack1");
        assert_eq!(v, "pack2");
        assert!(removed);
        let (v, removed) = csv_remove(Some(&v), "nope");
        assert_eq!(v, "pack2");
        assert!(!removed);
        assert!(parse_csv(None).is_empty());
        assert_eq!(parse_csv(Some(" a, ,b ")), vec!["a".to_string(), "b".to_string()]);
    }

    #[test]
    fn media_note_roundtrip() {
        let encoded = encode_media_note("photo", "AgACAgIAAxkBAAI", "hello <b>world</b>");
        let (kind, file_id, caption) = decode_media_note(&encoded).unwrap();
        assert_eq!(kind, "photo");
        assert_eq!(file_id, "AgACAgIAAxkBAAI");
        assert_eq!(caption, "hello <b>world</b>");
        // Caption me newline bhi safe hai (pehla newline separator hai).
        let encoded = encode_media_note("video", "BAACAgI", "line1\nline2");
        assert_eq!(decode_media_note(&encoded).unwrap().2, "line1\nline2");
        // Plain text note media nahi hai.
        assert!(decode_media_note("just a note").is_none());
        assert!(decode_media_note("media:photo:xyz").is_none());
    }

    #[test]
    fn purge_range() {
        assert_eq!(purge_id_range(5, 8), vec![5, 6, 7, 8]);
        assert_eq!(purge_id_range(8, 5), Vec::<i32>::new());
        assert_eq!(purge_id_range(3, 3), vec![3]);
    }

    #[test]
    fn export_json_roundtrip() {
        let mut data = ExportData {
            chat_id: -100123,
            rules: Some("no spam".to_string()),
            locks: vec!["url".to_string(), "sticker".to_string()],
            blacklist: vec!["badword".to_string()],
            ..Default::default()
        };
        data.settings.insert("warn_limit".to_string(), "5".to_string());
        data.settings.insert("welcome_on".to_string(), "1".to_string());
        data.notes.insert("hi".to_string(), "hello".to_string());
        data.notes.insert(
            "pic".to_string(),
            encode_media_note("photo", "file123", "cap"),
        );
        data.filters.insert("hello".to_string(), "hi there".to_string());

        let json = build_export_json(&data);
        let parsed = parse_export_json(&json).unwrap();
        assert_eq!(parsed, data);
    }

    #[test]
    fn export_json_python_legacy_shape() {
        // Python export: welcome top-level string, notes sirf naam,
        // blacklist "blacklists" key me bhi aa sakta hai.
        let legacy = r#"{
            "chat_id": -100999,
            "rules": "be nice",
            "welcome": "Hi {first}!",
            "locks": ["url"],
            "blacklists": ["spam"],
            "notes": ["only", "names"]
        }"#;
        let parsed = parse_export_json(legacy).unwrap();
        assert_eq!(parsed.chat_id, -100999);
        assert_eq!(parsed.rules.as_deref(), Some("be nice"));
        assert_eq!(
            parsed.settings.get("welcome_text").map(|s| s.as_str()),
            Some("Hi {first}!")
        );
        assert_eq!(parsed.locks, vec!["url".to_string()]);
        assert_eq!(parsed.blacklist, vec!["spam".to_string()]);
        // Naam-only notes content ke bina import nahi hote.
        assert!(parsed.notes.is_empty());
        assert!(parse_export_json("not json").is_none());
        assert!(parse_export_json("[1,2]").is_none());
    }

    #[test]
    fn mention_escapes_html() {
        assert_eq!(
            mention_html(42, "<b>x</b>", "user"),
            "<a href=\"tg://user?id=42\">&lt;b&gt;x&lt;/b&gt;</a>"
        );
        assert!(mention_html(42, "", "user").contains(">user</a>"));
    }

    #[test]
    fn all_manage_cmds_unique_and_public_subset() {
        let mut seen = std::collections::HashSet::new();
        for c in ALL_MANAGE_CMDS {
            assert!(seen.insert(c), "duplicate cmd {c}");
        }
        for c in PUBLIC_CMDS.iter().chain(SUDO_ONLY_CMDS.iter()) {
            assert!(ALL_MANAGE_CMDS.contains(c), "{c} not in ALL list");
        }
    }
}
