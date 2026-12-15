//! Bot UI & Tools plugins — 1:1 port of `AoiMusic/plugins/bot/{start,help,settings}.py`
//! and `AoiMusic/plugins/tools/{ping,languages,queue,stats}.py`.

use crate::core::database::collections;
use crate::core::AppState;
use crate::utils::inline;
use crate::utils::premium_emoji::{escape_html, pe, to_small_caps};
use crate::utils::rich_msg::{format_lang, pbtn, pbtn_url, rich_md, BtnStyle, RichBtn, RichKeyboard};
use crate::utils::sysinfo::{collect_snapshot, format_uptime};
use std::sync::Arc;
use teloxide::prelude::*;
use teloxide::types::{ChatKind, InputFile};

const HELP_COLS: usize = 3;
const HELP_ROWS_PER_PAGE: usize = 4;

/// 9 Music help categories (exact order from `strings/helpers/en.yml`).
const MUSIC_HELPER_KEYS: &[&str] = &[
    "Auth", "Admin", "Active", "Play", "G-cast", "Bot", "P-List", "B-list", "Dev",
];

/// 12 Group Management modules (exact `__MODULE__` names & verbatim `__HELP__` from `AoiMusic/plugins/manage/*.py`).
fn management_modules() -> Vec<(&'static str, String)> {
    vec![
        (
            "Admins",
            format!(
                "{} <b>ᴀᴅᴍɪɴ &amp; ɢʀᴏᴜᴘ ᴍᴀɴᴀɢᴇᴍᴇɴᴛ</b>\n\n\
                 <b>• ᴘʀᴏᴍᴏᴛᴇ / ᴅᴇᴍᴏᴛᴇ</b>\n\
                 <code>/promote</code>, <code>/fullpromote</code>, <code>/lowpromote</code> — Promote a user\n\
                 <code>/demote</code> — Demote an admin\n\
                 <code>/title</code> / <code>/settitle</code> — Set admin custom title\n\n\
                 <b>• ɢʀᴏᴜᴘ ɪɴғᴏ &amp; ᴘɪɴs</b>\n\
                 <code>/admins</code> / <code>/staff</code> — List group admins\n\
                 <code>/bots</code> — List bots in the group\n\
                 <code>/pin</code> [loud] — Pin replied message\n\
                 <code>/unpin</code> [all] — Unpin message(s)\n\
                 <code>/pinned</code> — Get current pinned message\n\
                 <code>/invitelink</code> — Generate/fetch group invite link\n\n\
                 <b>• ᴄʜᴀᴛ sᴇᴛᴛɪɴɢs</b>\n\
                 <code>/setgtitle</code> &lt;title&gt; — Change group title\n\
                 <code>/setdesc</code> &lt;text&gt; — Change group description\n\
                 <code>/setgpic</code> — Reply to photo to set group photo\n\
                 <code>/delgpic</code> — Remove group photo\n\
                 <code>/setsticker</code> — Reply to sticker to set group sticker set",
                pe("SHIELD_ADMIN")
            ),
        ),
        (
            "AFK",
            format!(
                "{} <b>ᴀғᴋ sᴛᴀᴛᴜs</b>\n\n\
                 <code>/afk</code> [reason] — Mark yourself as AFK\n\
                 <code>brb</code> [reason] — Shortcut to go AFK without slash\n\n\
                 <i>When anyone replies to you or mentions you, the bot will inform them how long you've been away. Sending any message in a group automatically ends your AFK.</i>",
                pe("CLOCK_DURATION")
            ),
        ),
        (
            "Bans",
            format!(
                "{} <b>ʙᴀɴs &amp; ᴋɪᴄᴋs</b>\n\n\
                 <code>/ban</code> &lt;user&gt; [reason] — Permanently ban a user\n\
                 <code>/sban</code> &lt;user&gt; — Silently ban a user (deletes command)\n\
                 <code>/tban</code> &lt;user&gt; &lt;time&gt; [reason] — Temporarily ban (e.g. <code>2h</code>, <code>3d</code>)\n\
                 <code>/unban</code> &lt;user&gt; — Unban a user\n\
                 <code>/kick</code> &lt;user&gt; [reason] — Kick a user (can rejoin)\n\
                 <code>/kickme</code> — Kick yourself from the group\n\n\
                 <b>• ʀᴇᴍᴏᴛᴇ ᴍᴏᴅᴇʀᴀᴛɪᴏɴ (sᴜᴅᴏ)</b>\n\
                 <code>/rban</code>, <code>/runban</code>, <code>/rkick</code>, <code>/rmute</code>, <code>/runmute</code> &lt;chat_id&gt; &lt;user&gt;",
                pe("BAN_BLOCK")
            ),
        ),
        (
            "Blacklists",
            format!(
                "{} <b>ᴡᴏʀᴅ &amp; sᴛɪᴄᴋᴇʀ ʙʟᴀᴄᴋʟɪsᴛs</b>\n\n\
                 <b>• ᴡᴏʀᴅ ʙʟᴀᴄᴋʟɪsᴛ</b>\n\
                 <code>/blacklist</code> — List blacklisted words\n\
                 <code>/addblacklist</code> &lt;word1&gt; [word2...] — Add words to blacklist\n\
                 <code>/unblacklist</code> &lt;word1&gt; [word2...] — Remove words from blacklist\n\
                 <code>/blacklistmode</code> &lt;delete|mute|kick|ban&gt; — Set punishment\n\n\
                 <b>• sᴛɪᴄᴋᴇʀ ʙʟᴀᴄᴋʟɪsᴛ</b>\n\
                 <code>/blsticker</code> — List blacklisted sticker packs\n\
                 <code>/addblsticker</code> — Reply to a sticker to blacklist its pack\n\
                 <code>/unblsticker</code> / <code>/rmblsticker</code> — Remove replied sticker pack\n\
                 <code>/blstickermode</code> &lt;delete|mute|kick|ban&gt; — Set punishment",
                pe("BAN_BLOCK")
            ),
        ),
        (
            "Group Tools",
            format!(
                "{} <b>ɢʀᴏᴜᴘ ᴛᴏᴏʟs &amp; ᴜᴛɪʟɪᴛɪᴇs</b>\n\n\
                 <b>• ᴀᴘᴘʀᴏᴠᴀʟ &amp; ʀᴇᴘᴏʀᴛs</b>\n\
                 <code>/approve</code>, <code>/unapprove</code>, <code>/approved</code>, <code>/unapproveall</code> — Exempt trusted users from locks/filters\n\
                 <code>/report</code> or <code>@admin</code> — Report a message to group admins\n\
                 <code>/reports</code> &lt;on|off&gt; — Toggle reporting\n\n\
                 <b>• ᴛᴀɢ ᴀʟʟ</b>\n\
                 <code>/tagall</code> / <code>/all</code> &lt;msg&gt; — Mention group members in batches\n\
                 <code>/canceltag</code> / <code>/tagoff</code> — Stop an active mention session\n\n\
                 <b>• ʟᴏɢs, ᴄᴏɴɴᴇᴄᴛ, ʙᴀᴄᴋᴜᴘ &amp; ɪɴғᴏ</b>\n\
                 <code>/setlog</code> &lt;channel_id&gt;, <code>/unsetlog</code>, <code>/logchannel</code> — Moderation log channel\n\
                 <code>/connect</code> &lt;chat_id&gt;, <code>/disconnect</code>, <code>/connection</code> — Manage group from PM\n\
                 <code>/export</code> / <code>/import</code> — Backup or restore group settings JSON\n\
                 <code>/id</code>, <code>/info</code> [user] — Get user/chat ID &amp; profile info",
                pe("SETTINGS")
            ),
        ),
        (
            "Locks",
            format!(
                "{} <b>ʟᴏᴄᴋs &amp; ɴɪɢʜᴛᴍᴏᴅᴇ</b>\n\n\
                 <code>/lock</code> &lt;type&gt; — Lock a message/media type\n\
                 <code>/unlock</code> &lt;type&gt; — Unlock a type\n\
                 <code>/locks</code> — Show active locks in this group\n\
                 <code>/locktypes</code> — List all supported lock types\n\
                 <code>/nightmode</code> — Lock group messaging (night mode ON)\n\
                 <code>/rmnight</code> — Restore group messaging (night mode OFF)",
                pe("LOCK")
            ),
        ),
        (
            "Muting",
            format!(
                "{} <b>ᴜsᴇʀ ᴍᴜᴛɪɴɢ</b>\n\n\
                 <code>/mute</code> &lt;user&gt; [reason] — Mute a user in group chat\n\
                 <code>/tmute</code> / <code>/tempmute</code> &lt;user&gt; &lt;time&gt; [reason] — Temporarily mute (e.g. <code>30m</code>, <code>2h</code>, <code>1d</code>)\n\
                 <code>/unmute</code> &lt;user&gt; — Unmute a muted user\n\n\
                 <i>ɴᴏᴛᴇ: <code>/mute</code> &amp; <code>/unmute</code> ᴡɪᴛʜᴏᴜᴛ ʀᴇᴘʟʏ/ᴜsᴇʀ ᴄᴏɴᴛʀᴏʟ ᴠᴏɪᴄᴇ ᴄʜᴀᴛ ᴀᴜᴅɪᴏ.</i>",
                pe("VOLUME_MUTE")
            ),
        ),
        (
            "Notes & Filters",
            format!(
                "{} <b>ɴᴏᴛᴇs, ғɪʟᴛᴇʀs &amp; ʀᴜʟᴇs</b>\n\n\
                 <b>• ɴᴏᴛᴇs</b>\n\
                 <code>/save</code> &lt;name&gt; &lt;text / reply&gt; — Save a note\n\
                 <code>/get</code> &lt;name&gt; or <code>#name</code> — Fetch a saved note\n\
                 <code>/notes</code> / <code>/saved</code> — List all group notes\n\
                 <code>/clear</code> &lt;name&gt; — Delete a note\n\
                 <code>/removeallnotes</code> — Clear all notes\n\n\
                 <b>• ғɪʟᴛᴇʀs</b>\n\
                 <code>/filter</code> &lt;keyword&gt; &lt;reply&gt; — Auto-reply to a keyword\n\
                 <code>/filters</code> — List active filters\n\
                 <code>/stopfilter</code> / <code>/delfilter</code> &lt;keyword&gt; — Remove a filter\n\
                 <code>/removeallfilters</code> — Clear all filters\n\n\
                 <b>• ʀᴜʟᴇs</b>\n\
                 <code>/rules</code> — View group rules\n\
                 <code>/setrules</code> &lt;text&gt; — Set group rules\n\
                 <code>/clearrules</code> — Remove group rules",
                pe("DOCUMENT_RULES")
            ),
        ),
        (
            "Purge",
            format!(
                "{} <b>ᴘᴜʀɢᴇ &amp; ᴀᴜᴛᴏ-ᴅᴇʟᴇᴛᴇ</b>\n\n\
                 <code>/del</code> — Delete the replied message\n\
                 <code>/purge</code> — Delete all messages from replied message to current\n\n\
                 <b>• ᴀᴜᴛᴏ-ᴅᴇʟᴇᴛᴇ ᴍᴇᴅɪᴀ</b>\n\
                 <code>/mediadelete</code> &lt;on|off&gt; — Auto-delete media in group\n\
                 <code>/setmediadelay</code> &lt;seconds&gt; — Set delay (5–3600s, default 60s)\n\
                 <code>/mediastatus</code> — Check media auto-delete settings\n\n\
                 <b>• ᴀᴜᴛᴏ-ᴅᴇʟᴇᴛᴇ ᴍᴇssᴀɢᴇs</b>\n\
                 <code>/msgdelete</code> &lt;on|off&gt; — Auto-delete all non-admin messages\n\
                 <code>/setmsgdelay</code> &lt;seconds&gt; — Set delay (5–3600s, default 60s)\n\
                 <code>/msgstatus</code> — Check message auto-delete settings",
                pe("TRASH_DELETE")
            ),
        ),
        (
            "Security",
            format!(
                "{} <b>ɢʀᴏᴜᴘ sᴇᴄᴜʀɪᴛʏ &amp; ᴘʀᴏᴛᴇᴄᴛɪᴏɴ</b>\n\n\
                 <b>• ᴀɴᴛɪ-ғʟᴏᴏᴅ</b>\n\
                 <code>/setflood</code> &lt;count|off&gt; — Max consecutive messages (e.g. <code>5</code>)\n\
                 <code>/setfloodmode</code> &lt;mute|kick|ban&gt; — Punishment for flooders\n\
                 <code>/flood</code> — View current flood settings\n\n\
                 <b>• ʙɪᴏ-ʟɪɴᴋ, ᴀɴᴛɪ-ᴇᴅɪᴛ &amp; ᴄʟᴇᴀɴᴇʀ</b>\n\
                 <code>/biolink</code> &lt;on|off&gt; — Block users with links in bio\n\
                 <code>/biofree</code>, <code>/biounfree</code>, <code>/biofreelist</code> — Exempt users from bio-link check\n\
                 <code>/antiedit</code> &lt;on|off&gt; — Auto-delete edited messages by non-admins\n\
                 <code>/cleanblue</code> &lt;on|off&gt; — Delete bot <code>/commands</code> after use\n\
                 <code>/ignoreblue</code>, <code>/unignoreblue</code>, <code>/listblue</code> — Ignore commands from cleaner\n\n\
                 <b>• ᴀɴᴛɪ-ᴀʙᴜsᴇ, ɴsғᴡ &amp; ʟᴏᴄᴋᴅᴏᴡɴ</b>\n\
                 <code>/abuse</code> &lt;on|off&gt; — Auto-delete abusive words\n\
                 <code>/nsfw</code> &lt;on|off&gt; — Toggle NSFW keyword/media guard\n\
                 <code>/autodemote</code> &lt;on|off&gt; — Toggle auto-demote protection\n\
                 <code>/lockdown</code> &lt;on|off&gt; — Emergency chat lockdown (owner/sudo)\n\
                 <i>ᴛʀɪɢɢᴇʀs:</i> <code>banall</code> (trap) &amp; <code>gcfree</code> (lift lockdown)",
                pe("SHIELD_CHECK")
            ),
        ),
        (
            "Warns",
            format!(
                "{} <b>ᴡᴀʀɴɪɴɢs</b>\n\n\
                 <code>/warn</code> &lt;user&gt; [reason] — Issue a warning to a user\n\
                 <code>/dwarn</code> &lt;user&gt; [reason] — Delete replied message &amp; warn user\n\
                 <code>/warns</code> [user] — View active warnings of a user\n\
                 <code>/resetwarn</code> / <code>/resetwarns</code> &lt;user&gt; — Reset all warnings\n\
                 <code>/warnlimit</code> &lt;num&gt; — Set max warns before punishment (default: 3)\n\
                 <code>/strongwarn</code> &lt;ban|kick|mute&gt; — Set punishment when limit is reached",
                pe("WARNING")
            ),
        ),
        (
            "Welcome",
            format!(
                "{} <b>ᴡᴇʟᴄᴏᴍᴇ, ɢᴏᴏᴅʙʏᴇ &amp; ᴊᴏɪɴ ʀᴇǫᴜᴇsᴛs</b>\n\n\
                 <code>/welcome</code> &lt;on|off&gt; — Toggle welcome messages\n\
                 <code>/goodbye</code> &lt;on|off&gt; — Toggle goodbye messages\n\
                 <code>/setwelcome</code> &lt;text&gt; — Custom welcome (vars: <code>{{first}}</code>, <code>{{mention}}</code>, <code>{{chatname}}</code>, <code>{{id}}</code>)\n\
                 <code>/setgoodbye</code> &lt;text&gt; — Custom goodbye text\n\
                 <code>/resetwelcome</code> / <code>/resetgoodbye</code> — Reset to default\n\
                 <code>/cleanwelcome</code> &lt;on|off&gt; — Delete previous welcome message\n\
                 <code>/cleanservice</code> &lt;on|off&gt; — Delete join/leave service messages\n\
                 <code>/welcomemute</code> &lt;on|off&gt; — Mute new members until they tap Verify\n\
                 <code>/joinrequest</code> &lt;on|off&gt; — Send Approve/Dismiss buttons for join requests",
                pe("USERS_GROUP")
            ),
        ),
    ]
}

fn short_help_label(raw: &str) -> String {
    let lower = raw.to_ascii_lowercase();
    let short = match lower.as_str() {
        "notes & filters" => "notes",
        "group tools" => "tools",
        "blacklists" => "blist",
        "security" => "secure",
        "muting" => "mute",
        "welcome" => "welcome",
        "admins" => "admins",
        "bans" => "bans",
        "warns" => "warns",
        "locks" => "locks",
        "purge" => "purge",
        "afk" => "afk",
        other => other,
    };
    to_small_caps(short)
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
pub fn paginate_help_keyboard(page_n: usize, close: bool) -> RichKeyboard {
    let mut cells: Vec<RichBtn> = Vec::new();
    let close_int = if close { 1 } else { 0 };

    for &key in MUSIC_HELPER_KEYS {
        let safe_key = key.replace(',', "%44");
        cells.push(pbtn(
            short_help_label(key),
            format!("help_helper({safe_key},{page_n},{close_int})"),
            Some(BtnStyle::Primary),
            Some(help_emoji_key(key)),
        ));
    }
    for (mod_name, _) in management_modules() {
        cells.push(pbtn(
            short_help_label(mod_name),
            format!("help_module({},{page_n},{close_int})", mod_name.to_ascii_lowercase()),
            Some(BtnStyle::Primary),
            Some(help_emoji_key(mod_name)),
        ));
    }

    let all_rows: Vec<Vec<RichBtn>> = cells.chunks(HELP_COLS).map(|c| c.to_vec()).collect();
    let max_pages = (all_rows.len() + HELP_ROWS_PER_PAGE - 1) / HELP_ROWS_PER_PAGE;
    let page = page_n.min(max_pages.saturating_sub(1));

    let start = page * HELP_ROWS_PER_PAGE;
    let end = (start + HELP_ROWS_PER_PAGE).min(all_rows.len());
    let mut page_rows = all_rows[start..end].to_vec();

    let mut nav: Vec<RichBtn> = Vec::new();
    if page > 0 {
        nav.push(pbtn(
            "ᴘʀᴇᴠ",
            format!("help_prev({},{close_int})", page - 1),
            Some(BtnStyle::Primary),
            Some("LEFT_CHEVRON"),
        ));
    }
    nav.push(pbtn(
        if close { "ᴄʟᴏsᴇ" } else { "ʙᴀᴄᴋ" },
        if close { "close" } else { "settingsback_helper" },
        Some(if close { BtnStyle::Danger } else { BtnStyle::Primary }),
        Some(if close { "CLOSE" } else { "BACK_ARROW" }),
    ));
    if page + 1 < max_pages {
        nav.push(pbtn(
            "ɴᴇxᴛ",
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
        "Play" => format!(
            "<b>c stands for channel play</b>\n\n\
             <b>✧ {}</b> - Play your query / live link in voice chat. <code>/vplay</code> = video, <code>/playforce</code> = force-play (stops current track instantly).\n\n\
             <b>✧ {}</b> - Playmode panel: Direct/Inline search, Everyone/Admins-only playtype, non-admin mode.\n\n\
             <b>✧ {}</b> - Connect a channel to this group and play in the channel voice chat (<code>/cplay</code> etc.).\n\n\
             <b>✧ {}</b> - Stream a direct / m3u8 URL.\n\n\
             <b>✧ /autoplay /cautoplay</b> [on|off] - Auto-queue similar songs when the queue ends.\n\n\
             <b>✧ /instantplay /streammode</b> [on|off] - Instant play: stream directly without download wait.\n\n\
             <b>✧ /radio /cradio /streamstation</b> [station] - Play a live radio station (<code>/radio</code> lists stations).",
            cmd("PLAY_COMMAND"),
            cmd("PLAYMODE_COMMAND"),
            cmd("CHANNELPLAY_COMMAND"),
            cmd("STREAM_COMMAND"),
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
        "P-List" => format!(
            "<b>{}</b> - Check your whole playlist on the bot server\n\n\
             <b>{}</b> [number|video-id|all] - Delete a song (or all) from your saved playlist\n\n\
             <b>/playplaylist</b> - Start playing your saved playlist in <b>audio</b>\n\n\
             <b>/vplayplaylist</b> - Start playing your saved playlist in <b>video</b>",
            cmd("PLAYLIST_COMMAND"),
            cmd("DELETE_PLAYLIST_COMMAND"),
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
        "Admin" => "\n<b>✧ /voteskip</b> - Vote to skip the current track (admins skip instantly).",
        "Bot" => "\n<b>★ /start</b> - Start the bot / welcome panel.\n\n<b>★ /help</b> - This help menu.\n\n<b>★ /ping /alive</b> - Bot latency, uptime and system status.\n\n<b>★ /settings /setting</b> - Chat settings panel (quality, cleanmode, instant play…).\n\n<b>★ /lang /language</b> - Change bot language for this chat.\n\n<b>★ /privacy</b> - Privacy & support links.\n\n<b>★ /hot /topplayed</b> - Most played tracks (when play stats exist).\n\n<b>★ /lyricsstatus /lyricson /lyricsoff /lyricslang</b> - Synced VC lyrics panel settings.",
        "Dev" => "\n<b>/reload /admincache</b> - Reload bot caches (admin/sudo).\n<b>/set_video_limit</b> [minutes] · <b>/videomode</b> [on|off] - Video limits (sudo).",
        _ => "",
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
                let kb = inline::start_pannel(&state.i18n, &lang, &state.bot_username());
                let _ = state
                    .tg_rich
                    .send_message(chat_id, &text, Some(&kb), Some(msg.id.0), true)
                    .await;
                return Ok(true);
            }

            // Private /start deep links: ?start=help
            if args.trim().eq_ignore_ascii_case("help") {
                let caption = help_header_text(state, &lang);
                let kb = paginate_help_keyboard(0, true);
                if state
                    .tg_rich
                    .send_photo_url(
                        chat_id,
                        &state.config.start_img_url,
                        &caption,
                        Some(&kb),
                        Some(msg.id.0),
                    )
                    .await
                    .is_err()
                {
                    let _ = state
                        .tg_rich
                        .send_message(chat_id, &caption, Some(&kb), Some(msg.id.0), true)
                        .await;
                }
                return Ok(true);
            }

            // Private /start main welcome card
            let bot_mention = state.bot_mention();
            let tpl = state.i18n.get(&lang, "start_1");
            let caption = rich_md(&format_lang(&tpl, &[&bot_mention]));
            let kb = inline::private_panel(&state.i18n, &lang, &state.config, &state.bot_username());
            if state
                .tg_rich
                .send_photo_url(
                    chat_id,
                    &state.config.start_img_url,
                    &caption,
                    Some(&kb),
                    Some(msg.id.0),
                )
                .await
                .is_err()
            {
                let _ = state
                    .tg_rich
                    .send_message(chat_id, &caption, Some(&kb), Some(msg.id.0), true)
                    .await;
            }
            Ok(true)
        }

        ("help", _) | (_, "HELP_COMMAND") => {
            if is_private {
                let caption = help_header_text(state, &lang);
                let kb = paginate_help_keyboard(0, true);
                if state
                    .tg_rich
                    .send_photo_url(
                        chat_id,
                        &state.config.start_img_url,
                        &caption,
                        Some(&kb),
                        Some(msg.id.0),
                    )
                    .await
                    .is_err()
                {
                    let _ = state
                        .tg_rich
                        .send_message(chat_id, &caption, Some(&kb), Some(msg.id.0), true)
                        .await;
                }
            } else {
                let text = format!(
                    "{} <b>ʜᴇʟᴘ ᴍᴇɴᴜ</b>\n\n{}",
                    pe("HELP_SUPPORT"),
                    rich_md(&state.i18n.get(&lang, "help_2"))
                );
                let kb = inline::private_help_panel(&state.i18n, &lang, &state.bot_username());
                let _ = state
                    .tg_rich
                    .send_message(chat_id, &text, Some(&kb), Some(msg.id.0), true)
                    .await;
            }
            Ok(true)
        }

        ("settings", _) | ("setting", _) | (_, "SETTINGS_COMMAND") => {
            let title = msg.chat.title().unwrap_or("Private Chat");
            let text = settings_caption(state, &lang, title, chat_id);
            let kb = inline::setting_markup(&state.i18n, &lang);
            let _ = state
                .tg_rich
                .send_message(chat_id, &text, Some(&kb), Some(msg.id.0), true)
                .await;
            Ok(true)
        }

        ("lang", _) | ("language", _) | ("langs", _) | ("setlang", _) | (_, "LANGUAGE_COMMAND") => {
            let text = rich_md(&state.i18n.get(&lang, "lang_1"));
            let kb = inline::languages_keyboard(&state.i18n, &lang);
            let _ = state
                .tg_rich
                .send_message(chat_id, &text, Some(&kb), Some(msg.id.0), true)
                .await;
            Ok(true)
        }

        ("ping", _) | ("alive", _) | ("aalive", _) | (_, "PING_COMMAND") => {
            let t0 = std::time::Instant::now();
            let checking = format!(
                "{} <b>ᴘɪɴɢ ᴄʜᴇᴄᴋ</b>\n\n{}",
                pe("WIFI_PING"),
                rich_md(&format_lang(
                    &state.i18n.get(&lang, "ping_1"),
                    &[&state.bot_mention()]
                ))
            );
            let msg_id = match state
                .tg_rich
                .send_photo_url(
                    chat_id,
                    &state.config.ping_img_url,
                    &checking,
                    None,
                    Some(msg.id.0),
                )
                .await
            {
                Ok(id) => Some(id),
                Err(_) => state
                    .tg_rich
                    .send_message(chat_id, &checking, None, Some(msg.id.0), true)
                    .await
                    .ok(),
            };

            let latency_ms = t0.elapsed().as_millis();
            let sys = collect_snapshot(state.started_at);
            let final_caption = format!(
                "{} <b>sʏsᴛᴇᴍ sᴛᴀᴛᴜs</b>\n\n\
                 <blockquote>\
                 {} <b>ᴘɪɴɢ :</b> <code>{latency_ms} ms</code>\n\
                 {} <b>ᴜᴘᴛɪᴍᴇ :</b> <code>{}</code>\n\
                 {} <b>ʀᴀᴍ :</b> <code>{:.1}%</code>\n\
                 {} <b>ᴄᴘᴜ :</b> <code>{:.1}%</code>\n\
                 {} <b>ᴅɪsᴋ :</b> <code>{:.1}%</code>\n\
                 {} <b>ᴄʙ ʟᴀᴛᴇɴᴄʏ :</b> <code>{latency_ms} ms</code>\
                 </blockquote>",
                pe("WIFI_PING"),
                pe("BOLT_FAST"),
                pe("CLOCK_DURATION"),
                format_uptime(sys.uptime_secs),
                pe("DATABASE"),
                sys.ram_percent,
                pe("CPU_SERVER"),
                sys.cpu_percent,
                pe("FOLDER"),
                sys.disk_percent,
                pe("TIMER"),
            );
            let kb = inline::support_group_markup(&state.i18n, &lang, &state.config);
            if let Some(mid) = msg_id {
                let _ = state
                    .tg_rich
                    .edit_message(chat_id, mid, &final_caption, Some(&kb), None)
                    .await;
            }
            Ok(true)
        }

        ("stats", _) | ("gstats", _) | (_, "STATS_COMMAND") | (_, "GSTATS_COMMAND") => {
            let uid = msg.from.as_ref().map(|u| u.id.0).unwrap_or(0);
            let is_sudo = state.config.is_owner(uid) || state.db.sudoers_cache.contains_key(&uid);
            let tpl = state.i18n.get(&lang, "gstats_11");
            let caption = format!(
                "{} <b>ʙᴏᴛ sᴛᴀᴛɪsᴛɪᴄs</b>\n\n{}",
                pe("CHART_STATS"),
                rich_md(&format_lang(&tpl, &[&state.bot_mention()]))
            );
            let kb = inline::stats_buttons(&state.i18n, &lang, is_sudo);
            if state
                .tg_rich
                .send_photo_url(
                    chat_id,
                    &state.config.stats_img_url,
                    &caption,
                    Some(&kb),
                    Some(msg.id.0),
                )
                .await
                .is_err()
            {
                let _ = state
                    .tg_rich
                    .send_message(chat_id, &caption, Some(&kb), Some(msg.id.0), true)
                    .await;
            }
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
            let text = format!(
                "<blockquote>{} <b>ᴘʟᴀʏɪɴɢ ɴᴏᴡ</b>\n\n\
                 {} <b>ᴛɪᴛʟᴇ :</b> {}\n\
                 {} <b>ᴅᴜʀᴀᴛɪᴏɴ :</b> <code>{}</code>\n\
                 {} <b>ʀᴇǫᴜᴇsᴛᴇᴅ ʙʏ :</b> {}\n\
                 {} <b>ǫᴜᴇᴜᴇᴅ :</b> <code>{}</code></blockquote>",
                pe("QUEUE_LIST"),
                pe("MUSIC_NOTE"),
                escape_html(&cur.title),
                pe("CLOCK_DURATION"),
                escape_html(&cur.duration_label),
                pe("USER"),
                escape_html(&cur.requested_by),
                pe("DOUBLE_MUSIC_NOTES"),
                tracks.len().saturating_sub(1),
            );
            let kb = inline::queue_markup(&state.i18n, &lang, &cur.id, cplay);
            let _ = state
                .tg_rich
                .send_message(chat_id, &text, Some(&kb), Some(msg.id.0), true)
                .await;
            Ok(true)
        }

        ("lyrics", _) | ("lyricsget", _) | ("lyricsfind", _) | (_, "LYRICS_COMMAND")
        | (_, "LYRICS_TEXT_COMMAND") => {
            if args.trim().is_empty() {
                // Bare /lyrics = synced-lyrics status panel (Python parity).
                let text = lyrics_status_text(state, chat_id);
                let kb = lyrics_status_keyboard(state, chat_id);
                let _ = state.tg_rich.send_message(chat_id, &text, Some(&kb), Some(msg.id.0), true).await;
            } else {
                let query = args.trim().to_string();
                let text = fetch_lyrics(&query).await;
                let _ = state.tg_rich.send_message(chat_id, &text, None, Some(msg.id.0), true).await;
            }
            Ok(true)
        }

        ("lyricsstatus", _) | (_, "LYRICS_STATUS_COMMAND") => {
            if !args.trim().is_empty() {
                let text = fetch_lyrics(args.trim()).await;
                let _ = state.tg_rich.send_message(chat_id, &text, None, Some(msg.id.0), true).await;
            } else {
                let text = lyrics_status_text(state, chat_id);
                let kb = lyrics_status_keyboard(state, chat_id);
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
                let _ = state.tg_rich.send_message(chat_id, "🚫 Only admins / auth users can change VC lyrics.", None, Some(msg.id.0), true).await;
                return Ok(true);
            }
            let on = matches!(cmd, "lyricson" | "lyricsenable");
            state.db.set_setting(chat_id, "vc_lyrics", if on { "true" } else { "false" });
            let text = format!(
                "{} Synced VC lyrics <b>{}</b> for this chat.",
                pe(if on { "CHECK_CIRCLE" } else { "BAN_BLOCK" }),
                if on { "enabled" } else { "disabled" }
            );
            let _ = state.tg_rich.send_message(chat_id, &text, None, Some(msg.id.0), true).await;
            Ok(true)
        }

        ("lyricslang", _) | ("lyricslanguage", _) | (_, "LYRICS_LANG_COMMAND") => {
            let arg = args.trim().to_ascii_lowercase();
            if arg.is_empty() {
                let cur = state.db.get_setting(chat_id, "vc_lyrics_lang").unwrap_or_else(|| "auto".into());
                let text = format!(
                    "{} <b>ʟʏʀɪᴄs ʟᴀɴɢᴜᴀɢᴇ</b>\n\nCurrent: <code>{}</code>\nUsage: <code>/lyricslang auto|hindi|english</code>",
                    pe("MUSIC_NOTE"),
                    escape_html(&cur)
                );
                let kb = vec![
                    vec![
                        pbtn("ᴀᴜᴛᴏ", "lyricslang|auto", Some(BtnStyle::Primary), None),
                        pbtn("ʜɪɴᴅɪ", "lyricslang|hindi", Some(BtnStyle::Primary), None),
                        pbtn("ᴇɴɢʟɪsʜ", "lyricslang|english", Some(BtnStyle::Primary), None),
                    ],
                    vec![pbtn("ᴄʟᴏsᴇ", "close", Some(BtnStyle::Danger), Some("CLOSE"))],
                ];
                let _ = state.tg_rich.send_message(chat_id, &text, Some(&kb), Some(msg.id.0), true).await;
            } else if matches!(arg.as_str(), "auto" | "hindi" | "english" | "hi" | "en") {
                let uid = msg.from.as_ref().map(|u| u.id.0).unwrap_or(0);
                if !state.can_control_playback(bot, chat_id, uid).await {
                    let _ = state.tg_rich.send_message(chat_id, "🚫 Only admins / auth users can change lyrics language.", None, Some(msg.id.0), true).await;
                    return Ok(true);
                }
                let value = match arg.as_str() { "hi" => "hindi", "en" => "english", other => other };
                state.db.set_setting(chat_id, "vc_lyrics_lang", value);
                let _ = state.tg_rich.send_message(chat_id, &format!("{} Lyrics language set to <code>{value}</code>.", pe("CHECK_CIRCLE")), None, Some(msg.id.0), true).await;
            } else {
                let _ = state.tg_rich.send_message(chat_id, "Usage: <code>/lyricslang auto|hindi|english</code>", None, Some(msg.id.0), true).await;
            }
            Ok(true)
        }

        ("song", _) | ("video", _) | (_, "SONG_COMMAND") => {
            let want_video = cmd == "video";
            if args.trim().is_empty() {
                let text = if want_video {
                    "Usage: <code>/video &lt;song name | YouTube link&gt;</code> — downloads MP4.".to_string()
                } else {
                    rich_md(&state.i18n.get(&lang, "song_2"))
                };
                let _ = state.tg_rich.send_message(chat_id, &text, None, Some(msg.id.0), true).await;
            } else {
                let query = args.trim().to_string();
                let status = format!(
                    "{} <b>{} ᴅᴏᴡɴʟᴏᴀᴅ</b>\n\nFetching <code>{}</code>...",
                    pe("DOWNLOAD"),
                    if want_video { "ᴠɪᴅᴇᴏ" } else { "sᴏɴɢ" },
                    escape_html(&query)
                );
                let _ = state.tg_rich.send_message(chat_id, &status, None, Some(msg.id.0), true).await;
                let result: anyhow::Result<()> = async {
                    let meta = state.platforms.resolve_any(&query, want_video).await?;
                    if meta.duration_secs > state.config.song_download_duration_secs {
                        anyhow::bail!("track is longer than the download limit");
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
                                    .ok_or_else(|| anyhow::anyhow!("video download failed: {e1}"))?;
                                let p = state.media_api
                                    .download_stream_to(&stream, std::path::Path::new("downloads"), &meta.id, true)
                                    .await
                                    .map_err(|e| anyhow::anyhow!("video download failed: {e}"))?;
                                let ext = p.extension().and_then(|x| x.to_str()).unwrap_or("").to_ascii_lowercase();
                                if !matches!(ext.as_str(), "mp4" | "mov" | "mkv" | "webm") {
                                    let _ = tokio::fs::remove_file(&p).await;
                                    anyhow::bail!("no MP4/video format available for this track (got .{ext})");
                                }
                                p
                            }
                        }
                    } else {
                        let stream = meta.stream_url.clone().filter(|u| !u.is_empty())
                            .ok_or_else(|| anyhow::anyhow!("no stream URL for this song"))?;
                        state.media_api
                            .download_stream_to(&stream, std::path::Path::new("downloads"), &meta.id, false)
                            .await
                            .map_err(|e| anyhow::anyhow!("{e}"))?
                    };
                    let size = tokio::fs::metadata(&path).await.map(|m| m.len()).unwrap_or(0);
                    if size > 50 * 1024 * 1024 {
                        let _ = tokio::fs::remove_file(&path).await;
                        anyhow::bail!("file is {} MB — over Telegram Bot API's 50 MB upload limit", size / (1024 * 1024));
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
                        &format!("🚫 {} download failed: {}", if want_video { "Video" } else { "Song" }, escape_html(&e.to_string())),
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
            let mut text = format!(
                "{} <b>ɪᴅ ɪɴғᴏ</b>\n\n<b>ᴄʜᴀᴛ ɪᴅ :</b> <code>{chat_id}</code>\n<b>ʏᴏᴜʀ ɪᴅ :</b> <code>{uid}</code>",
                pe("INFO")
            );
            if let Some(ru) = reply_uid {
                text.push_str(&format!("\n<b>ʀᴇᴘʟɪᴇᴅ ᴜsᴇʀ ɪᴅ :</b> <code>{ru}</code>"));
            }
            let _ = state
                .tg_rich
                .send_message(chat_id, &text, None, Some(msg.id.0), true)
                .await;
            Ok(true)
        }

        ("privacy", _) | (_, "PRIVACY_COMMAND") => {
            let mut text = format!(
                "{} <b>ᴘʀɪᴠᴀᴄʏ</b>\n\n                 This bot stores only what it needs to work: served chat/user IDs, per-chat settings (language, playmode, quality), auth/sudo lists, playlists you save, and play statistics.\n                 It does not read your private messages. Group messages are processed only for commands, filters and moderation features admins enable.",
                pe("LOCK")
            );
            let mut kb: RichKeyboard = Vec::new();
            if state.config.privacy_link.starts_with("http") {
                kb.push(vec![pbtn_url("ᴘʀɪᴠᴀᴄʏ ᴘᴏʟɪᴄʏ", state.config.privacy_link.clone(), Some(BtnStyle::Primary), Some("LOCK"))]);
            }
            if state.config.support_group.starts_with("http") {
                kb.push(vec![pbtn_url("sᴜᴘᴘᴏʀᴛ ɢʀᴏᴜᴘ", state.config.support_group.clone(), Some(BtnStyle::Primary), Some("HELP_SUPPORT"))]);
            }
            if state.config.support_channel.starts_with("http") {
                kb.push(vec![pbtn_url("sᴜᴘᴘᴏʀᴛ ᴄʜᴀɴɴᴇʟ", state.config.support_channel.clone(), Some(BtnStyle::Primary), Some("BROADCAST_LIVE"))]);
            }
            kb.push(vec![pbtn("ᴄʟᴏsᴇ", "close", Some(BtnStyle::Danger), Some("CLOSE"))]);
            if kb.len() == 1 {
                text.push_str("\n\n<i>No privacy/support links are configured on this deployment.</i>");
            }
            let _ = state.tg_rich.send_message(chat_id, &text, Some(&kb), Some(msg.id.0), true).await;
            Ok(true)
        }

        // Python /reload had no admin check; here it is admin/sudo (safer).
        ("reload", _) | ("admincache", _) | (_, "RELOAD_COMMAND") => {
            let uid = msg.from.as_ref().map(|u| u.id.0).unwrap_or(0);
            if !state.can_moderate(bot, chat_id, uid).await {
                let _ = state.tg_rich.send_message(chat_id, "🚫 Only admins / sudo can reload caches.", None, Some(msg.id.0), true).await;
                return Ok(true);
            }
            state.db.load_caches().await;
            let text = format!(
                "{} <b>ᴄᴀᴄʜᴇs ʀᴇʟᴏᴀᴅᴇᴅ</b>\n\nSudoers: <code>{}</code> · Auth chats: <code>{}</code> · Autoplay chats: <code>{}</code>",
                pe("CHECK_CIRCLE"),
                state.db.sudoers_cache.len(),
                state.db.auth_users_cache.len(),
                state.db.autoplay_cache.len(),
            );
            let _ = state.tg_rich.send_message(chat_id, &text, None, Some(msg.id.0), true).await;
            Ok(true)
        }

        ("hot", _) | ("topplayed", _) | (_, "HOT_COMMAND") => {
            let mut top = top_tracks(state, Some(chat_id), 10).await;
            let mut scope = "ɪɴ ᴛʜɪs ᴄʜᴀᴛ";
            if top.is_empty() {
                top = top_tracks(state, None, 10).await;
                scope = "ɢʟᴏʙᴀʟ (ᴄʜᴀᴛ ᴅᴀᴛᴀ ɴᴀʜɪ)";
            }
            let text = if top.is_empty() {
                "🔥 <b>Top played</b>\n\nAbhi is chat ke liye play-stats data nahi hai — kuch songs play karo, phir yahan top tracks dikhenge.".to_string()
            } else {
                let mut lines = vec![format!("{} <b>ᴛᴏᴘ ᴘʟᴀʏᴇᴅ {scope}</b>\n", pe("TOP_PODIUM"))];
                for (i, (title, count)) in top.iter().enumerate() {
                    lines.push(format!("<b>{}.</b> {} — <code>{count} plays</code>", i + 1, escape_html(title)));
                }
                lines.join("\n")
            };
            let _ = state.tg_rich.send_message(chat_id, &text, None, Some(msg.id.0), true).await;
            Ok(true)
        }

        ("disable", _) | ("enable", _) => {
            let uid = msg.from.as_ref().map(|u| u.id.0).unwrap_or(0);
            if is_private || !state.can_moderate(bot, chat_id, uid).await {
                let _ = state.tg_rich.send_message(chat_id, "🚫 Only group admins can disable/enable commands.", None, Some(msg.id.0), true).await;
                return Ok(true);
            }
            let target = args.trim().trim_start_matches('/').to_ascii_lowercase();
            if target.is_empty() || !target.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                let _ = state.tg_rich.send_message(chat_id, &format!("Usage: <code>/{cmd} &lt;command&gt;</code>"), None, Some(msg.id.0), true).await;
                return Ok(true);
            }
            if matches!(target.as_str(), "disable" | "enable" | "disabled" | "help" | "start") {
                let _ = state.tg_rich.send_message(chat_id, "🚫 That command cannot be disabled (it would lock admins out).", None, Some(msg.id.0), true).await;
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
                format!("ℹ️ <code>/{target}</code> is already {}.", if cmd == "disable" { "disabled" } else { "enabled" })
            } else if cmd == "disable" {
                format!("🚫 <code>/{target}</code> disabled in this chat. Re-enable: <code>/enable {target}</code>")
            } else {
                format!("✅ <code>/{target}</code> enabled in this chat.")
            };
            let _ = state.tg_rich.send_message(chat_id, &text, None, Some(msg.id.0), true).await;
            Ok(true)
        }

        ("disabled", _) => {
            let list = parse_disabled_cmds(state.db.get_setting(chat_id, "disabled_cmds").as_deref());
            let text = if list.is_empty() {
                "✅ No commands are disabled in this chat.".to_string()
            } else {
                format!(
                    "🚫 <b>ᴅɪsᴀʙʟᴇᴅ ᴄᴏᴍᴍᴀɴᴅs ({})</b>\n\n{}",
                    list.len(),
                    list.iter().map(|c| format!("<code>/{c}</code>")).collect::<Vec<_>>().join(" ")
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
            let text = format!(
                "{} User <code>{target}</code> is <b>{}</b> in this chat{}.",
                pe(if approved { "CHECK_CIRCLE" } else { "INFO" }),
                if approved { "approved" } else { "not approved" },
                if approved { " (exempt from locks/filters)" } else { "" }
            );
            let _ = state.tg_rich.send_message(chat_id, &text, None, Some(msg.id.0), true).await;
            Ok(true)
        }

        ("speedtest", _) | ("spt", _) | (_, "SPEEDTEST_COMMAND") => {
            let uid = msg.from.as_ref().map(|u| u.id.0).unwrap_or(0);
            if !state.is_owner_or_sudo(uid) {
                let _ = state.tg_rich.send_message(chat_id, "🚫 /speedtest is for owner/sudo only.", None, Some(msg.id.0), true).await;
                return Ok(true);
            }
            let _ = state.tg_rich.send_message(chat_id, &format!("{} Running speedtest (10 MB download)…", pe("LOADING")), None, Some(msg.id.0), true).await;
            let measured = measure_download_speed().await;
            let sys = collect_snapshot(state.started_at);
            let speed_block = match measured {
                Ok((mbps, bytes, secs, ttfb_ms)) => format!(
                    "{} <b>ᴅᴏᴡɴʟᴏᴀᴅ :</b> <code>{mbps:.2} Mbps</code>\n{} <b>ᴛʀᴀɴsғᴇʀʀᴇᴅ :</b> <code>{:.1} MB in {secs:.2}s</code>\n{} <b>ʟᴀᴛᴇɴᴄʏ (ᴛᴛғʙ) :</b> <code>{ttfb_ms} ms</code>\n",
                    pe("DOWNLOAD"),
                    pe("CLOCK_DURATION"), bytes as f64 / 1_000_000.0,
                    pe("WIFI_PING"),
                ),
                Err(e) => format!("{} <b>ᴅᴏᴡɴʟᴏᴀᴅ :</b> <code>test failed</code> ({})\n", pe("WARNING"), escape_html(&e)),
            };
            let text = format!(
                "{} <b>sᴘᴇᴇᴅᴛᴇsᴛ</b>\n\n<blockquote>{speed_block}{} <b>ᴄᴘᴜ :</b> <code>{:.1}%</code>\n{} <b>ʀᴀᴍ :</b> <code>{:.1}%</code>\n{} <b>ᴅɪsᴋ :</b> <code>{:.1}%</code>\n{} <b>ᴜᴘᴛɪᴍᴇ :</b> <code>{}</code></blockquote>",
                pe("BOLT_FAST"),
                pe("CPU_SERVER"), sys.cpu_percent,
                pe("DATABASE"), sys.ram_percent,
                pe("FOLDER"), sys.disk_percent,
                pe("CLOCK_DURATION"), format_uptime(sys.uptime_secs),
            );
            let _ = state.tg_rich.send_message(chat_id, &text, None, Some(msg.id.0), true).await;
            Ok(true)
        }

        _ => Ok(false),
    }
}


fn lyrics_status_text(state: &AppState, chat_id: i64) -> String {
    let on = state.db.setting_bool(chat_id, "vc_lyrics", state.config.vc_lyrics);
    let lang = state.db.get_setting(chat_id, "vc_lyrics_lang").unwrap_or_else(|| "auto".into());
    format!(
        "<blockquote>{} <b>sʏɴᴄᴇᴅ ʟʏʀɪᴄs</b>\n\n<b>sᴛᴀᴛᴜs :</b> <code>{}</code>\n<b>ʟᴀɴɢᴜᴀɢᴇ :</b> <code>{}</code>\n<i>Toggle with the buttons (admin) or /lyricson · /lyricsoff. Search lyrics text with /lyrics &lt;song&gt;.</i></blockquote>",
        pe("MUSIC_NOTE"),
        if on { "ENABLED" } else { "DISABLED" },
        escape_html(&lang),
    )
}

fn lyrics_status_keyboard(state: &AppState, chat_id: i64) -> RichKeyboard {
    let on = state.db.setting_bool(chat_id, "vc_lyrics", state.config.vc_lyrics);
    vec![
        vec![
            pbtn(if on { "✅ ᴏɴ" } else { "ᴛᴜʀɴ ᴏɴ" }, "lyrics|on", Some(BtnStyle::Primary), Some("CHECK_CIRCLE")),
            pbtn(if on { "ᴛᴜʀɴ ᴏғғ" } else { "🚫 ᴏғғ" }, "lyrics|off", Some(BtnStyle::Danger), Some("BAN_BLOCK")),
        ],
        vec![pbtn("ᴄʟᴏsᴇ", "close", Some(BtnStyle::Danger), Some("CLOSE"))],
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
async fn fetch_lyrics(query: &str) -> String {
    let client = match reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(15))
        .build()
    {
        Ok(c) => c,
        Err(_) => return "🚫 Lyrics service unavailable.".into(),
    };
    let resp = client
        .get("https://lrclib.net/api/search")
        .query(&[("q", query)])
        .header("User-Agent", "AoiTgMusicBot (https://www.aoinetwork.in)")
        .send()
        .await;
    let items: Vec<serde_json::Value> = match resp {
        Ok(r) if r.status().is_success() => r.json().await.unwrap_or_default(),
        _ => return "🚫 Lyrics not found / service unavailable.".into(),
    };
    for item in &items {
        if let Some(lyrics) = item.get("plainLyrics").and_then(|v| v.as_str()) {
            if !lyrics.trim().is_empty() {
                let title = item.get("trackName").and_then(|v| v.as_str()).unwrap_or(query);
                let artist = item.get("artistName").and_then(|v| v.as_str()).unwrap_or("");
                let body: String = lyrics.chars().take(3500).collect();
                return format!(
                    "{} <b>ʟʏʀɪᴄs</b>\n<b>{}</b> — {}\n\n{}",
                    pe("MUSIC_NOTE"),
                    escape_html(title),
                    escape_html(artist),
                    escape_html(&body)
                );
            }
        }
    }
    format!("🚫 No lyrics found for <code>{}</code>.", escape_html(query))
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
    let chat_title = msg.chat.title().unwrap_or("Private Chat");
    let lang = state.db.get_lang(chat_id).await;
    let uid = q.from.id.0;
    let is_sudo = state.config.is_owner(uid) || state.db.sudoers_cache.contains_key(&uid);

    // ── Help menu navigation & categories ──
    if data == "settings_back_helper" {
        let caption = help_header_text(state, &lang);
        let kb = paginate_help_keyboard(0, false);
        let _ = state
            .tg_rich
            .edit_message(chat_id, msg_id, &caption, Some(&kb), None)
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
                .edit_message(chat_id, msg_id, &caption, Some(&kb), None)
                .await;
        } else {
            let text = settings_caption(state, &lang, chat_title, chat_id);
            let kb = inline::setting_markup(&state.i18n, &lang);
            let _ = state
                .tg_rich
                .edit_message(chat_id, msg_id, &text, Some(&kb), None)
                .await;
        }
        let _ = state.tg_rich.answer_callback(&q.id.0, None, false).await;
        return Ok(true);
    }

    if data == "settings_helper" {
        let text = settings_caption(state, &lang, chat_title, chat_id);
        let kb = inline::setting_markup(&state.i18n, &lang);
        let _ = state
            .tg_rich
            .edit_message(chat_id, msg_id, &text, Some(&kb), None)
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
        let kb = paginate_help_keyboard(page, close);
        let _ = state
            .tg_rich
            .edit_message(chat_id, msg_id, &caption, Some(&kb), None)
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
            "ʙᴀᴄᴋ",
            format!("help_prev({page},{close})"),
            Some(BtnStyle::Primary),
            Some("BACK_ARROW"),
        )]];
        let _ = state
            .tg_rich
            .edit_message(chat_id, msg_id, &text, Some(&kb), None)
            .await;
        let _ = state.tg_rich.answer_callback(&q.id.0, None, false).await;
        return Ok(true);
    }

    if let Some(inner) = data.strip_prefix("help_module(").and_then(|s| s.strip_suffix(')')) {
        let parts: Vec<&str> = inner.split(',').collect();
        let mod_key = parts.first().copied().unwrap_or("");
        let page = parts.get(1).and_then(|s| s.parse::<usize>().ok()).unwrap_or(0);
        let close = parts.get(2).copied().unwrap_or("1");
        let text = management_modules()
            .into_iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(mod_key))
            .map(|(_, help)| help)
            .unwrap_or_else(|| format!("{} <b>{}</b>", pe("INFO"), escape_html(mod_key)));
        let kb = vec![vec![pbtn(
            "ʙᴀᴄᴋ",
            format!("help_prev({page},{close})"),
            Some(BtnStyle::Primary),
            Some("BACK_ARROW"),
        )]];
        let _ = state
            .tg_rich
            .edit_message(chat_id, msg_id, &text, Some(&kb), None)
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
            .edit_message(chat_id, msg_id, &text, Some(&kb), None)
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
            .answer_callback(&q.id.0, Some("🚫 Only group admins can change settings"), true)
            .await;
        return Ok(true);
    }

    if let Some(code) = data.strip_prefix("languages:") {
        let _ = state.db.set_lang(chat_id, code).await;
        let new_lang = code.to_string();
        let alert = state.i18n.get(&new_lang, "lang_2");
        let _ = state.tg_rich.answer_callback(&q.id.0, Some(&alert), true).await;
        let kb = inline::languages_keyboard(&state.i18n, &new_lang);
        let text = rich_md(&state.i18n.get(&new_lang, "lang_1"));
        let _ = state
            .tg_rich
            .edit_message(chat_id, msg_id, &text, Some(&kb), None)
            .await;
        return Ok(true);
    }

    // ── Synced-lyrics panel callbacks (admin) ──
    if data == "lyrics|on" || data == "lyrics|off" || data.starts_with("lyricslang|") {
        if !is_private && !state.can_control_playback(bot, chat_id, uid).await {
            let _ = state.tg_rich.answer_callback(&q.id.0, Some("🚫 Admins / auth users only"), true).await;
            return Ok(true);
        }
        if let Some(code) = data.strip_prefix("lyricslang|") {
            if matches!(code, "auto" | "hindi" | "english") {
                state.db.set_setting(chat_id, "vc_lyrics_lang", code);
            }
        } else {
            state.db.set_setting(chat_id, "vc_lyrics", if data == "lyrics|on" { "true" } else { "false" });
        }
        let text = lyrics_status_text(state, chat_id);
        let kb = lyrics_status_keyboard(state, chat_id);
        let _ = state.tg_rich.edit_message(chat_id, msg_id, &text, Some(&kb), None).await;
        let _ = state.tg_rich.answer_callback(&q.id.0, Some("✅ Saved"), false).await;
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
                .answer_callback(&q.id.0, Some(&format!("Audio quality set to {data}")), false)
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
                .answer_callback(&q.id.0, Some(&format!("Video quality set to {data}")), false)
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
                    Some(&format!("Authorized users in this chat: {count}")),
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
            let msg_txt = state.i18n.get(&lang, "setting_5");
            let _ = state.tg_rich.answer_callback(&q.id.0, Some(&msg_txt), true).await;
            return Ok(true);
        }
        "CMANSWER" => {
            let msg_txt = state.i18n.get(&lang, "setting_10");
            let _ = state.tg_rich.answer_callback(&q.id.0, Some(&msg_txt), true).await;
            return Ok(true);
        }
        "COMMANDANSWER" => {
            let msg_txt = state.i18n.get(&lang, "setting_11");
            let _ = state.tg_rich.answer_callback(&q.id.0, Some(&msg_txt), true).await;
            return Ok(true);
        }
        "INSTANTPLAYANSWER" => {
            let msg_txt = state.i18n.get(&lang, "setting_15");
            let _ = state.tg_rich.answer_callback(&q.id.0, Some(&msg_txt), true).await;
            return Ok(true);
        }
        // ── Stats callbacks ──
        "GlobalStats" => {
            let tpl = state.i18n.get(&lang, "gstats_11");
            let caption = format!(
                "{} <b>ʙᴏᴛ sᴛᴀᴛɪsᴛɪᴄs</b>\n\n{}",
                pe("CHART_STATS"),
                rich_md(&format_lang(&tpl, &[&state.bot_mention()]))
            );
            let kb = inline::stats_buttons(&state.i18n, &lang, is_sudo);
            let _ = state
                .tg_rich
                .edit_message(chat_id, msg_id, &caption, Some(&kb), None)
                .await;
            let _ = state.tg_rich.answer_callback(&q.id.0, None, false).await;
            return Ok(true);
        }
        "TopOverall" | "TOPMARKUPGET" | "GETSTATS" => {
            let users = state.db.count_collection(collections::TG_USERS).await;
            let chats = state.db.count_collection(collections::CHATS).await;
            let play_rows = state.db.count_collection(collections::PLAY_STATS).await;
            let text = format!(
                "{} <b>ᴏᴠᴇʀᴀʟʟ sᴛᴀᴛs</b>\n\n\
                 <blockquote>\
                 {} <b>sᴇʀᴠᴇᴅ ᴄʜᴀᴛs :</b> <code>{chats}</code>\n\
                 {} <b>sᴇʀᴠᴇᴅ ᴜsᴇʀs :</b> <code>{users}</code>\n\
                 {} <b>ᴀᴄᴛɪᴠᴇ ᴠᴏɪᴄᴇ ᴄʜᴀᴛs :</b> <code>{}</code>\n\
                 {} <b>ǫᴜᴇᴜᴇᴅ ᴄʜᴀᴛs :</b> <code>{}</code>\n\
                 {} <b>ᴀssɪsᴛᴀɴᴛs :</b> <code>{}/{} healthy</code>\n\
                 {} <b>ᴘʟᴀʏ-sᴛᴀᴛ ʀᴏᴡs :</b> <code>{play_rows}</code>\n\
                 {} <b>ᴜᴘᴛɪᴍᴇ :</b> <code>{}</code>\
                 </blockquote>",
                pe("TOP_PODIUM"),
                pe("USERS_GROUP"),
                pe("USER"),
                pe("BROADCAST_LIVE"), state.voice.active_count(),
                pe("QUEUE_LIST"), state.queue.active_chats().len(),
                pe("BOT"), state.assistants.healthy_count(), state.assistants.count(),
                pe("MUSIC_NOTE"),
                pe("CLOCK_DURATION"), format_uptime(state.started_at.elapsed().as_secs()),
            );
            let kb = inline::get_stats_markup(&state.i18n, &lang);
            let _ = state.tg_rich.edit_message(chat_id, msg_id, &text, Some(&kb), None).await;
            let _ = state.tg_rich.answer_callback(&q.id.0, None, false).await;
            return Ok(true);
        }
        "bot_stats_sudo" => {
            if !is_sudo {
                let _ = state
                    .tg_rich
                    .answer_callback(&q.id.0, Some("Sudoers only!"), true)
                    .await;
                return Ok(true);
            }
            let sys = collect_snapshot(state.started_at);
            let users = state.db.count_collection(collections::TG_USERS).await;
            let chats = state.db.count_collection(collections::CHATS).await;
            let text = format!(
                "{} <b>sʏsᴛᴇᴍ &amp; ʙᴏᴛ sᴛᴀᴛs</b>\n\n\
                 <blockquote>\
                 {} <b>ᴄᴘᴜ :</b> <code>{:.1}%</code>\n\
                 {} <b>ʀᴀᴍ :</b> <code>{:.1}%</code>\n\
                 {} <b>ᴅɪsᴋ :</b> <code>{:.1}%</code>\n\
                 {} <b>ᴜᴘᴛɪᴍᴇ :</b> <code>{}</code>\n\
                 {} <b>ᴄʜᴀᴛs :</b> <code>{chats}</code>  ·  <b>ᴜsᴇʀs :</b> <code>{users}</code>\n\
                 {} <b>ᴀᴄᴛɪᴠᴇ ᴠᴄ :</b> <code>{}</code>  ·  <b>ᴀssɪsᴛᴀɴᴛs :</b> <code>{}/{}</code>\n\
                 {} <b>sᴜᴅᴏᴇʀs :</b> <code>{}</code>  ·  <b>ɢʙᴀɴɴᴇᴅ :</b> <code>{}</code>  ·  <b>ʙʟᴏᴄᴋᴇᴅ :</b> <code>{}</code>\
                 </blockquote>",
                pe("CHART_STATS"),
                pe("CPU_SERVER"),
                sys.cpu_percent,
                pe("DATABASE"),
                sys.ram_percent,
                pe("FOLDER"),
                sys.disk_percent,
                pe("CLOCK_DURATION"),
                format_uptime(sys.uptime_secs),
                pe("USERS_GROUP"),
                pe("BROADCAST_LIVE"), state.voice.active_count(),
                state.assistants.healthy_count(), state.assistants.count(),
                pe("SHIELD_ADMIN"), state.db.sudoers_cache.len(),
                state.db.gbanned_cache.len(), state.db.blocked_cache.len(),
            );
            let kb = inline::back_stats_buttons(&state.i18n, &lang);
            let _ = state
                .tg_rich
                .edit_message(chat_id, msg_id, &text, Some(&kb), None)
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
                    "Abhi play-stats data nahi hai — songs play hone par top tracks yahan dikhenge.".to_string()
                } else {
                    top.iter().enumerate()
                        .map(|(i, (t, c))| format!("<b>{}.</b> {} — <code>{c} plays</code>", i + 1, escape_html(t)))
                        .collect::<Vec<_>>().join("\n")
                }
            }
            "Chats" => {
                let chats = state.db.count_collection(collections::CHATS).await;
                format!(
                    "<b>sᴇʀᴠᴇᴅ ᴄʜᴀᴛs :</b> <code>{chats}</code>\n<b>ᴀᴄᴛɪᴠᴇ ᴠᴏɪᴄᴇ ᴄʜᴀᴛs :</b> <code>{}</code>\n<b>ǫᴜᴇᴜᴇᴅ ᴄʜᴀᴛs :</b> <code>{}</code>\n<b>ʙʟᴀᴄᴋʟɪsᴛᴇᴅ ᴄʜᴀᴛs :</b> <code>{}</code>",
                    state.voice.active_count(),
                    state.queue.active_chats().len(),
                    state.db.blacklisted_chats_cache.len(),
                )
            }
            "Users" => {
                let users = state.db.count_collection(collections::TG_USERS).await;
                format!(
                    "<b>sᴇʀᴠᴇᴅ ᴜsᴇʀs :</b> <code>{users}</code>\n<b>sᴜᴅᴏᴇʀs :</b> <code>{}</code>\n<b>ɢʙᴀɴɴᴇᴅ :</b> <code>{}</code>\n<b>ʙʟᴏᴄᴋᴇᴅ :</b> <code>{}</code>",
                    state.db.sudoers_cache.len(),
                    state.db.gbanned_cache.len(),
                    state.db.blocked_cache.len(),
                )
            }
            "Here" => {
                let tracks = state.queue.list(chat_id);
                let current = tracks.first()
                    .map(|t| format!("{} <code>[{}]</code>", escape_html(&t.title), escape_html(&t.duration_label)))
                    .unwrap_or_else(|| "nothing playing".into());
                format!(
                    "<b>ᴄʜᴀᴛ ɪᴅ :</b> <code>{chat_id}</code>\n<b>ᴘʟᴀʏɪɴɢ :</b> {current}\n<b>ǫᴜᴇᴜᴇ :</b> <code>{} tracks</code>\n<b>ᴠᴄ ᴀᴄᴛɪᴠᴇ :</b> <code>{}</code>\n<b>ᴀᴜᴛᴏᴘʟᴀʏ :</b> <code>{}</code>\n<b>ᴘʟᴀʏᴛʏᴘᴇ :</b> <code>{}</code>",
                    tracks.len(),
                    if state.voice.is_active(chat_id) { "yes" } else { "no" },
                    if state.db.is_autoplay(chat_id) { "on" } else { "off" },
                    if state.db.is_playtype_everyone(chat_id) { "everyone" } else { "admins only" },
                )
            }
            other => format!("Unknown stats view: {}", escape_html(other)),
        };
        let text = format!(
            "{} <b>sᴛᴀᴛs — {}</b>\n\n<blockquote>{body}</blockquote>",
            pe("CHART_STATS"),
            escape_html(kind)
        );
        let kb = inline::back_stats_buttons(&state.i18n, &lang);
        let _ = state.tg_rich.edit_message(chat_id, msg_id, &text, Some(&kb), None).await;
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
                .answer_callback(&q.id.0, Some("Queue is empty."), true)
                .await;
            return Ok(true);
        }
        let mut lines = vec![format!(
            "{} <b>ǫᴜᴇᴜᴇᴅ ᴛʀᴀᴄᴋs ({})</b>\n",
            pe("QUEUE_LIST"),
            tracks.len()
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
                    format!("ʀᴇᴍᴏᴠᴇ #{}", idx + 1),
                    format!("qdel {idx}|{cplay}"),
                    Some(BtnStyle::Danger),
                    Some("TRASH_DELETE"),
                )]);
            }
        }
        kb.extend(inline::queue_back_markup(&state.i18n, &lang, cplay));
        let _ = state
            .tg_rich
            .edit_message(chat_id, msg_id, &lines.join("\n"), Some(&kb), None)
            .await;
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
        if !state.can_control_playback(bot, chat_id, uid).await {
            let _ = state
                .tg_rich
                .answer_callback(&q.id.0, Some("🚫 Admins / auth users only"), true)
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
                .answer_callback(&q.id.0, Some(&format!("Removed: {}", removed.title)), false)
                .await;
        } else {
            let _ = state
                .tg_rich
                .answer_callback(&q.id.0, Some("Track not found."), false)
                .await;
        }
        let kb = inline::queue_back_markup(&state.i18n, &lang, cplay);
        let tracks = state.queue.list(target_chat);
        let mut lines = vec![format!(
            "{} <b>ǫᴜᴇᴜᴇᴅ ᴛʀᴀᴄᴋs ({})</b>\n",
            pe("QUEUE_LIST"),
            tracks.len()
        )];
        for (i, t) in tracks.iter().take(15).enumerate() {
            lines.push(format!(
                "• <b>{}.</b> {} <code>[{}]</code>",
                i + 1,
                escape_html(&t.title),
                escape_html(&t.duration_label)
            ));
        }
        let _ = state
            .tg_rich
            .edit_message(chat_id, msg_id, &lines.join("\n"), Some(&kb), None)
            .await;
        return Ok(true);
    }

    if let Some(cplay) = data.strip_prefix("queue_back_timer ") {
        if let Some(cur) = state.queue.current(chat_id) {
            let tracks = state.queue.list(chat_id);
            let text = format!(
                "<blockquote>{} <b>ᴘʟᴀʏɪɴɢ ɴᴏᴡ</b>\n\n\
                 {} <b>ᴛɪᴛʟᴇ :</b> {}\n\
                 {} <b>ᴅᴜʀᴀᴛɪᴏɴ :</b> <code>{}</code>\n\
                 {} <b>ʀᴇǫᴜᴇsᴛᴇᴅ ʙʏ :</b> {}\n\
                 {} <b>ǫᴜᴇᴜᴇᴅ :</b> <code>{}</code></blockquote>",
                pe("QUEUE_LIST"),
                pe("MUSIC_NOTE"),
                escape_html(&cur.title),
                pe("CLOCK_DURATION"),
                escape_html(&cur.duration_label),
                pe("USER"),
                escape_html(&cur.requested_by),
                pe("DOUBLE_MUSIC_NOTES"),
                tracks.len().saturating_sub(1),
            );
            let kb = inline::queue_markup(&state.i18n, &lang, &cur.id, cplay);
            let _ = state
                .tg_rich
                .edit_message(chat_id, msg_id, &text, Some(&kb), None)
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
        let p0 = paginate_help_keyboard(0, true);
        // 4 rows of 3 buttons + 1 nav row = 5 rows on page 0
        assert_eq!(p0.len(), 5);
        assert_eq!(p0[0].len(), 3);
        assert_eq!(p0[0][0].text, "ᴀᴜᴛʜ");
        assert_eq!(p0[4].len(), 2); // Close + Next
        assert_eq!(p0[4][0].text, "ᴄʟᴏsᴇ");
        assert_eq!(p0[4][1].text, "ɴᴇxᴛ");

        let p1 = paginate_help_keyboard(1, false);
        // Remaining 9 items = 3 rows of 3 + 1 nav row = 4 rows
        assert_eq!(p1.len(), 4);
        assert_eq!(p1[3][0].text, "ᴘʀᴇᴠ");
        assert_eq!(p1[3][1].text, "ʙᴀᴄᴋ");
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
