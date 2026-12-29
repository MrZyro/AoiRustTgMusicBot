//! Teloxide Telegram Bot API dispatcher with multi-prefix command routing
//! (`/`, `!`, `%`, `,`, `@`, `#`), localized command alias resolution,
//! full callback query routing, inline queries, bot avatar caching, and
//! the group-management watchers (welcome/goodbye, anti-edit, join
//! requests, locks/blacklist/flood/biolink/abuse/nsfw enforcement,
//! AFK/filter/note/report triggers) that Python ran as separate
//! `on_message` watcher groups.

mod audit;
mod playback;
use playback::PlaybackCommands;
pub(crate) use playback::{Answer, PlaybackRequest};
#[cfg(test)]
mod routing_tests;
use audit::AuditLog;
use crate::core::AppState;
use crate::plugins::{admins, manage, play, sudo, tools};
use crate::utils::premium_emoji::escape_html;
use crate::utils::rich_msg::format_lang;
use crate::utils::thumbnails::BOT_AVATAR_CACHE_PATH;
use dashmap::DashMap;
use std::collections::HashSet;
use std::path::Path;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use teloxide::prelude::*;
use teloxide::types::{
    ChatId, ChatJoinRequest, ChatMemberStatus, ChatMemberUpdated, ChatPermissions,
    InlineKeyboardButton, InlineKeyboardMarkup, InlineQueryResult, InlineQueryResultArticle,
    InputMessageContent, InputMessageContentText, MessageEntityKind, ParseMode, ReplyParameters,
    UpdateKind, User, UserId,
};
use tracing::info;

const PREFIXES: &[char] = &['/', '!', '%', ',', '@', '#'];

fn t(state: &AppState, lang: &str, key: &str) -> String {
    state.i18n.get(lang, key)
}

fn tf(state: &AppState, lang: &str, key: &str, args: &[&str]) -> String {
    format_lang(&state.i18n.get(lang, key), args)
}

/// Like `t`, but falls back to the built-in English `default` when the
/// key is not in the language files yet (never shows a raw key name).
fn td(state: &AppState, lang: &str, key: &str, default: &str) -> String {
    let v = t(state, lang, key);
    if v == key {
        default.to_string()
    } else {
        v
    }
}

fn tfd(state: &AppState, lang: &str, key: &str, default: &str, args: &[&str]) -> String {
    format_lang(&td(state, lang, key, default), args)
}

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

// ── Pure helpers (unit-tested) ──────────────────────────────────────────

/// Word-boundary-ish contains: `needle` occurs in `haystack` (both already
/// lowercased by caller where needed) not glued to other alphanumeric
/// chars. Mirrors Python's `(?:^|\W)word(?:$|\W)` blacklist/filter match,
/// so "spam" matches "this spam!" but not "spammer".
pub fn contains_word(haystack: &str, needle: &str) -> bool {
    let needle = needle.trim();
    if needle.is_empty() || needle.len() > haystack.len() {
        return false;
    }
    let hay: Vec<char> = haystack.chars().collect();
    let ndl: Vec<char> = needle.chars().collect();
    if ndl.len() > hay.len() {
        return false;
    }
    for start in 0..=(hay.len() - ndl.len()) {
        if hay[start..start + ndl.len()] != ndl[..] {
            continue;
        }
        let before_ok = start == 0 || !hay[start - 1].is_alphanumeric();
        let end = start + ndl.len();
        let after_ok = end == hay.len() || !hay[end].is_alphanumeric();
        if before_ok && after_ok {
            return true;
        }
    }
    false
}

/// First blacklist word (lowercase list) present in `text`, if any.
pub fn blacklist_hit<'a>(text_lower: &str, words: &'a [String]) -> Option<&'a str> {
    words
        .iter()
        .find(|w| contains_word(text_lower, &w.to_ascii_lowercase()))
        .map(|w| w.as_str())
}

/// Anti-flood sliding window: given past message timestamps (unix secs,
/// any order) plus `now`, decide whether this message reaches `limit`
/// messages inside `window_secs`. Returns the pruned timestamp list to
/// store (including `now`, unless the limit tripped — then empty, so a
/// punished user starts fresh like Python's state reset).
pub fn flood_check(
    past: &[i64],
    now: i64,
    limit: i64,
    window_secs: i64,
) -> (bool, Vec<i64>) {
    if limit < 2 {
        return (false, Vec::new());
    }
    let mut kept: Vec<i64> = past
        .iter()
        .copied()
        .filter(|t| now - *t < window_secs && *t <= now)
        .collect();
    kept.push(now);
    if kept.len() as i64 >= limit {
        (true, Vec::new())
    } else {
        (false, kept)
    }
}

/// What a message *is*, distilled for lock detection so the decision is a
/// pure function. Built from a teloxide `Message` in `message_kinds`.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct MsgKinds {
    pub text: bool,
    pub command: bool,
    pub url: bool,
    pub sticker: bool,
    pub photo: bool,
    pub video: bool,
    pub audio: bool,
    pub voice: bool,
    pub document: bool,
    pub gif: bool,
    pub forward: bool,
    pub media: bool,
    pub emoji: bool,
    pub bot_sender: bool,
    pub inline: bool,
    pub game: bool,
    pub poll: bool,
    pub contact: bool,
    pub location: bool,
}

/// Does any active lock in `locks` match this message? Lock names follow
/// manage::LOCK_TYPES (`all,msg,media,sticker,gif,game,inline,url,photo,
/// video,audio,voice,document,forward,bot,command,emoji`) plus the
/// `text/poll/contact/location` types.
pub fn lock_matches(locks: &HashSet<String>, k: &MsgKinds) -> Option<&'static str> {
    let hit = |name: &'static str, cond: bool| -> Option<&'static str> {
        if cond && locks.contains(name) {
            Some(name)
        } else {
            None
        }
    };
    // `all`/`msg` lock every message (Python `text` = text only, below).
    if locks.contains("all") {
        return Some("all");
    }
    if locks.contains("msg") {
        return Some("msg");
    }
    hit("sticker", k.sticker)
        .or_else(|| hit("photo", k.photo))
        .or_else(|| hit("video", k.video))
        .or_else(|| hit("audio", k.audio))
        .or_else(|| hit("voice", k.voice))
        .or_else(|| hit("document", k.document))
        .or_else(|| hit("gif", k.gif))
        .or_else(|| hit("forward", k.forward))
        .or_else(|| hit("media", k.media))
        .or_else(|| hit("url", k.url))
        .or_else(|| hit("command", k.command))
        .or_else(|| hit("emoji", k.emoji))
        .or_else(|| hit("bot", k.bot_sender))
        .or_else(|| hit("inline", k.inline))
        .or_else(|| hit("game", k.game))
        .or_else(|| hit("poll", k.poll))
        .or_else(|| hit("contact", k.contact))
        .or_else(|| hit("location", k.location))
        .or_else(|| hit("text", k.text))
}

fn contains_emoji(text: &str) -> bool {
    text.chars().any(|c| {
        matches!(c as u32,
            0x1F000..=0x1FAFF   // emoticons, pictographs, transport, supplemental
            | 0x2600..=0x27BF   // misc symbols + dingbats
            | 0xFE0F            // variation selector-16
        )
    })
}

fn text_has_url(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("http://")
        || lower.contains("https://")
        || lower.contains("t.me/")
        || lower.contains("www.")
}

/// Bio-link test, same shape as Python `_LINK_RE` (incl. bare `@username`).
fn bio_has_link(bio: &str) -> bool {
    if text_has_url(bio) {
        return true;
    }
    // @username with >= 4 word chars
    let chars: Vec<char> = bio.chars().collect();
    for (i, c) in chars.iter().enumerate() {
        if *c == '@' {
            let run = chars[i + 1..]
                .iter()
                .take_while(|ch| ch.is_alphanumeric() || **ch == '_')
                .count();
            if run >= 4 {
                return true;
            }
        }
    }
    false
}

fn message_kinds(msg: &Message) -> MsgKinds {
    let text = msg.text().or_else(|| msg.caption()).unwrap_or("");
    let entities_url = msg
        .entities()
        .into_iter()
        .chain(msg.caption_entities())
        .flatten()
        .any(|e| matches!(e.kind, MessageEntityKind::Url | MessageEntityKind::TextLink { .. }));
    let custom_emoji = msg
        .entities()
        .into_iter()
        .chain(msg.caption_entities())
        .flatten()
        .any(|e| matches!(e.kind, MessageEntityKind::CustomEmoji { .. }));
    let sticker = msg.sticker().is_some();
    let photo = msg.photo().is_some();
    let video = msg.video().is_some() || msg.video_note().is_some();
    let audio = msg.audio().is_some();
    let voice = msg.voice().is_some();
    let document = msg.document().is_some();
    let gif = msg.animation().is_some();
    MsgKinds {
        text: msg.text().is_some(),
        command: parse_command(text).is_some(),
        url: entities_url || text_has_url(text),
        sticker,
        photo,
        video,
        audio,
        voice,
        document,
        gif,
        forward: msg.forward_origin().is_some(),
        media: sticker || photo || video || audio || voice || document || gif,
        emoji: custom_emoji || contains_emoji(text),
        bot_sender: msg.from.as_ref().map(|u| u.is_bot).unwrap_or(false),
        inline: msg.via_bot.is_some(),
        game: msg.game().is_some(),
        poll: msg.poll().is_some(),
        contact: msg.contact().is_some(),
        location: msg.location().is_some() || msg.venue().is_some(),
    }
}

/// Comma-separated id list setting (`biofree`, `nsfwfree`, ...).
fn setting_id_list(state: &AppState, chat_id: i64, key: &str) -> HashSet<u64> {
    state
        .db
        .get_setting(chat_id, key)
        .map(|v| {
            v.split(',')
                .filter_map(|s| s.trim().parse::<u64>().ok())
                .collect()
        })
        .unwrap_or_default()
}

fn setting_word_list(state: &AppState, chat_id: i64, key: &str) -> HashSet<String> {
    state
        .db
        .get_setting(chat_id, key)
        .map(|v| {
            v.split(',')
                .map(|s| s.trim().to_ascii_lowercase())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

/// Standard member permissions restored after lockdown / welcomemute
/// (Python `build_unmute_permissions`). NOT `ChatPermissions::all()` —
/// that would also grant pin/change-info/manage-topics.
fn standard_member_perms() -> ChatPermissions {
    ChatPermissions::SEND_MESSAGES
        | ChatPermissions::SEND_AUDIOS
        | ChatPermissions::SEND_DOCUMENTS
        | ChatPermissions::SEND_PHOTOS
        | ChatPermissions::SEND_VIDEOS
        | ChatPermissions::SEND_VIDEO_NOTES
        | ChatPermissions::SEND_VOICE_NOTES
        | ChatPermissions::SEND_POLLS
        | ChatPermissions::SEND_OTHER_MESSAGES
        | ChatPermissions::ADD_WEB_PAGE_PREVIEWS
        | ChatPermissions::INVITE_USERS
}

fn user_mention_html(user: &User) -> String {
    format!(
        "<a href=\"tg://user?id={}\">{}</a>",
        user.id.0,
        escape_html(&user.first_name)
    )
}

fn fmt_duration(secs: i64) -> String {
    let secs = secs.max(0);
    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3600 {
        format!("{}m {}s", secs / 60, secs % 60)
    } else if secs < 86400 {
        format!("{}h {}m", secs / 3600, (secs % 3600) / 60)
    } else {
        format!("{}d {}h", secs / 86400, (secs % 86400) / 3600)
    }
}

// ── In-memory watcher state (process-local, like Python's dicts) ────────

/// (chat_id, user_id) -> recent message timestamps for anti-flood.
fn flood_state() -> &'static DashMap<(i64, u64), Vec<i64>> {
    static STATE: OnceLock<DashMap<(i64, u64), Vec<i64>>> = OnceLock::new();
    STATE.get_or_init(DashMap::new)
}

/// user_id -> (bio has link, checked at). 10-minute TTL like Python, so a
/// biolink chat does not cost a getChat API call per message.
fn bio_cache() -> &'static DashMap<u64, (bool, Instant)> {
    static CACHE: OnceLock<DashMap<u64, (bool, Instant)>> = OnceLock::new();
    CACHE.get_or_init(DashMap::new)
}

/// lowercase username -> user_id, learned from messages we see, so AFK
/// `@username` mentions can resolve without an API call (Bot API has no
/// username->user lookup). Only users seen since startup resolve.
fn username_cache() -> &'static DashMap<String, u64> {
    static CACHE: OnceLock<DashMap<String, u64>> = OnceLock::new();
    CACHE.get_or_init(DashMap::new)
}

// Teloxide normally queues a chat's updates behind one another. A call
// ending must be able to interrupt a slow /play or /playplaylist in that chat.
fn update_key(update: &Update) -> Option<ChatId> {
    match &update.kind {
        UpdateKind::Message(msg) | UpdateKind::ChannelPost(msg)
            if msg.video_chat_ended().is_some() => None,
        _ => update.chat().map(|chat| chat.id),
    }
}

pub async fn run_bot(state: Arc<AppState>) -> anyhow::Result<()> {
    let bot = Bot::new(state.config.bot_token.clone());
    state.voice.attach_bot(bot.clone());
    let me = state.tg_rich.bot_info().await?;
    let bot_id = me.id;
    info!("Bot authenticated as @{} (id={bot_id})", me.username);
    if let Ok(mut info_guard) = state.bot_info.write() {
        *info_guard = me;
    }

    if state.config.set_cmds {
        if let Err(e) = state.tg_rich.configure_callbacks().await {
            tracing::warn!("Could not set callback mode (Bot API 10.5), using server default: {e}");
        }
        use teloxide::types::BotCommand;
        // Default (English) command-menu descriptions; localized menus
        // would need set_my_commands with a language_code per language.
        let cmds = [
            ("play", "cmd_desc_play", "Play a song in voice chat"),
            ("vplay", "cmd_desc_vplay", "Play video in voice chat"),
            ("playforce", "cmd_desc_playforce", "Force play (replace current)"),
            ("pause", "cmd_desc_pause", "Pause playback"),
            ("resume", "cmd_desc_resume", "Resume playback"),
            ("skip", "cmd_desc_skip", "Skip current track"),
            ("stop", "cmd_desc_stop", "Stop and clear queue"),
            ("queue", "cmd_desc_queue", "Show queue"),
            ("shuffle", "cmd_desc_shuffle", "Shuffle queue"),
            ("loop", "cmd_desc_loop", "Loop mode"),
            ("seek", "cmd_desc_seek", "Seek forward (seconds)"),
            ("autoplay", "cmd_desc_autoplay", "Autoplay on/off"),
            ("channelplay", "cmd_desc_channelplay", "Link a channel for cplay"),
            ("cplay", "cmd_desc_cplay", "Play in linked channel"),
            ("song", "cmd_desc_song", "Download a song"),
            ("lyrics", "cmd_desc_lyrics", "Get lyrics"),
            ("ping", "cmd_desc_ping", "Bot ping / stats"),
            ("help", "cmd_desc_help", "Help menu"),
            ("settings", "cmd_desc_settings", "Group settings"),
            ("start", "cmd_desc_start", "Start the bot"),
        ]
        .iter()
        .map(|(c, k, d)| BotCommand::new(*c, td(&state, "en", k, d)))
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

    // NOTE: teloxide derives the getUpdates `allowed_updates` hint from
    // these branches, so edited_message / chat_member / chat_join_request
    // updates are actually delivered (they are not in Telegram's default
    // set for chat_member).
    let handler = dptree::entry()
        .branch(Update::filter_message().endpoint(handle_message))
        .branch(Update::filter_channel_post().endpoint(handle_channel_post))
        .branch(Update::filter_edited_message().endpoint(handle_edited_message))
        .branch(Update::filter_chat_member().endpoint(handle_chat_member))
        .branch(Update::filter_chat_join_request().endpoint(handle_chat_join_request))
        .branch(Update::filter_callback_query().endpoint(handle_callback))
        .branch(Update::filter_inline_query().endpoint(handle_inline_query));

    let audit = AuditLog::start(state.clone());
    Dispatcher::builder(bot, handler)
        .distribution_function(update_key)
        .dependencies(dptree::deps![state, audit, PlaybackCommands::default()])
        .enable_ctrlc_handler()
        .build()
        .dispatch()
        .await;

    Ok(())
}

// ── Enforcement watchers ────────────────────────────────────────────────

/// (chat_id, user_id) -> (is_admin, checked_at). Enforcement runs on every
/// message in protected chats; a getChatMember API call per message is too
/// expensive (Python cached `adminlist` the same way). 5-minute TTL.
fn admin_cache() -> &'static DashMap<(i64, u64), (bool, Instant)> {
    static CACHE: OnceLock<DashMap<(i64, u64), (bool, Instant)>> = OnceLock::new();
    CACHE.get_or_init(DashMap::new)
}

pub(crate) fn clear_admin_cache(chat_id: i64) {
    admin_cache().retain(|(chat, _), _| *chat != chat_id);
}

async fn is_admin_cached(bot: &Bot, state: &AppState, chat_id: i64, user_id: u64) -> bool {
    if user_id == 0 {
        return false;
    }
    if let Some(entry) = admin_cache().get(&(chat_id, user_id)) {
        if entry.1.elapsed() < Duration::from_secs(300) {
            return entry.0;
        }
    }
    let is_admin = state.is_chat_admin(bot, chat_id, user_id).await;
    if admin_cache().len() > 20_000 {
        admin_cache().clear();
    }
    admin_cache().insert((chat_id, user_id), (is_admin, Instant::now()));
    is_admin
}

/// Delete the message, then apply a blacklist/flood punishment mode
/// (`delete|mute|kick|ban`; unknown values behave as `delete`).
async fn punish(bot: &Bot, msg: &Message, user_id: u64, mode: &str) {
    let _ = bot.delete_message(msg.chat.id, msg.id).await;
    match mode {
        "mute" => {
            let _ = bot
                .restrict_chat_member(msg.chat.id, UserId(user_id), ChatPermissions::empty())
                .await;
        }
        "kick" => {
            let _ = bot.ban_chat_member(msg.chat.id, UserId(user_id)).await;
            let _ = bot.unban_chat_member(msg.chat.id, UserId(user_id)).await;
        }
        "ban" => {
            let _ = bot.ban_chat_member(msg.chat.id, UserId(user_id)).await;
        }
        _ => {}
    }
}

const ABUSE_WORDS: &[&str] = &[
    "madarchod", "bhenchod", "bhosdike", "bsdk", "chutiya", "gandu", "randi", "mc", "bc",
    "harami", "kutta", "kamina", "fuck", "fucker", "motherfucker", "bitch", "asshole",
    "bastard", "slut", "whore",
];
/// Python NSFW guard is keyword-only (no sticker/photo detection).
const NSFW_WORDS: &[&str] = &[
    "porn", "xxx", "hentai", "nudes", "sexvideo", "xnxx", "xvideos", "pornhub",
];

fn word_set_hit(text_lower: &str, words: &[&str]) -> bool {
    // Token set like Python `set(re.findall(r"[a-zA-Z0-9]+", text.lower()))`.
    let tokens: HashSet<&str> = text_lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|t| !t.is_empty())
        .collect();
    words.iter().any(|w| tokens.contains(w))
}

/// Run the group enforcement watchers on one message. Returns `true` when
/// the message was deleted/punished and must not be processed further.
/// Exempt: owner/sudo, approved users, chat admins, anonymous admins.
/// No admin API call is made when no enforcement feature is active.
async fn enforce_message(
    bot: &Bot,
    msg: &Message,
    state: &AppState,
    privileged: bool,
    anon_admin: bool,
) -> bool {
    let chat_id = msg.chat.id.0;
    let Some(sender) = msg.from.as_ref() else {
        return false;
    };
    let user_id = sender.id.0;
    let db = &state.db;

    let lockdown = db.setting_bool(chat_id, "lockdown", false);
    let nightmode = db.setting_bool(chat_id, "nightmode", false);
    let locks: HashSet<String> = db
        .locks_cache
        .get(&chat_id)
        .map(|s| s.iter().cloned().collect())
        .unwrap_or_default();
    let bl_words = db.blacklist_words(chat_id);
    let blstickers = setting_word_list(state, chat_id, "blstickers");
    let flood_limit = db.setting_i64(chat_id, "flood_limit", 0);
    let biolink = db.setting_bool(chat_id, "biolink", false);
    let abuse = db.setting_bool(chat_id, "abuse", false);
    let nsfw = db.setting_bool(chat_id, "nsfw", false);
    let mediadelete = db.setting_bool(chat_id, "mediadelete", false);
    let msgdelete = db.setting_bool(chat_id, "msgdelete", false);

    let any_active = lockdown
        || nightmode
        || !locks.is_empty()
        || !bl_words.is_empty()
        || !blstickers.is_empty()
        || flood_limit >= 2
        || biolink
        || abuse
        || nsfw
        || mediadelete
        || msgdelete;
    if !any_active {
        return false;
    }
    if privileged || anon_admin || db.is_approved(chat_id, user_id) {
        return false;
    }
    if is_admin_cached(bot, state, chat_id, user_id).await {
        return false;
    }

    let text = msg.text().or_else(|| msg.caption()).unwrap_or("");
    let text_lower = text.to_ascii_lowercase();
    let kinds = message_kinds(msg);

    // 1. Lockdown / nightmode: nobody non-exempt talks.
    if lockdown || nightmode {
        let _ = bot.delete_message(msg.chat.id, msg.id).await;
        return true;
    }

    // 2. Message-type locks.
    if let Some(kind) = lock_matches(&locks, &kinds) {
        if let Err(e) = bot.delete_message(msg.chat.id, msg.id).await {
            tracing::warn!("Cannot enforce lock {kind} in {chat_id} (check Delete messages permission): {e}");
        }
        return true;
    }

    // 3. Blacklisted sticker pack.
    if let Some(set_name) = msg.sticker().and_then(|s| s.set_name.as_deref()) {
        if blstickers.contains(&set_name.to_ascii_lowercase()) {
            let mode = db
                .get_setting(chat_id, "blsticker_mode")
                .unwrap_or_else(|| "delete".to_string());
            punish(bot, msg, user_id, &mode).await;
            return true;
        }
    }

    // 4. Blacklisted words.
    if !text_lower.is_empty() && blacklist_hit(&text_lower, &bl_words).is_some() {
        let mode = db
            .get_setting(chat_id, "blacklist_mode")
            .unwrap_or_else(|| "delete".to_string());
        punish(bot, msg, user_id, &mode).await;
        return true;
    }

    // 5. Anti-abuse / NSFW keywords.
    if abuse && word_set_hit(&text_lower, ABUSE_WORDS) {
        let _ = bot.delete_message(msg.chat.id, msg.id).await;
        let count = db.setting_i64(chat_id, "abuse_count", 0) + 1;
        db.set_setting(chat_id, "abuse_count", &count.to_string());
        return true;
    }
    if nsfw
        && !setting_id_list(state, chat_id, "nsfwfree").contains(&user_id)
        && word_set_hit(&text_lower, NSFW_WORDS)
    {
        let _ = bot.delete_message(msg.chat.id, msg.id).await;
        return true;
    }

    // 6. Bio-link guard (cached 10 min per user; getChat of the user's
    //    private chat exposes `bio`).
    if biolink && !setting_id_list(state, chat_id, "biofree").contains(&user_id) {
        let cached = bio_cache()
            .get(&user_id)
            .filter(|e| e.1.elapsed() < Duration::from_secs(600))
            .map(|e| e.0);
        let has_link = match cached {
            Some(v) => v,
            None => {
                let bio = bot
                    .get_chat(ChatId(user_id as i64))
                    .await
                    .ok()
                    .and_then(|info| match info.kind {
                        teloxide::types::ChatFullInfoKind::Private(p) => p.bio,
                        _ => None,
                    })
                    .unwrap_or_default();
                let v = bio_has_link(&bio);
                if bio_cache().len() > 20_000 {
                    bio_cache().clear();
                }
                bio_cache().insert(user_id, (v, Instant::now()));
                v
            }
        };
        if has_link {
            let _ = bot.delete_message(msg.chat.id, msg.id).await;
            return true;
        }
    }

    // 7. Anti-flood: per (chat, user) sliding window, 10s like Python.
    if flood_limit >= 2 {
        let now = chrono::Utc::now().timestamp();
        let key = (chat_id, user_id);
        let past = flood_state()
            .get(&key)
            .map(|v| v.clone())
            .unwrap_or_default();
        let (tripped, kept) = flood_check(&past, now, flood_limit, 10);
        if kept.is_empty() {
            flood_state().remove(&key);
        } else {
            flood_state().insert(key, kept);
        }
        if tripped {
            let mode = db
                .get_setting(chat_id, "flood_mode")
                .unwrap_or_else(|| "mute".to_string());
            punish(bot, msg, user_id, &mode).await;
            let lang = state.db.get_lang(chat_id).await;
            let action = match mode.as_str() {
                "ban" => td(state, &lang, "flood_action_banned", "banned"),
                "kick" => td(state, &lang, "flood_action_kicked", "kicked"),
                _ => td(state, &lang, "flood_action_muted", "muted"),
            };
            let _ = bot
                .send_message(
                    msg.chat.id,
                    tfd(
                        state,
                        &lang,
                        "antiflood_notice",
                        "⚠️ <b>Anti-flood</b> — {0} was <b>{1}</b> for flooding.",
                        &[&user_mention_html(sender), &action],
                    ),
                )
                .parse_mode(ParseMode::Html)
                .await;
            return true;
        }
    }

    // 8. Delayed auto-delete (non-consuming): media first, else any msg.
    let delay = if mediadelete && kinds.media {
        Some(db.setting_i64(chat_id, "mediadelay", 60))
    } else if msgdelete {
        Some(db.setting_i64(chat_id, "msgdelay", 60))
    } else {
        None
    };
    if let Some(delay) = delay {
        let delay = delay.clamp(5, 3600) as u64;
        let bot_bg = bot.clone();
        let (cid, mid) = (msg.chat.id, msg.id);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(delay)).await;
            let _ = bot_bg.delete_message(cid, mid).await;
        });
    }

    false
}

/// Route non-playback commands after the ordered music dispatcher.
async fn dispatch_command(
    bot: &Bot,
    msg: &Message,
    state: &Arc<AppState>,
    cmd: &str,
    args: &str,
    resolved_key: &str,
) -> ResponseResult<bool> {
    if cmd == "channelplay" || resolved_key == "CHANNELPLAY_COMMAND" {
        play::handle_channelplay(bot, msg, state, args).await?;
        return Ok(true);
    }
    if matches!(cmd, "autoplay" | "cautoplay") {
        play::handle_autoplay(bot, msg, state, cmd, args).await?;
        return Ok(true);
    }
    if cmd == "playmode" || resolved_key == "PLAYMODE_COMMAND" {
        play::handle_playmode(bot, msg, state).await?;
        return Ok(true);
    }

    // Bare /mute and /unmute were claimed by the music dispatcher.
    if matches!(cmd, "mute" | "unmute") {
        return manage::handle_manage_command(bot, msg, state, cmd, args).await;
    }
    if matches!(cmd, "auth" | "unauth" | "authusers" | "reboot"
        | "activevoice" | "activevc" | "activevideo" | "activevd" | "ac")
    {
        admins::handle_admin_music_command(bot, msg, state, cmd, args).await?;
        return Ok(true);
    }

    // 4. Play-family panels with their own bool entry points.
    if matches!(
        cmd,
        "playlist" | "deleteplaylist" | "delplaylist"
    ) && play::handle_playlist_command(msg, state, cmd, args).await?
    {
        return Ok(true);
    }
    if matches!(cmd, "instantplay" | "streammode")
        && play::handle_instantplay_command(bot, msg, state, cmd, args).await?
    {
        return Ok(true);
    }
    if matches!(cmd, "set_video_limit" | "videomode")
        && play::handle_video_limit_command(bot, msg, state, cmd, args).await?
    {
        return Ok(true);
    }

    // 5. Owner & sudo (self-matching, fall-through)
    if sudo::handle_sudo_command(bot, msg, state, cmd, args).await? {
        return Ok(true);
    }

    // 6. Bot UI & tools (self-matching, fall-through): start/help/settings/
    //    lang/ping/stats/queue/lyrics/song/id/speedtest + privacy, reload,
    //    admincache, hot, topplayed, lyricsstatus, lyricson, lyricsenable,
    //    lyricsoff, lyricsdisable, lyricslang, lyricslanguage, lyricsget,
    //    lyricsfind, disable, enable, disabled.
    if tools::handle_bot_and_tools_command(bot, msg, state, cmd, args).await? {
        return Ok(true);
    }

    // 7. Group management (self-matching, fall-through)
    manage::handle_manage_command(bot, msg, state, cmd, args).await
}

// A linked /cplay channel delivers service messages as channel_post.
async fn handle_channel_post(msg: Message, state: Arc<AppState>) -> ResponseResult<()> {
    if msg.video_chat_ended().is_some() {
        let _ = state.voice.stop_stream(msg.chat.id.0).await;
    }
    Ok(())
}

async fn handle_message(bot: Bot, msg: Message, state: Arc<AppState>, audit: AuditLog, music: PlaybackCommands) -> ResponseResult<()> {
    let chat_id = msg.chat.id.0;
    // Service events need no sender and must bypass command/lock filters.
    if msg.video_chat_ended().is_some() {
        let _ = state.voice.stop_stream(chat_id).await;
        return Ok(());
    }
    let is_group = msg.chat.is_group() || msg.chat.is_supergroup();
    let sender_id = msg.from.as_ref().map(|u| u.id.0).unwrap_or(0);
    let privileged = state.is_owner_or_sudo(sender_id);
    let anon_admin = msg
        .sender_chat
        .as_ref()
        .map(|c| c.id.0 == chat_id)
        .unwrap_or(false);

    if let Some(u) = msg.from.as_ref() {
        if state.db.is_gbanned(u.id.0) && !state.config.is_owner(u.id.0) {
            return Ok(());
        }
        if state.db.blocked_cache.contains_key(&u.id.0) && !privileged {
            return Ok(());
        }
        if let Some(username) = u.username.as_ref() {
            if username_cache().len() > 20_000 {
                username_cache().clear();
            }
            username_cache().insert(username.to_ascii_lowercase(), u.id.0);
        }
    }

    // Service messages: cleanservice deletes join/leave notices. (The
    // chat_member branch cannot delete these; they arrive as messages.)
    if msg.new_chat_members().is_some() || msg.left_chat_member().is_some() {
        if state.db.setting_bool(chat_id, "cleanservice", false) {
            let _ = bot.delete_message(msg.chat.id, msg.id).await;
        }
        return Ok(());
    }

    // Never process other bots' messages/commands; optionally enforce the
    // `bot` lock against them.
    if let Some(u) = msg.from.as_ref() {
        if u.is_bot {
            let own_id = state.bot_info.read().map(|b| b.id).unwrap_or(0);
            if u.id.0 != own_id
                && is_group
                && state.db.is_locked(chat_id, "bot")
            {
                let _ = bot.delete_message(msg.chat.id, msg.id).await;
            }
            return Ok(());
        }
    }

    // Maintenance / blacklisted chat / private-bot mode. Owner/sudo bypass.
    if !privileged {
        if state.db.is_blacklisted_chat(chat_id) {
            return Ok(());
        }
        let maintenance = state.db.maintenance_mode.load(std::sync::atomic::Ordering::Relaxed);
        let private = state.config.private_bot_mode && is_group && !state.db.private_chats_cache_contains(chat_id);
        if maintenance || private {
            let text = msg.text().or_else(|| msg.caption()).unwrap_or_default();
            if let Some((raw, args, mention)) = parse_command_full(text) {
                let cmd = state.i18n.canonical_command(&raw).unwrap_or(&raw);
                let for_us = mention.as_ref().is_none_or(|name|
                    state.bot_info.read().is_ok_and(|me| me.matches_username(name)));
                if for_us && playback::action(cmd, &args, &msg).is_some() {
                    let lang = state.db.get_lang(chat_id).await;
                    let text = t(&state, &lang, if maintenance { "cb_maintenance" } else { "music_private" });
                    state.tg_rich.command_reply(chat_id, msg.id.0, &text).await;
                }
            }
            return Ok(());
        }
    }

    // Commands can also be in a media caption (e.g. /play on an audio file).
    // Media without caption still goes through enforcement (locks etc.).
    let text = msg.text().or_else(|| msg.caption()).unwrap_or("");
    let text_lower = text.trim().to_ascii_lowercase();

    // ── banall trap / gcfree (before lockdown enforcement, like Python) ──
    if is_group && !text_lower.is_empty() {
        if contains_word(&text_lower, "gcfree") || contains_word(&text_lower, "gc free") {
            if privileged {
                state.db.set_setting(chat_id, "lockdown", "false");
                let _ = bot
                    .set_chat_permissions(msg.chat.id, standard_member_perms())
                    .await;
                let lang = state.db.get_lang(chat_id).await;
                let _ = bot
                    .send_message(
                        msg.chat.id,
                        td(
                            &state,
                            &lang,
                            "lockdown_lifted",
                            "🔓 <b>Lockdown lifted</b> — messaging restored.",
                        ),
                    )
                    .parse_mode(ParseMode::Html)
                    .await;
                return Ok(());
            }
            // Non-sudo gcfree: fall through (lockdown enforcement deletes
            // it like any other message while lockdown is on).
        }
        if (contains_word(&text_lower, "banall") || contains_word(&text_lower, "ban all"))
            && !privileged
            && !anon_admin
        {
            // Python: anyone except group owner / bot sudo triggers the
            // trap — message deleted, lockdown ON, admins demoted. The
            // writer is NOT banned.
            let is_group_owner = bot
                .get_chat_member(msg.chat.id, UserId(sender_id))
                .await
                .map(|m| m.status() == ChatMemberStatus::Owner)
                .unwrap_or(false);
            if !is_group_owner {
                let _ = bot.delete_message(msg.chat.id, msg.id).await;
                state.db.set_setting(chat_id, "lockdown", "true");
                let _ = bot
                    .set_chat_permissions(msg.chat.id, ChatPermissions::empty())
                    .await;
                if let Ok(admins_list) = bot.get_chat_administrators(msg.chat.id).await {
                    let own_id = state.bot_info.read().map(|b| b.id).unwrap_or(0);
                    for member in admins_list {
                        if member.user.is_bot
                            || member.user.id.0 == own_id
                            || member.status() == ChatMemberStatus::Owner
                        {
                            continue;
                        }
                        let _ = bot
                            .promote_chat_member(msg.chat.id, member.user.id)
                            .can_manage_chat(false)
                            .can_delete_messages(false)
                            .can_manage_video_chats(false)
                            .can_restrict_members(false)
                            .can_promote_members(false)
                            .can_change_info(false)
                            .can_invite_users(false)
                            .can_pin_messages(false)
                            .can_manage_topics(false)
                            .await;
                    }
                }
                let lang = state.db.get_lang(chat_id).await;
                let who = msg
                    .from
                    .as_ref()
                    .map(user_mention_html)
                    .unwrap_or_else(|| td(&state, &lang, "someone_word", "Someone"));
                let _ = bot
                    .send_message(
                        msg.chat.id,
                        tfd(
                            &state,
                            &lang,
                            "banall_lockdown",
                            "⚠️ <b>Anti-banall lockdown triggered</b>\nTriggered by: {0}\nUse <code>gcfree</code> (owner/sudo) to restore the group.",
                            &[&who],
                        ),
                    )
                    .parse_mode(ParseMode::Html)
                    .await;
                return Ok(());
            }
        }
    }

    // ── Enforcement watchers (locks/blacklist/flood/...) ──
    if is_group && enforce_message(&bot, &msg, &state, privileged, anon_admin).await {
        return Ok(());
    }

    // ── AFK: clear own status (+ welcome back), `brb` sets it ──
    let setting_afk = text_lower == "brb"
        || text_lower.starts_with("brb ")
        || text_lower.starts_with("/afk");
    if sender_id != 0 {
        if let Some((_, since)) = state.db.afk_cache.remove(&sender_id) {
            if is_group && !setting_afk {
                if let Some(u) = msg.from.as_ref() {
                    let lang = state.db.get_lang(chat_id).await;
                    let _ = bot
                        .send_message(
                            msg.chat.id,
                            tfd(
                                &state,
                                &lang,
                                "afk_welcome_back",
                                "✨ <b>Welcome back, {0}!</b> You were AFK for <code>{1}</code>.",
                                &[
                                    &user_mention_html(u),
                                    &fmt_duration(chrono::Utc::now().timestamp() - since.1),
                                ],
                            ),
                        )
                        .parse_mode(ParseMode::Html)
                        .reply_parameters(ReplyParameters::new(msg.id))
                        .await;
                }
            }
        }
    }
    if text_lower == "brb" || text_lower.starts_with("brb ") {
        if let Some(u) = msg.from.as_ref() {
            let lang = state.db.get_lang(chat_id).await;
            let reason = text.trim()[3..].trim().to_string();
            let reason = if reason.is_empty() {
                td(&state, &lang, "afk_default_reason", "AFK")
            } else {
                reason
            };
            state
                .db
                .afk_cache
                .insert(u.id.0, (reason.clone(), chrono::Utc::now().timestamp()));
            let _ = bot
                .send_message(
                    msg.chat.id,
                    tfd(
                        &state,
                        &lang,
                        "afk_now",
                        "🕐 <b>{0} is now AFK!</b>\nReason: {1}",
                        &[&user_mention_html(u), &escape_html(&reason)],
                    ),
                )
                .parse_mode(ParseMode::Html)
                .reply_parameters(ReplyParameters::new(msg.id))
                .await;
        }
        return Ok(());
    }

    // ── AFK mention/reply notification ──
    if is_group && !text.is_empty() {
        let mut targets: Vec<u64> = Vec::new();
        if let Some(reply) = msg.reply_to_message() {
            if let Some(u) = reply.from.as_ref() {
                targets.push(u.id.0);
            }
        }
        for entity in msg.entities().into_iter().flatten() {
            if let MessageEntityKind::TextMention { user } = &entity.kind {
                targets.push(user.id.0);
            }
        }
        // @username tokens resolved via the seen-users cache.
        for token in text.split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '@')) {
            if let Some(name) = token.strip_prefix('@') {
                if name.len() >= 4 {
                    if let Some(id) = username_cache().get(&name.to_ascii_lowercase()) {
                        targets.push(*id);
                    }
                }
            }
        }
        let mut seen: HashSet<u64> = HashSet::new();
        let mut afk_hits: Vec<(u64, String, i64)> = Vec::new();
        for target in targets {
            if target == sender_id || !seen.insert(target) {
                continue;
            }
            if let Some(entry) = state.db.afk_cache.get(&target) {
                let (reason, since) = entry.value().clone();
                afk_hits.push((target, reason, since));
            }
        }
        if !afk_hits.is_empty() {
            let lang = state.db.get_lang(chat_id).await;
            let lines: Vec<String> = afk_hits
                .iter()
                .map(|(target, reason, since)| {
                    tfd(
                        &state,
                        &lang,
                        "afk_mention",
                        "🕐 <a href=\"tg://user?id={0}\">User</a> is <b>AFK</b> (<code>{1}</code> ago)\nReason: {2}",
                        &[
                            &target.to_string(),
                            &fmt_duration(chrono::Utc::now().timestamp() - since),
                            &escape_html(reason),
                        ],
                    )
                })
                .collect();
            let _ = bot
                .send_message(msg.chat.id, lines.join("\n"))
                .parse_mode(ParseMode::Html)
                .reply_parameters(ReplyParameters::new(msg.id))
                .await;
        }
    }

    // ── @admin / @all report trigger (mentions admins; Bot API cannot
    //    list all members, so @all cannot tag everyone — see report) ──
    if is_group
        && state.db.setting_bool(chat_id, "reports", true)
        && (contains_word(&text_lower, "@admin")
            || contains_word(&text_lower, "@admins")
            || text_lower == "@all"
            || text_lower.starts_with("@all "))
    {
        if let Ok(admins_list) = bot.get_chat_administrators(msg.chat.id).await {
            let pings: String = admins_list
                .iter()
                .filter(|m| !m.user.is_bot)
                .map(|m| format!("<a href=\"tg://user?id={}\">\u{2060}</a>", m.user.id.0))
                .collect();
            if !pings.is_empty() {
                let lang = state.db.get_lang(chat_id).await;
                let reporter = msg
                    .from
                    .as_ref()
                    .map(user_mention_html)
                    .unwrap_or_else(|| td(&state, &lang, "someone_word", "Someone"));
                let reported = msg
                    .reply_to_message()
                    .and_then(|r| r.from.as_ref())
                    .map(|u| {
                        tfd(
                            &state,
                            &lang,
                            "report_reported_line",
                            "\nReported: {0} (<code>{1}</code>)",
                            &[&user_mention_html(u), &u.id.0.to_string()],
                        )
                    })
                    .unwrap_or_default();
                let _ = bot
                    .send_message(
                        msg.chat.id,
                        tfd(
                            &state,
                            &lang,
                            "report_to_admins",
                            "🔔 <b>Reported to admins</b>{0}\nBy: {1}{2}",
                            &[&pings, &reporter, &reported],
                        ),
                    )
                    .parse_mode(ParseMode::Html)
                    .reply_parameters(ReplyParameters::new(msg.id))
                    .await;
            }
        }
    }

    // ── Commands ──
    if let Some((raw_cmd, args, mention)) = parse_command_full(text) {
        let addressed = mention.is_some();
        if let Some(mention) = mention {
            if !state.bot_info.read().is_ok_and(|me| me.matches_username(&mention)) {
                return Ok(()); // command addressed to another bot
            }
        }
        // Localized alias -> canonical English command (keeps vplay/force/cplay flags)
        let cmd = state
            .i18n
            .canonical_command(&raw_cmd)
            .map(|c| c.to_string())
            .unwrap_or_else(|| raw_cmd.clone());
        let resolved_key = state.i18n.resolve_command_key(&cmd).unwrap_or("");

        // #notename: a saved note with this name is fetched when no real
        // command claims the name (checked after dispatch below).
        let note_content = if text.trim_start().starts_with('#') {
            state.db.get_note(chat_id, &cmd)
        } else {
            None
        };

        // Disabled commands (enforced here; Python only stored the list).
        // Admins/sudo bypass. #note fetches are not commands.
        let disabled = setting_word_list(&state, chat_id, "disabled_cmds");
        if note_content.is_none()
            && (disabled.contains(&cmd) || disabled.contains(&raw_cmd))
            && !privileged
            && !anon_admin
            && !state.can_moderate(&bot, chat_id, sender_id).await
        {
            let lang = state.db.get_lang(chat_id).await;
            let _ = bot
                .send_message(
                    msg.chat.id,
                    tfd(
                        &state,
                        &lang,
                        "command_disabled",
                        "🚫 <code>/{0}</code> is disabled in this chat.",
                        &[&escape_html(&cmd)],
                    ),
                )
                .parse_mode(ParseMode::Html)
                .reply_parameters(ReplyParameters::new(msg.id))
                .await;
            return Ok(());
        }

        let handled = if let Some(action) = playback::action(&cmd, &args, &msg) {
            music.submit(&bot, &msg, &state, &cmd, &args, action).await;
            true
        } else {
            match dispatch_command(&bot, &msg, &state, &cmd, &args, resolved_key).await {
                Ok(handled) => handled,
                Err(err) => {
                    tracing::warn!("Telegram command handler failed in {chat_id}: {err}");
                    let lang = state.db.get_lang(chat_id).await;
                    let text = tf(&state, &lang, "music_failed", &[&escape_html(&cmd)]);
                    state.tg_rich.command_reply(chat_id, msg.id.0, &text).await;
                    return Ok(());
                }
            }
        };
        if handled && state.logger_enabled() && cmd != "logger" {
            info!("command chat={chat_id} user={sender_id} cmd=/{cmd} group={is_group}");
            audit.command(chat_id, sender_id, &cmd);
        }

        if !handled {
            if let Some(note) = note_content {
                let _ = bot
                    .send_message(msg.chat.id, escape_html(&note))
                    .parse_mode(ParseMode::Html)
                    .reply_parameters(ReplyParameters::new(msg.id))
                    .await;
                return Ok(());
            }
            // In groups, unaddressed commands may belong to another bot.
            if text.trim_start().starts_with('/') && (addressed || msg.chat.is_private()) {
                let lang = state.db.get_lang(chat_id).await;
                state.tg_rich.command_reply(chat_id, msg.id.0, &t(&state, &lang, "command_unknown")).await;
            }
            return Ok(());
        }

        // Post-process command-message cleanup (Python watchers ran after
        // command handlers, so the command executes first, then deletes):
        // - cleanblue: delete `/command` messages unless ignore-listed
        // - commanddelete: delete own-bot command messages
        // - cleanmode: at minimum the same command cleanup (full bot-panel
        //   auto-delete after CLEANMODE_MINS is not tracked here)
        if is_group {
            let cleanblue = state.db.setting_bool(chat_id, "cleanblue", false)
                && text.trim_start().starts_with('/')
                && !setting_word_list(&state, chat_id, "blue_ignore").contains(&cmd)
                && !setting_word_list(&state, chat_id, "ignoreblue").contains(&cmd);
            if cleanblue
                || state.db.is_commanddelete(chat_id)
                || state.db.is_cleanmode(chat_id)
            {
                let _ = bot.delete_message(msg.chat.id, msg.id).await;
            }
        }
        return Ok(());
    }

    // ── Non-command: keyword filters (contains, word-boundary) ──
    if is_group {
        if let Some(plain) = msg.text() {
            let lower = plain.to_ascii_lowercase();
            let mut best: Option<(String, String)> = None;
            for entry in state.db.filters_cache.iter() {
                let (fchat, trigger) = entry.key();
                if *fchat != chat_id || trigger.is_empty() {
                    continue;
                }
                if contains_word(&lower, trigger)
                    && best
                        .as_ref()
                        .map(|(t, _)| trigger.len() > t.len())
                        .unwrap_or(true)
                {
                    best = Some((trigger.clone(), entry.value().clone()));
                }
            }
            if let Some((_, reply)) = best {
                let _ = bot
                    .send_message(msg.chat.id, reply)
                    .reply_parameters(ReplyParameters::new(msg.id))
                    .await;
            }
        }
    }

    Ok(())
}

// ── Edited messages / member updates / join requests ───────────────────

async fn handle_edited_message(
    bot: Bot,
    msg: Message,
    state: Arc<AppState>,
) -> ResponseResult<()> {
    let chat_id = msg.chat.id.0;
    if !(msg.chat.is_group() || msg.chat.is_supergroup()) {
        return Ok(());
    }
    // An edited caption can introduce a link even with /antiedit off.
    // Do not rerun flood counting or execute edited commands.
    if !state.db.setting_bool(chat_id, "antiedit", false)
        && !state.db.locks_cache.get(&chat_id)
            .is_some_and(|locks| lock_matches(&locks, &message_kinds(&msg)).is_some())
    {
        return Ok(());
    }
    let Some(sender) = msg.from.as_ref() else {
        return Ok(());
    };
    if sender.is_bot
        || state.is_owner_or_sudo(sender.id.0)
        || state.db.is_approved(chat_id, sender.id.0)
        || msg
            .sender_chat
            .as_ref()
            .map(|c| c.id.0 == chat_id)
            .unwrap_or(false)
    {
        return Ok(());
    }
    if is_admin_cached(&bot, &state, chat_id, sender.id.0).await {
        return Ok(());
    }
    let _ = bot.delete_message(msg.chat.id, msg.id).await;
    Ok(())
}

/// Fill `{first} {mention} {chatname} {id}` in a welcome/goodbye template.
/// Template HTML is the admin's own; substituted values are escaped
/// (except the mention link itself).
fn format_member_template(tpl: &str, user: &User, chat_title: &str) -> String {
    tpl.replace("{first}", &escape_html(&user.first_name))
        .replace("{mention}", &user_mention_html(user))
        .replace("{chatname}", &escape_html(chat_title))
        .replace("{id}", &user.id.0.to_string())
}

async fn handle_chat_member(
    bot: Bot,
    update: ChatMemberUpdated,
    state: Arc<AppState>,
) -> ResponseResult<()> {
    let chat = &update.chat;
    if !(chat.is_group() || chat.is_supergroup()) {
        return Ok(());
    }
    let chat_id = chat.id.0;
    let user = &update.new_chat_member.user;
    admin_cache().remove(&(chat_id, user.id.0));
    if user.is_bot {
        return Ok(());
    }
    let old_status = update.old_chat_member.status();
    let new_status = update.new_chat_member.status();

    let joined = matches!(old_status, ChatMemberStatus::Left | ChatMemberStatus::Banned)
        && matches!(
            new_status,
            ChatMemberStatus::Member
                | ChatMemberStatus::Administrator
                | ChatMemberStatus::Owner
                | ChatMemberStatus::Restricted
        );
    let left = matches!(
        old_status,
        ChatMemberStatus::Member
            | ChatMemberStatus::Administrator
            | ChatMemberStatus::Owner
            | ChatMemberStatus::Restricted
    ) && new_status == ChatMemberStatus::Left;

    if !joined && !left {
        return Ok(());
    }
    let lang = state.db.get_lang(chat_id).await;
    let chat_title = chat
        .title()
        .map(|t| t.to_string())
        .unwrap_or_else(|| td(&state, &lang, "this_group", "this group"));

    if joined {
        let welcome_on = state.db.setting_bool(chat_id, "welcome_on", true);
        let welcomemute = state.db.setting_bool(chat_id, "welcomemute", false);
        if !welcome_on && !welcomemute {
            return Ok(());
        }
        // Mute first, then post the Verify button. Even with welcome off,
        // welcomemute still restricts + posts a minimal verify message
        // (otherwise the mute would have no way to lift).
        let mut markup: Option<InlineKeyboardMarkup> = None;
        if welcomemute {
            if bot
                .restrict_chat_member(chat.id, user.id, ChatPermissions::empty())
                .await
                .is_ok()
            {
                markup = Some(InlineKeyboardMarkup::new(vec![vec![
                    InlineKeyboardButton::callback(
                        t(&state, &lang, "verify_btn"),
                        format!("verify:{}", user.id.0),
                    ),
                ]]));
            }
        }
        if state.db.setting_bool(chat_id, "cleanwelcome", false) {
            let last = state.db.setting_i64(chat_id, "last_welcome_msg", 0);
            if last > 0 {
                let _ = bot
                    .delete_message(chat.id, teloxide::types::MessageId(last as i32))
                    .await;
            }
        }
        let tpl = state
            .db
            .get_setting(chat_id, "welcome_text")
            .filter(|t| !t.trim().is_empty())
            .unwrap_or_else(|| {
                td(
                    &state,
                    &lang,
                    "welcome_default",
                    "👋 Welcome {mention} to <b>{chatname}</b>!",
                )
            });
        let mut text = format_member_template(&tpl, user, &chat_title);
        if welcomemute && markup.is_some() {
            text.push_str(&td(
                &state,
                &lang,
                "verify_tap",
                "\n🔒 Tap <b>Verify</b> below to start chatting.",
            ));
        }
        let mut req = bot
            .send_message(chat.id, text)
            .parse_mode(ParseMode::Html);
        if let Some(kb) = markup {
            req = req.reply_markup(kb);
        }
        if let Ok(sent) = req.await {
            state
                .db
                .set_setting(chat_id, "last_welcome_msg", &sent.id.0.to_string());
        }
    } else if left && state.db.setting_bool(chat_id, "goodbye_on", true) {
        let tpl = state
            .db
            .get_setting(chat_id, "goodbye_text")
            .filter(|t| !t.trim().is_empty())
            .unwrap_or_else(|| {
                td(
                    &state,
                    &lang,
                    "goodbye_default",
                    "👋 {first} left <b>{chatname}</b>.",
                )
            });
        let text = format_member_template(&tpl, &update.old_chat_member.user, &chat_title);
        let _ = bot
            .send_message(chat.id, text)
            .parse_mode(ParseMode::Html)
            .await;
    }
    Ok(())
}

async fn handle_chat_join_request(
    bot: Bot,
    req: ChatJoinRequest,
    state: Arc<AppState>,
) -> ResponseResult<()> {
    let chat_id = req.chat.id.0;
    if !state.db.setting_bool(chat_id, "joinrequest", false) {
        return Ok(());
    }
    let user = &req.from;
    let lang = state.db.get_lang(req.chat.id.0).await;
    let kb = InlineKeyboardMarkup::new(vec![vec![
        InlineKeyboardButton::callback(
            t(&state, &lang, "joinreq_approve_btn"),
            format!("joinreq:approve:{}", user.id.0),
        ),
        InlineKeyboardButton::callback(
            t(&state, &lang, "joinreq_dismiss_btn"),
            format!("joinreq:dismiss:{}", user.id.0),
        ),
    ]]);
    let bio_line = req
        .bio
        .as_deref()
        .filter(|b| !b.trim().is_empty())
        .map(|b| tf(&state, &lang, "joinreq_bio", &[&escape_html(b)]))
        .unwrap_or_default();
    let _ = bot
        .send_message(
            req.chat.id,
            tf(
                &state,
                &lang,
                "joinreq_new",
                &[&user_mention_html(user), &user.id.0.to_string(), &bio_line],
            ),
        )
        .parse_mode(ParseMode::Html)
        .reply_markup(kb)
        .await;
    Ok(())
}

// ── Callbacks / inline ──────────────────────────────────────────────────

async fn handle_callback(bot: Bot, q: CallbackQuery, state: Arc<AppState>, music: PlaybackCommands) -> ResponseResult<()> {
    let lang = match q.regular_message() {
        Some(m) => state.db.get_lang(m.chat.id.0).await,
        None => "en".to_string(),
    };
    if state.db.is_gbanned(q.from.id.0) && !state.config.is_owner(q.from.id.0) {
        let _ = state
            .tg_rich
            .answer_callback(&q.id.0, Some(&t(&state, &lang, "cb_gbanned")), true)
            .await;
        return Ok(());
    }
    if state.db.maintenance_mode.load(std::sync::atomic::Ordering::Relaxed)
        && !state.is_owner_or_sudo(q.from.id.0)
    {
        let _ = state
            .tg_rich
            .answer_callback(&q.id.0, Some(&t(&state, &lang, "cb_maintenance")), true)
            .await;
        return Ok(());
    }
    if let Some(ref data) = q.data {
        // Welcome-mute verification: only the muted user themselves.
        let verify_uid = data
            .strip_prefix("verify:")
            .or_else(|| data.strip_prefix("mgmt:wverify:"))
            .and_then(|s| s.parse::<u64>().ok());
        if let Some(uid) = verify_uid {
            if q.from.id.0 != uid {
                let _ = state
                    .tg_rich
                    .answer_callback(
                        &q.id.0,
                        Some(&t(&state, &lang, "verify_not_for_you")),
                        true,
                    )
                    .await;
                return Ok(());
            }
            if let Some(msg) = q.regular_message() {
                // Restore the group's default permissions (not ALL).
                let perms = bot
                    .get_chat(msg.chat.id)
                    .await
                    .ok()
                    .and_then(|c| c.permissions())
                    .unwrap_or_else(standard_member_perms);
                match bot
                    .restrict_chat_member(msg.chat.id, UserId(uid), perms)
                    .await
                {
                    Ok(_) => {
                        let _ = bot
                            .edit_message_reply_markup(msg.chat.id, msg.id)
                            .reply_markup(InlineKeyboardMarkup::new(
                                Vec::<Vec<InlineKeyboardButton>>::new(),
                            ))
                            .await;
                        let _ = state
                            .tg_rich
                            .answer_callback(&q.id.0, Some(&t(&state, &lang, "verify_done")), false)
                            .await;
                    }
                    Err(_) => {
                        let _ = state
                            .tg_rich
                            .answer_callback(
                                &q.id.0,
                                Some(&t(&state, &lang, "verify_unmute_failed")),
                                true,
                            )
                            .await;
                    }
                }
            }
            return Ok(());
        }

        // Join-request Approve/Dismiss: admins only.
        let joinreq = data
            .strip_prefix("joinreq:approve:")
            .map(|s| (true, s))
            .or_else(|| data.strip_prefix("joinreq:dismiss:").map(|s| (false, s)))
            .or_else(|| data.strip_prefix("mgmt:jr:ok:").map(|s| (true, s)))
            .or_else(|| data.strip_prefix("mgmt:jr:no:").map(|s| (false, s)))
            .and_then(|(approve, s)| s.parse::<u64>().ok().map(|uid| (approve, uid)));
        if let Some((approve, uid)) = joinreq {
            let Some(msg) = q.regular_message() else {
                return Ok(());
            };
            if !state.can_moderate(&bot, msg.chat.id.0, q.from.id.0).await {
                let _ = state
                    .tg_rich
                    .answer_callback(
                        &q.id.0,
                        Some(&t(&state, &lang, "joinreq_admin_only")),
                        true,
                    )
                    .await;
                return Ok(());
            }
            let result = if approve {
                bot.approve_chat_join_request(msg.chat.id, UserId(uid)).await
            } else {
                bot.decline_chat_join_request(msg.chat.id, UserId(uid)).await
            };
            match result {
                Ok(_) => {
                    let status = t(
                        &state,
                        &lang,
                        if approve { "joinreq_approved" } else { "joinreq_dismissed" },
                    );
                    let _ = bot
                        .edit_message_text(
                            msg.chat.id,
                            msg.id,
                            tf(&state, &lang, "joinreq_by", &[&status, &user_mention_html(&q.from)]),
                        )
                        .parse_mode(ParseMode::Html)
                        .reply_markup(InlineKeyboardMarkup::new(
                            Vec::<Vec<InlineKeyboardButton>>::new(),
                        ))
                        .await;
                    let _ = state
                        .tg_rich
                        .answer_callback(&q.id.0, Some(&t(&state, &lang, "done_word")), false)
                        .await;
                }
                Err(e) => {
                    let _ = state
                        .tg_rich
                        .answer_callback(
                            &q.id.0,
                            Some(&tf(&state, &lang, "failed_error", &[&e.to_string()])),
                            true,
                        )
                        .await;
                }
            }
            return Ok(());
        }

        if let Some((cmd, args, action)) = playback::button_action(data) {
            // The callback's chat and the clicker's actual user ID determine
            // the target and permission check, never IDs embedded in data.
            let Some(mut msg) = q.regular_message().cloned() else {
                let _ = state.tg_rich.answer_callback(&q.id.0, Some(&t(&state, &lang, "music_changed")), true).await;
                return Ok(());
            };
            if action == playback::Action::Control &&
                state.panels.active.get(&msg.chat.id.0).is_some_and(|panel| panel.message_id != msg.id.0) {
                let _ = state.tg_rich.answer_callback(&q.id.0, Some(&t(&state, &lang, "music_changed")), true).await;
                return Ok(());
            }
            let _ = state.tg_rich.answer_callback(&q.id.0, None, false).await;
            msg.from = Some(q.from.clone());
            music.submit(&bot, &msg, &state, cmd, &args, action).await;
            return Ok(());
        }
        if data == "close" {
            if let Some(msg) = q.regular_message() {
                let chat_id = msg.chat.id.0;
                let msg_id = msg.id.0;
                // Private chat: the user closes their own panels. Group:
                // only admin/auth/sudo may close ANY panel (Now Playing,
                // settings, help, queue) — previously any member could
                // delete settings/help/queue messages via Close.
                if !msg.chat.is_private() {
                    let allowed = state.is_owner_or_sudo(q.from.id.0)
                        || state.db.is_auth_user(chat_id, q.from.id.0)
                        || state.is_chat_admin(&bot, chat_id, q.from.id.0).await;
                    if !allowed {
                        let _ = state
                            .tg_rich
                            .answer_callback(
                                &q.id.0,
                                Some(&t(&state, &lang, "admin_only")),
                                true,
                            )
                            .await;
                        return Ok(());
                    }
                }
                state.panels.active.remove_if(&chat_id, |_, p| p.message_id == msg_id);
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

    #[test]
    fn blacklist_word_boundary_match() {
        let words = vec!["spam".to_string(), "free money".to_string()];
        assert_eq!(blacklist_hit("this is spam!", &words), Some("spam"));
        assert_eq!(blacklist_hit("spam", &words), Some("spam"));
        assert_eq!(blacklist_hit("get free money now", &words), Some("free money"));
        // Glued to other alphanumerics = no match.
        assert_eq!(blacklist_hit("spammer alert", &words), None);
        assert_eq!(blacklist_hit("antispam", &words), None);
        assert_eq!(blacklist_hit("clean message", &words), None);
        assert!(contains_word("please ban all now", "ban all"));
        assert!(!contains_word("urban alley", "ban all"));
    }

    #[test]
    fn flood_window_trips_at_limit_and_resets() {
        // limit 5 in 10s: first 4 pass, 5th trips and state resets.
        let mut past: Vec<i64> = Vec::new();
        for now in [100, 101, 102, 103] {
            let (tripped, kept) = flood_check(&past, now, 5, 10);
            assert!(!tripped);
            past = kept;
        }
        let (tripped, kept) = flood_check(&past, 104, 5, 10);
        assert!(tripped);
        assert!(kept.is_empty());
        // Old timestamps fall out of the window.
        let (tripped, kept) = flood_check(&[100, 101, 102, 103], 200, 5, 10);
        assert!(!tripped);
        assert_eq!(kept, vec![200]);
        // Disabled / degenerate limits never trip.
        assert!(!flood_check(&[1, 1, 1, 1, 1], 1, 0, 10).0);
        assert!(!flood_check(&[1, 1, 1, 1, 1], 1, 1, 10).0);
    }

    #[test]
    fn lock_detection_matches_kinds() {
        let locks: HashSet<String> = ["url", "sticker", "media", "command"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let url_msg = MsgKinds { text: true, url: true, ..Default::default() };
        assert_eq!(lock_matches(&locks, &url_msg), Some("url"));
        let sticker = MsgKinds { sticker: true, media: true, ..Default::default() };
        assert_eq!(lock_matches(&locks, &sticker), Some("sticker"));
        let photo = MsgKinds { photo: true, media: true, ..Default::default() };
        assert_eq!(lock_matches(&locks, &photo), Some("media"));
        let plain = MsgKinds { text: true, ..Default::default() };
        assert_eq!(lock_matches(&locks, &plain), None);
        // all/msg lock everything, even plain text.
        let all: HashSet<String> = ["all".to_string()].into_iter().collect();
        assert_eq!(lock_matches(&all, &plain), Some("all"));
        let msg_lock: HashSet<String> = ["msg".to_string()].into_iter().collect();
        assert_eq!(lock_matches(&msg_lock, &plain), Some("msg"));
        // emoji / bot / inline / game kinds.
        let misc: HashSet<String> = ["emoji", "bot", "inline", "game"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(
            lock_matches(&misc, &MsgKinds { emoji: true, ..Default::default() }),
            Some("emoji")
        );
        assert_eq!(
            lock_matches(&misc, &MsgKinds { bot_sender: true, ..Default::default() }),
            Some("bot")
        );
        assert_eq!(
            lock_matches(&misc, &MsgKinds { inline: true, ..Default::default() }),
            Some("inline")
        );
        assert_eq!(
            lock_matches(&misc, &MsgKinds { game: true, ..Default::default() }),
            Some("game")
        );
    }

    #[test]
    fn bio_link_detection() {
        assert!(bio_has_link("check t.me/mychannel"));
        assert!(bio_has_link("DM @someuser for work"));
        assert!(bio_has_link("https://example.com"));
        assert!(!bio_has_link("just a normal bio"));
        assert!(!bio_has_link("hi @ab"));
    }
}
