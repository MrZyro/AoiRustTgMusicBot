//! Centralized Telegram Premium (Custom) Emoji registry (Musiciconis pack),
//! HTML formatting helpers, small-caps typography, and rich card builders.
//!
//! Preserves all 150 configured custom emoji IDs verbatim from `AoiMusic/utils/premium_emoji.py`.

use once_cell::sync::Lazy;
use std::collections::HashMap;

/// Invisible 0px non-whitespace character for icon-only buttons.
pub const BLANK_BTN_TEXT: &str = "\u{2060}";

/// All 150 Musiciconis Telegram Premium Custom Emoji IDs: key -> (emoji_id, fallback_emoji).
pub static PREMIUM_EMOJIS: Lazy<HashMap<&'static str, (&'static str, &'static str)>> = Lazy::new(|| {
    let mut m = HashMap::with_capacity(160);
    m.insert("PLAY", ("6066663132623807248", "▶️"));
    m.insert("PAUSE", ("6066418362437608659", "⏸️"));
    m.insert("STOP", ("6066654031588107383", "⏹️"));
    m.insert("PREVIOUS_TRACK", ("6066492935954767988", "⏮️"));
    m.insert("NEXT_TRACK", ("6066451463750558746", "⏭️"));
    m.insert("MUSIC_NOTE", ("6066607426897977062", "🎵"));
    m.insert("DOUBLE_MUSIC_NOTES", ("6066500426377732551", "🎶"));
    m.insert("HEADPHONES", ("6069022186360807592", "🎧"));
    m.insert("MICROPHONE", ("6066698115132434387", "🎤"));
    m.insert("VOLUME_UP", ("6069033293146235233", "🔊"));
    m.insert("VOLUME_DOWN", ("6066517610541883855", "🔉"));
    m.insert("VOLUME_MUTE", ("6066695134425131213", "🔇"));
    m.insert("REPEAT", ("6066811193031402055", "🔁"));
    m.insert("SHUFFLE", ("6068679336301437040", "🔀"));
    m.insert("EQUALIZER", ("6066421922965496337", "📊"));
    m.insert("VINYL_DISC", ("6066871240969167384", "💿"));
    m.insert("QUEUE_LIST", ("6066733492778049530", "📋"));
    m.insert("SLIDERS_EQ", ("6068611501587964858", "🎚️"));
    m.insert("VIDEO_STREAM", ("6066909517717709517", "🎬"));
    m.insert("IMAGE_PHOTO", ("6066907950054647168", "🖼️"));
    m.insert("CLOSE", ("6066466053754463286", "❌"));
    m.insert("CHECK", ("6066820255412396225", "✔️"));
    m.insert("CHECK_CIRCLE", ("6066426591594946706", "✅"));
    m.insert("PLUS", ("6069080524901589066", "➕"));
    m.insert("MINUS", ("6069098147152407481", "➖"));
    m.insert("REFRESH", ("6066643856810582424", "🔄"));
    m.insert("SEARCH", ("6066390569704240313", "🔎"));
    m.insert("SETTINGS", ("6066744943160861801", "⚙️"));
    m.insert("HOME", ("6066493627444502468", "🏠"));
    m.insert("MENU", ("6068858329063498934", "☰"));
    m.insert("GRID", ("6068839418322493676", "🔢"));
    m.insert("BACK_ARROW", ("6066659211318667082", "⬅️"));
    m.insert("FORWARD_ARROW", ("6066487970972574543", "➡️"));
    m.insert("LEFT_CHEVRON", ("6068982135790773184", "◀️"));
    m.insert("RIGHT_CHEVRON", ("6066847584289300037", "▶️"));
    m.insert("UP_ARROW", ("6066502921753730261", "⬆️"));
    m.insert("DOWN_ARROW", ("6066869149320096120", "⬇️"));
    m.insert("REPLY_UNDO", ("6066773689376974660", "↩️"));
    m.insert("FORWARD_REDO", ("6068977707679491244", "↪️"));
    m.insert("DOWNLOAD", ("6066567341968205231", "⬇️"));
    m.insert("UPLOAD", ("6068905788452118309", "⬆️"));
    m.insert("SHARE", ("6066454770875376573", "📤"));
    m.insert("LINK", ("6068787500757818784", "🔗"));
    m.insert("COPY", ("6066511434378911635", "📋"));
    m.insert("EDIT_PENCIL", ("6066788180596629769", "✏️"));
    m.insert("TRASH_DELETE", ("6066593365175051883", "🗑️"));
    m.insert("POWER", ("6069089677476898273", "⏻"));
    m.insert("LOGOUT_EXIT", ("6066453804507734747", "🚪"));
    m.insert("BOT", ("6066465456754009142", "🤖"));
    m.insert("USER", ("6068943987891250263", "👤"));
    m.insert("USERS_GROUP", ("6069153556525490415", "👥"));
    m.insert("CHAT_BUBBLE", ("6068955730331836389", "💬"));
    m.insert("SEND_PAPERPLANE", ("6066781111080461731", "✈️"));
    m.insert("BELL_NOTIFY", ("6066892797410026603", "🔔"));
    m.insert("MEGAPHONE", ("6066739479962462015", "📣"));
    m.insert("BROADCAST_LIVE", ("6066731577222636252", "📡"));
    m.insert("HELP_SUPPORT", ("6066518181772534867", "❓"));
    m.insert("INFO", ("6066810230958727559", "ℹ️"));
    m.insert("WARNING", ("6068917728461202134", "⚠️"));
    m.insert("BAN_BLOCK", ("6066496702641087303", "🚫"));
    m.insert("RANK_1", ("6066824481660215642", "🥇"));
    m.insert("RANK_2", ("6066561045546149371", "🥈"));
    m.insert("RANK_3", ("6066390664193516627", "🥉"));
    m.insert("TOP_PODIUM", ("6069147178499056826", "🏆"));
    m.insert("CROWN_OWNER", ("6066440932490748910", "👑"));
    m.insert("TROPHY", ("6069099929563833379", "🏆"));
    m.insert("MEDAL", ("6066573458001634091", "🏅"));
    m.insert("STAR", ("6068887487596470694", "⭐"));
    m.insert("SPARKLES_AI", ("6066656509784237873", "✨"));
    m.insert("DIAMOND_VIP", ("6066369953861217466", "💎"));
    m.insert("FIRE_STREAK", ("6066570580373544527", "🔥"));
    m.insert("BOLT_FAST", ("6069025987406864231", "⚡"));
    m.insert("HEART", ("6066908821933014310", "❤️"));
    m.insert("GIFT", ("6066902422431736194", "🎁"));
    m.insert("COIN", ("6066439974713041800", "🪙"));
    m.insert("WALLET", ("6066573664160064324", "👛"));
    m.insert("SHOP_BAG", ("6066531964322586517", "🛍️"));
    m.insert("CART", ("6069068275654861776", "🛒"));
    m.insert("TICKET_PASS", ("6068945688698299114", "🎫"));
    m.insert("VERIFIED_BADGE", ("6068908631720468739", "✅"));
    m.insert("LOCK", ("6066820006304293400", "🔒"));
    m.insert("UNLOCK", ("6066356987354948403", "🔓"));
    m.insert("SHIELD_ADMIN", ("6069034461377341161", "🛡️"));
    m.insert("SHIELD_CHECK", ("6066539682378818005", "🛡️"));
    m.insert("KEY_ACCESS", ("6066687386304128094", "🔑"));
    m.insert("CLOCK_DURATION", ("6066884624087262867", "🕒"));
    m.insert("TIMER_COOLDOWN", ("6068633259892285750", "⏱️"));
    m.insert("CALENDAR_DAILY", ("6066622115686129339", "📅"));
    m.insert("CHART_STATS", ("6068970977465738321", "📊"));
    m.insert("TRENDING_UP", ("6068972704042591222", "📈"));
    m.insert("CPU_SERVER", ("6066457717222940664", "🖥️"));
    m.insert("DATABASE", ("6066620191540781859", "💾"));
    m.insert("WIFI_PING", ("6066539334486466977", "📶"));
    m.insert("TERMINAL_DEV", ("6066621647534695715", "💻"));
    m.insert("GLOBE_LANG", ("6068829578552421812", "🌐"));
    m.insert("GAMEPAD", ("6066673363235906350", "🎮"));
    m.insert("DICE_LUCK", ("6066644080148882936", "🎲"));
    m.insert("FOLDER", ("6066763802362259241", "📁"));
    m.insert("DOCUMENT_RULES", ("6066514191747915995", "📄"));
    m.insert("MIC_ON", ("6066698115132434387", "🎤"));
    m.insert("MIC_OFF", ("6066695134425131213", "🔇"));
    m.insert("SPEAKER_ON", ("6069033293146235233", "🔊"));
    m.insert("SPEAKER_OFF", ("6066695134425131213", "🔇"));
    m.insert("MUSIC_ON", ("6066607426897977062", "🎵"));
    m.insert("MUSIC_OFF", ("6066695134425131213", "🔇"));
    m.insert("PLAY_CIRCLE", ("6066663132623807248", "▶️"));
    m.insert("VIDEO_ON", ("6066909517717709517", "🎬"));
    m.insert("STOP_CIRCLE", ("6066654031588107383", "⏹️"));
    m.insert("VIDEO_OFF", ("6066695134425131213", "🔇"));
    m.insert("PLAYLIST", ("6066733492778049530", "📋"));
    m.insert("ROBOT", ("6066465456754009142", "🤖"));
    m.insert("FORWARD", ("6066487970972574543", "➡️"));
    m.insert("PIN", ("6066810230958727559", "ℹ️"));
    m.insert("MUTE", ("6066695134425131213", "🔇"));
    m.insert("SPEED", ("6066451463750558746", "⏭️"));
    m.insert("TIMER", ("6068633259892285750", "⏱️"));
    m.insert("LOADING", ("6066643856810582424", "🔄"));
    m.insert("MAIL", ("6066781111080461731", "✈️"));
    m.insert("YOUTUBE", ("6066909517717709517", "🎬"));
    m.insert("CROSS_BADGE", ("6066466053754463286", "❌"));
    m.insert("SPARKLES", ("6066656509784237873", "✨"));
    m.insert("CLOCK_24H", ("6066884624087262867", "🕒"));
    m.insert("HOURGLASS", ("6068633259892285750", "⏱️"));
    m.insert("GIFT_ALT", ("6066902422431736194", "🎁"));
    m.insert("USER_BLOCKED", ("6066496702641087303", "🚫"));
    m.insert("COMPOSE", ("6066788180596629769", "✏️"));
    m.insert("PENCIL", ("6066788180596629769", "✏️"));
    m.insert("FILE", ("6066514191747915995", "📄"));
    m.insert("SEARCH_ALT", ("6066390569704240313", "🔎"));
    m.insert("LIVE_DOT", ("6066731577222636252", "📡"));
    m.insert("PLAY_OUTLINE", ("6066663132623807248", "▶️"));
    m.insert("LOOP", ("6066811193031402055", "🔁"));
    m.insert("LIGHTNING", ("6069025987406864231", "⚡"));
    m.insert("EQ_OFF", ("6066418362437608659", "⏸️"));
    m.insert("ADD_PLAYLIST", ("6069080524901589066", "➕"));
    m.insert("MUSIC_SINGLE", ("6066607426897977062", "🎵"));
    m.insert("DOWNLOAD_TRAY", ("6066567341968205231", "⬇️"));
    m.insert("CHECKMARK", ("6066426591594946706", "✅"));
    m.insert("NEW_BADGE", ("6066656509784237873", "✨"));
    m.insert("WAVE", ("6066656509784237873", "✨"));
    m.insert("ANIME_WINK", ("6066656509784237873", "✨"));
    m.insert("ANIME_COOL", ("6068887487596470694", "⭐"));
    m.insert("BEST_BADGE", ("6066440932490748910", "👑"));
    m.insert("VERIFIED", ("6068908631720468739", "✅"));
    m.insert("GRID_MENU", ("6068839418322493676", "🔢"));
    m.insert("TRASH", ("6066593365175051883", "🗑️"));
    m.insert("CLOVER", ("6066656509784237873", "✨"));
    m.insert("CROWN", ("6066440932490748910", "👑"));
    m.insert("LEVEL_UP", ("6068972704042591222", "📈"));
    m.insert("TOP_ICON", ("6069147178499056826", "🏆"));
    m
});

/// Render a Telegram HTML `<tg-emoji emoji-id="...">fallback</tg-emoji>` tag.
pub fn pe(key: &str) -> String {
    if let Some((id, fallback)) = PREMIUM_EMOJIS.get(key) {
        format!("<tg-emoji emoji-id=\"{id}\">{fallback}</tg-emoji>")
    } else {
        "🎵".to_string()
    }
}

/// Return the raw custom emoji ID for Bot API 9.4+ `icon_custom_emoji_id` buttons.
pub fn emoji_id(key: &str) -> Option<&'static str> {
    PREMIUM_EMOJIS.get(key).map(|(id, _)| *id)
}

/// Normal (non-premium) fallback emoji for a registry key. Buttons use this
/// in their text: `icon_custom_emoji_id` renders blank when the bot owner's
/// Telegram Premium has expired, so button icons must never rely on it.
pub fn fallback_emoji(key: &str) -> &'static str {
    PREMIUM_EMOJIS.get(key).map(|(_, fb)| *fb).unwrap_or("🎵")
}

/// Escape HTML special characters for Telegram `ParseMode::Html`.
pub fn escape_html(input: &str) -> String {
    input
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// Convert ASCII letters to AoiMusic small-caps Unicode styling (e.g. `AoiMusic` -> `ᴀᴏɪᴍᴜsɪᴄ`).
pub fn to_small_caps(input: &str) -> String {
    input
        .chars()
        .map(|c| match c.to_ascii_lowercase() {
            'a' => 'ᴀ', 'b' => 'ʙ', 'c' => 'ᴄ', 'd' => 'ᴅ', 'e' => 'ᴇ',
            'f' => 'ꜰ', 'g' => 'ɢ', 'h' => 'ʜ', 'i' => 'ɪ', 'j' => 'ᴊ',
            'k' => 'ᴋ', 'l' => 'ʟ', 'm' => 'ᴍ', 'n' => 'ɴ', 'o' => 'ᴏ',
            'p' => 'ᴘ', 'q' => 'ǫ', 'r' => 'ʀ', 's' => 's', 't' => 'ᴛ',
            'u' => 'ᴜ', 'v' => 'ᴠ', 'w' => 'ᴡ', 'x' => 'x', 'y' => 'ʏ',
            'z' => 'ᴢ',
            _ => c,
        })
        .collect()
}

/// Format a standard Now-Playing HTML card matching AoiTgMusicBot's visual layout.
pub fn format_now_playing_card(
    title: &str,
    duration: &str,
    requested_by: &str,
    stream_type: &str,
    source_url: Option<&str>,
) -> String {
    format_now_playing_card_labels(
        title,
        duration,
        requested_by,
        stream_type,
        source_url,
        &[
            &to_small_caps("STARTED STREAMING"),
            &to_small_caps("TITLE"),
            &to_small_caps("DURATION"),
            &to_small_caps("REQUESTED BY"),
        ],
    )
}

/// Same card with caller-localized labels (header, title, duration,
/// requested-by) so the auto-advance card follows the chat language.
pub fn format_now_playing_card_labels(
    title: &str,
    duration: &str,
    requested_by: &str,
    stream_type: &str,
    source_url: Option<&str>,
    labels: &[&str; 4],
) -> String {
    let safe_title = escape_html(title);
    let safe_user = escape_html(requested_by);
    let title_link = match source_url {
        Some(u) if !u.is_empty() => format!("<a href=\"{}\">{}</a>", escape_html(u), safe_title),
        _ => safe_title,
    };
    format!(
        "{note} <b>{hdr}</b>\n\n▸ <b>{t_lbl}:</b> {title_link}\n▸ <b>{d_lbl}:</b> <code>{duration}</code> <i>({stream_type})</i>\n▸ <b>{r_lbl}:</b> {safe_user}",
        note = pe("DOUBLE_MUSIC_NOTES"),
        hdr = labels[0],
        t_lbl = labels[1].trim_end_matches(':').trim_end(),
        d_lbl = labels[2].trim_end_matches(':').trim_end(),
        r_lbl = labels[3].trim_end_matches(':').trim_end(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_all_150_premium_emojis() {
        assert_eq!(PREMIUM_EMOJIS.len(), 150);
        assert_eq!(emoji_id("PLAY"), Some("6066663132623807248"));
        assert!(pe("PAUSE").contains("6066418362437608659"));
    }

    #[test]
    fn small_caps_and_html_escape_work() {
        assert_eq!(to_small_caps("AoiMusic"), "ᴀᴏɪᴍᴜsɪᴄ");
        assert_eq!(escape_html("<script>&"), "&lt;script&gt;&amp;");
    }
}
