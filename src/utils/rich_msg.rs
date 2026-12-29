//! Telegram Bot API 10.5 rich message & styled custom-emoji inline button client.
//!
//! 1:1 port of `AoiMusic/utils/rich_msg.py`:
//! - Inline buttons with `style` (`"primary"` blue, `"success"` green, `"danger"` red).
//! - Button icons are normal emoji in the button text (registry fallback),
//!   never `icon_custom_emoji_id`: custom-emoji button icons render blank
//!   when the bot owner's Telegram Premium has expired.
//! - Direct Bot API `sendMessage`, `sendPhoto` (URL or local PNG), `editMessageText`,
//!   `editMessageCaption`, `editMessageReplyMarkup`, `deleteMessage`, `answerCallbackQuery`,
//!   and `getUserProfilePhotos`/`getFile` for caching the bot's own avatar.

use crate::utils::premium_emoji::{escape_html, fallback_emoji};
use anyhow::{anyhow, Result};
use dashmap::DashMap;
use once_cell::sync::Lazy;
use regex::Regex;
use reqwest::multipart;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::Path;
use std::sync::Arc;
use tracing::{debug, warn};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BtnStyle {
    Primary,
    Success,
    Danger,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RichBtn {
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub callback_data: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub style: Option<BtnStyle>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon_custom_emoji_id: Option<String>,
}

pub type RichKeyboard = Vec<Vec<RichBtn>>;

/// Telegram limits callback notifications to 200 characters.
fn callback_text(text: &str) -> String {
    if text.chars().count() <= 200 {
        return text.to_owned();
    }
    text.chars().take(199).chain(['…']).collect()
}

/// English label for an icon key, used when a button would otherwise be
/// icon-only. Keeps every button readable without premium emoji.
fn icon_label(key: &str) -> String {
    let label = match key {
        "PLAY" | "PLAY_CIRCLE" | "PLAY_OUTLINE" => "Play",
        "PAUSE" | "EQ_OFF" => "Pause",
        "STOP" | "STOP_CIRCLE" => "Stop",
        "REPEAT" | "LOOP" => "Replay",
        "NEXT_TRACK" | "SPEED" => "Skip",
        "PREVIOUS_TRACK" => "Back",
        "CLOSE" | "CROSS_BADGE" => "Close",
        "CHECK" | "CHECK_CIRCLE" | "CHECKMARK" | "VERIFIED" | "VERIFIED_BADGE" => "Done",
        "BACK_ARROW" | "LEFT_CHEVRON" | "REPLY_UNDO" => "Back",
        "FORWARD_ARROW" | "RIGHT_CHEVRON" | "FORWARD" | "FORWARD_REDO" => "Next",
        _ => "",
    };
    if !label.is_empty() {
        return label.to_string();
    }
    // Humanize any other registry key: "QUEUE_LIST" -> "Queue List".
    key.split('_')
        .filter(|w| !w.is_empty())
        .map(|w| {
            let lower = w.to_ascii_lowercase();
            let mut chars = lower.chars();
            match chars.next() {
                Some(first) => first.to_ascii_uppercase().to_string() + chars.as_str(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Button text with a normal-emoji icon prefix. Blank/invisible text gets
/// the icon's English label so the button is never blank.
fn btn_text(text: String, emoji_key: Option<&str>) -> String {
    let visible: String = text
        .chars()
        .filter(|c| !matches!(c, '\u{2060}' | '\u{200b}' | '\u{feff}'))
        .collect();
    let visible = visible.trim();
    match emoji_key {
        Some(key) => {
            let icon = fallback_emoji(key);
            if visible.is_empty() {
                format!("{icon} {}", icon_label(key))
            } else if visible.starts_with(icon) {
                visible.to_string()
            } else {
                format!("{icon} {visible}")
            }
        }
        None => {
            if visible.is_empty() {
                "🎵 Menu".to_string()
            } else {
                visible.to_string()
            }
        }
    }
}

/// Build a styled callback button with a normal-emoji icon in its text.
pub fn pbtn(
    text: impl Into<String>,
    callback_data: impl Into<String>,
    style: Option<BtnStyle>,
    emoji_key: Option<&str>,
) -> RichBtn {
    RichBtn {
        text: btn_text(text.into(), emoji_key),
        callback_data: Some(callback_data.into()),
        url: None,
        style,
        // Never set: custom-emoji icons render blank without owner Premium.
        icon_custom_emoji_id: None,
    }
}

/// Keep compact controls visible without requiring Telegram Premium.
pub fn pbtn_icon(
    callback_data: impl Into<String>,
    style: Option<BtnStyle>,
    emoji_key: &str,
) -> RichBtn {
    pbtn(fallback_emoji(emoji_key), callback_data, style, None)
}

/// Build a styled URL button with a normal-emoji icon in its text.
pub fn pbtn_url(
    text: impl Into<String>,
    url: impl Into<String>,
    style: Option<BtnStyle>,
    emoji_key: Option<&str>,
) -> RichBtn {
    RichBtn {
        text: btn_text(text.into(), emoji_key),
        callback_data: None,
        url: Some(url.into()),
        style,
        icon_custom_emoji_id: None,
    }
}

/// Build a styled user-profile button (`tg://user?id=<id>`).
pub fn pbtn_user(
    text: impl Into<String>,
    user_id: u64,
    style: Option<BtnStyle>,
    emoji_key: Option<&str>,
) -> RichBtn {
    pbtn_url(text, format!("tg://user?id={user_id}"), style, emoji_key)
}

/// Convert a `RichKeyboard` into a Telegram Bot API `reply_markup` JSON object.
pub fn keyboard_to_json(rows: &RichKeyboard) -> Value {
    json!({
        "inline_keyboard": rows
    })
}

/// Format a Python-style `{0}`, `{1}`, `{}` template string from `strings/langs/*.yml`.
pub fn format_lang(template: &str, args: &[&str]) -> String {
    // Substitute once. A user name or title containing "{1}" or "{}"
    // must not be processed again as part of the template.
    static SLOT: Lazy<Regex> = Lazy::new(|| Regex::new(r"\{([0-9]*)\}").unwrap());
    let mut sequential = args.iter();
    SLOT.replace_all(template, |caps: &regex::Captures<'_>| {
        let value = if caps[1].is_empty() {
            sequential.next()
        } else {
            caps[1].parse::<usize>().ok().and_then(|i| args.get(i))
        };
        value.copied().unwrap_or(&caps[0]).to_string()
    })
    .into_owned()
}

static RE_MD_LINK: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"\[([^\]]+)\]\((https?://[^)\s]+|tg://[^)\s]+)\)").unwrap());
static RE_MD_BOLD: Lazy<Regex> = Lazy::new(|| Regex::new(r"\*\*([^*]+)\*\*").unwrap());
static RE_MD_ITALIC: Lazy<Regex> = Lazy::new(|| Regex::new(r"__([^_]+)__").unwrap());
static RE_MD_CODE: Lazy<Regex> = Lazy::new(|| Regex::new(r"`([^`]+)`").unwrap());

/// Convert legacy Markdown (`**bold**`, `__italic__`, `` `code` ``, `[text](url)`)
/// used in `strings/langs/*.yml` into Telegram HTML while preserving existing HTML tags.
pub fn rich_md(input: &str) -> String {
    let s = RE_MD_LINK.replace_all(input, "<a href=\"$2\">$1</a>");
    let s = RE_MD_BOLD.replace_all(&s, "<b>$1</b>");
    let s = RE_MD_ITALIC.replace_all(&s, "<i>$1</i>");
    let s = RE_MD_CODE.replace_all(&s, "<code>$1</code>");
    s.into_owned()
}

/// Truncate HTML to `limit` chars without breaking tags or entities:
/// open tags are closed in reverse order and room is reserved for the
/// closing tags plus the ellipsis, so the result is always valid HTML
/// within the limit (Telegram caption limit is 1024).
pub fn truncate_html(html: &str, limit: usize) -> String {
    if html.chars().count() <= limit {
        return html.to_string();
    }
    if limit == 0 {
        return String::new();
    }
    // Tokenize into tags / entities / single chars.
    let chars: Vec<char> = html.chars().collect();
    let mut tokens: Vec<String> = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '<' {
            // Scan to '>' respecting quoted attribute values.
            let mut j = i + 1;
            let mut quote: Option<char> = None;
            while j < chars.len() {
                match quote {
                    Some(q) if chars[j] == q => quote = None,
                    Some(_) => {}
                    None if chars[j] == '"' || chars[j] == '\'' => quote = Some(chars[j]),
                    None if chars[j] == '>' => break,
                    None => {}
                }
                j += 1;
            }
            if j < chars.len() {
                tokens.push(chars[i..=j].iter().collect());
                i = j + 1;
                continue;
            }
            tokens.push(chars[i].to_string());
            i += 1;
        } else if chars[i] == '&' {
            // Entity: &name; / &#123; / &#x1F600; (bounded scan).
            let mut j = i + 1;
            while j < chars.len()
                && j - i <= 10
                && (chars[j].is_ascii_alphanumeric() || chars[j] == '#')
            {
                j += 1;
            }
            if j < chars.len() && chars[j] == ';' && j > i + 1 {
                tokens.push(chars[i..=j].iter().collect());
                i = j + 1;
            } else {
                tokens.push(chars[i].to_string());
                i += 1;
            }
        } else {
            tokens.push(chars[i].to_string());
            i += 1;
        }
    }

    fn tag_name(tok: &str) -> Option<(bool, String, bool)> {
        // (is_closing, lowercase name, self_closing)
        let inner = tok.strip_prefix('<')?.strip_suffix('>')?;
        let inner = inner.trim();
        if inner.starts_with('!') || inner.starts_with('?') {
            return None;
        }
        let (closing, rest) = match inner.strip_prefix('/') {
            Some(r) => (true, r.trim_start()),
            None => (false, inner),
        };
        let name: String = rest
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '-')
            .collect::<String>()
            .to_ascii_lowercase();
        if name.is_empty() {
            return None;
        }
        Some((closing, name, inner.ends_with('/')))
    }
    const VOID_TAGS: &[&str] = &["br", "hr", "img", "input", "meta", "link"];

    let mut out = String::new();
    let mut out_len = 0usize;
    let mut stack: Vec<String> = Vec::new();
    let closing_len =
        |stack: &[String]| -> usize { stack.iter().map(|n| n.chars().count() + 3).sum() };
    for tok in &tokens {
        let tok_len = tok.chars().count();
        match tag_name(tok) {
            Some((true, name, _)) => {
                // Closing tag: only keep if it closes something open.
                if let Some(pos) = stack.iter().rposition(|n| n == &name) {
                    // Reserve: ellipsis + closers for tags below this one.
                    let reserve = 1 + closing_len(&stack[..pos]);
                    if out_len + tok_len + reserve > limit {
                        break;
                    }
                    out.push_str(tok);
                    out_len += tok_len;
                    stack.truncate(pos);
                }
                // Unmatched closer: drop it (would be invalid HTML).
            }
            Some((false, name, self_closing)) => {
                let opens = !self_closing && !VOID_TAGS.contains(&name.as_str());
                let reserve =
                    1 + closing_len(&stack) + if opens { name.chars().count() + 3 } else { 0 };
                if out_len + tok_len + reserve > limit {
                    break;
                }
                out.push_str(tok);
                out_len += tok_len;
                if opens {
                    stack.push(name);
                }
            }
            None => {
                let reserve = 1 + closing_len(&stack);
                if out_len + tok_len + reserve > limit {
                    break;
                }
                out.push_str(tok);
                out_len += tok_len;
            }
        }
    }
    out.push('…');
    for name in stack.iter().rev() {
        out.push_str(&format!("</{name}>"));
    }
    out
}

/// Host part of a URL for logging (never logs path/query, which may
/// carry signed tokens).
fn url_host(url: &str) -> &str {
    let rest = url.split("://").nth(1).unwrap_or(url);
    rest.split(['/', '?', '#']).next().unwrap_or("")
}

/// Build a compact native table. Cells and headings are always plain data.
pub fn rich_table<const N: usize>(
    headers: [&str; N],
    rows: impl IntoIterator<Item = [String; N]>,
) -> String {
    let mut html = String::from("<table bordered striped compact><tr>");
    for header in headers {
        html.push_str(&format!(
            "<th>{}</th>",
            escape_html(header.trim_end_matches([' ', ':']))
        ));
    }
    html.push_str("</tr>");
    for row in rows {
        html.push_str("<tr>");
        for cell in row {
            html.push_str(&format!("<td>{}</td>", escape_html(&cell)));
        }
        html.push_str("</tr>");
    }
    html.push_str("</table>");
    html
}

/// Convert the bot's existing localized HTML captions into native blocks.
/// Never split arbitrary formatted content across tags.
pub fn rich_section(caption: &str) -> String {
    let body = caption.trim();
    let body = body
        .strip_prefix("<blockquote>")
        .and_then(|s| s.strip_suffix("</blockquote>"))
        .unwrap_or(body);
    let Some((title, rest)) = body.split_once("\n\n") else {
        return format!("<aside>{}</aside>", body.replace('\n', "<br>"));
    };
    if title.contains('\n') || title.contains("<blockquote") || title.contains("<pre>") {
        return body.replace('\n', "<br>");
    }
    let heading = format!("<h2>{title}</h2>");
    // Stats/health panels use one labeled value per line in all locales.
    if let Some(metrics) = rest
        .strip_prefix("<blockquote>")
        .and_then(|s| s.strip_suffix("</blockquote>"))
    {
        let rows: Option<String> = metrics
            .lines()
            .map(|line| {
                let (key, value) = line.split_once("</b> ")?;
                if !key.contains("<b>") || !value.starts_with("<code>") {
                    return None;
                }
                Some(format!("<tr><td>{key}</b></td><td>{value}</td></tr>"))
            })
            .collect();
        if let Some(rows) = rows {
            return format!("{heading}<table bordered striped compact>{rows}</table>");
        }
    }
    let content = rest.replace('\n', "<br>");
    if content.contains("<blockquote") || content.contains("<pre>") {
        format!("{heading}{content}")
    } else {
        format!("{heading}<p>{content}</p>")
    }
}

#[derive(Debug, thiserror::Error)]
#[error("Telegram API {method} failed: {description}")]
struct ApiFailure {
    method: String,
    code: i64,
    retry_after: Option<u64>,
    description: String,
}

pub(crate) fn rich_rejected(err: &anyhow::Error) -> bool {
    // Retry only explicit rejections. Retrying timeouts can double-post.
    err.downcast_ref::<ApiFailure>()
        .is_some_and(|e| matches!(e.code, 400 | 404))
}

fn reply_parameters(message_id: i32) -> Value {
    json!({"message_id": message_id, "allow_sending_without_reply": true})
}

#[derive(Clone)]
pub struct TgRichClient {
    http: reqwest::Client,
    api_base: String,
    file_base: String,
    msg_is_photo: Arc<DashMap<(i64, i32), bool>>,
    /// photo URL -> Telegram file_id, so repeat sends skip the host.
    photo_file_ids: Arc<DashMap<String, String>>,
}

impl TgRichClient {
    pub fn new(bot_token: String) -> Self {
        let http = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(20))
            .build()
            .expect("build reqwest client");
        let api_base = format!("https://api.telegram.org/bot{bot_token}");
        let file_base = format!("https://api.telegram.org/file/bot{bot_token}");
        Self {
            http,
            api_base,
            file_base,
            msg_is_photo: Arc::new(DashMap::new()),
            photo_file_ids: Arc::new(DashMap::new()),
        }
    }

    #[cfg(test)]
    pub(crate) fn mock(server: &wiremock::MockServer) -> Self {
        let mut tg = Self::new("test".into());
        tg.api_base = server.uri();
        tg
    }

    fn track_photo(&self, chat_id: i64, message_id: i32, is_photo: bool) {
        if self.msg_is_photo.len() > 4096 {
            self.msg_is_photo.clear();
        }
        self.msg_is_photo.insert((chat_id, message_id), is_photo);
    }

    pub fn mark_is_photo(&self, chat_id: i64, message_id: i32, is_photo: bool) {
        self.track_photo(chat_id, message_id, is_photo);
    }

    async fn post_json(&self, method: &str, payload: &Value) -> Result<Value> {
        let url = format!("{}/{method}", self.api_base);
        let resp = self
            .http
            .post(&url)
            .json(payload)
            .send()
            .await
            .map_err(|e| anyhow!("telegram request failed: {}", e.without_url()))?;
        let status = resp.status().as_u16();
        let val: Value = resp
            .json()
            .await
            .map_err(|e| anyhow!("telegram response parse failed: {}", e.without_url()))?;
        if val.get("ok").and_then(Value::as_bool) == Some(true) {
            Ok(val.get("result").cloned().unwrap_or(Value::Null))
        } else {
            let desc = val
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("unknown telegram api error");
            Err(ApiFailure {
                method: method.to_owned(),
                code: val["error_code"].as_i64().unwrap_or(i64::from(status)),
                retry_after: val["parameters"]["retry_after"].as_u64(),
                description: desc.to_owned(),
            }
            .into())
        }
    }

    /// Bot API 10.5 returns BotFullInfo. The primary username is optional,
    /// and commands can be addressed to any of the bot's active usernames.
    pub async fn bot_info(&self) -> Result<crate::core::BotInfo> {
        #[derive(Deserialize)]
        struct BotFullInfo {
            id: u64,
            first_name: String,
            username: Option<String>,
            #[serde(default)]
            active_usernames: Vec<String>,
        }
        let info: BotFullInfo = serde_json::from_value(self.post_json("getMe", &json!({})).await?)?;
        let username = info
            .username
            .filter(|name| !name.is_empty())
            .or_else(|| info.active_usernames.first().cloned())
            .ok_or_else(|| anyhow!("getMe returned no active bot username for deep links"))?;
        Ok(crate::core::BotInfo {
            id: info.id,
            username,
            active_usernames: info.active_usernames,
            name: info.first_name,
        })
    }

    /// Playback authorization depends on the real message chat. Preserve
    /// privacy, inline mode, and every other unrelated BotFather setting.
    pub async fn configure_callbacks(&self) -> Result<()> {
        self.post_json("setMySettings", &json!({"callback_query_mode": "default"}))
            .await?;
        Ok(())
    }

    pub async fn send_log(&self, chat_id: i64, thread: Option<i32>, html: &str) -> Result<()> {
        if chat_id == 0 {
            return Err(anyhow!("LOGGER_ID = 0"));
        }
        let mut payload = json!({
            "chat_id": chat_id, "text": html, "parse_mode": "HTML",
            "disable_notification": true, "link_preview_options": {"is_disabled": true}
        });
        if let Some(id) = thread {
            payload["message_thread_id"] = json!(id);
        }
        self.post_json("sendMessage", &payload).await?;
        Ok(())
    }

    pub async fn send_rich_message(
        &self,
        chat_id: i64,
        html: &str,
        kb: Option<&RichKeyboard>,
        reply: Option<i32>,
    ) -> Result<i32> {
        let mut payload = json!({"chat_id": chat_id, "rich_message": {"html": html}});
        if let Some(kb) = kb {
            payload["reply_markup"] = keyboard_to_json(kb);
        }
        if let Some(id) = reply {
            payload["reply_parameters"] = reply_parameters(id);
        }
        let result = self.post_json("sendRichMessage", &payload).await?;
        result["message_id"]
            .as_i64()
            .and_then(|id| i32::try_from(id).ok())
            .ok_or_else(|| anyhow!("sendRichMessage returned no message id"))
    }

    pub async fn send_card(
        &self,
        chat_id: i64,
        html: &str,
        fallback: &str,
        kb: Option<&RichKeyboard>,
        reply: Option<i32>,
    ) -> Result<i32> {
        match self.send_rich_message(chat_id, html, kb, reply).await {
            Err(e) if rich_rejected(&e) => {
                debug!("Using text fallback in {chat_id}: {e}");
                self.send_message(chat_id, fallback, kb, reply, true).await
            }
            result => result,
        }
    }

    pub async fn edit_rich_panel(
        &self,
        chat_id: i64,
        message_id: i32,
        html: &str,
        kb: Option<&RichKeyboard>,
    ) -> Result<()> {
        let mut payload = json!({
            "chat_id": chat_id, "message_id": message_id, "rich_message": { "html": html }
        });
        if let Some(kb) = kb {
            payload["reply_markup"] = keyboard_to_json(kb);
        }
        match self.post_json("editMessageText", &payload).await {
            Ok(_) => Ok(()),
            Err(e) if e.to_string().contains("message is not modified") => Ok(()),
            Err(e) => Err(e),
        }
    }

    pub async fn edit_card(
        &self,
        chat_id: i64,
        message_id: i32,
        html: &str,
        fallback: &str,
        kb: Option<&RichKeyboard>,
    ) -> Result<()> {
        if !self
            .msg_is_photo
            .get(&(chat_id, message_id))
            .is_some_and(|v| *v)
        {
            match self.edit_rich_panel(chat_id, message_id, html, kb).await {
                Err(e) if rich_rejected(&e) => debug!("Using text edit in {chat_id}: {e}"),
                result => return result,
            }
        }
        self.edit_message(chat_id, message_id, fallback, kb, None)
            .await
    }

    /// A progress reply or terminal fallback. Only retry a confirmed rejection,
    /// never a transport timeout that could already have posted the message.
    pub(crate) async fn command_reply(&self, chat: i64, reply: i32, html: &str) -> Option<i32> {
        let send = || self.send_message(chat, html, None, Some(reply), true);
        let result = match send().await {
            Ok(id) => return Some(id),
            Err(e) => {
                let api = e.downcast_ref::<ApiFailure>();
                match api.map(|a| (a.code, a.retry_after)) {
                    Some((429, Some(seconds @ 0..=5))) => {
                        tokio::time::sleep(std::time::Duration::from_secs(seconds)).await;
                        send().await
                    }
                    Some((400, _)) => {
                        // A bad entity or unsupported custom emoji should not
                        // hide the outcome. Keep the original reply target.
                        static TAG: Lazy<Regex> = Lazy::new(|| Regex::new(r"<[^>]+>").unwrap());
                        let plain = TAG
                            .replace_all(html, "")
                            .replace("&lt;", "<")
                            .replace("&gt;", ">")
                            .replace("&quot;", "\"")
                            .replace("&amp;", "&");
                        let text = escape_html(&plain);
                        self.send_message(chat, &text, None, Some(reply), true)
                            .await
                    }
                    _ => Err(e),
                }
            }
        };
        match result {
            Ok(id) => Some(id),
            Err(e) => {
                warn!("Failed to deliver command reply chat={chat} message={reply}: {e}");
                None
            }
        }
    }

    pub async fn send_message(
        &self,
        chat_id: i64,
        html: &str,
        keyboard: Option<&RichKeyboard>,
        reply_to_message_id: Option<i32>,
        disable_web_page_preview: bool,
    ) -> Result<i32> {
        let mut payload = json!({
            "chat_id": chat_id,
            "text": truncate_html(html, 4096),
            "parse_mode": "HTML",
            "link_preview_options": {"is_disabled": disable_web_page_preview},
        });
        if let Some(kb) = keyboard {
            payload["reply_markup"] = keyboard_to_json(kb);
        }
        if let Some(reply_id) = reply_to_message_id {
            payload["reply_parameters"] = reply_parameters(reply_id);
        }
        let res = self.post_json("sendMessage", &payload).await?;
        let msg_id = res.get("message_id").and_then(Value::as_i64).unwrap_or(0) as i32;
        if msg_id > 0 {
            self.track_photo(chat_id, msg_id, false);
        }
        Ok(msg_id)
    }

    /// sendPhoto with `photo` = URL or file_id. Returns (message_id, file_id).
    async fn send_photo_value(
        &self,
        chat_id: i64,
        photo: &str,
        caption_html: &str,
        keyboard: Option<&RichKeyboard>,
        reply_to_message_id: Option<i32>,
    ) -> Result<(i32, Option<String>)> {
        let mut payload = json!({
            "chat_id": chat_id,
            "photo": photo,
            "caption": truncate_html(caption_html, 1024),
            "parse_mode": "HTML",
        });
        if let Some(kb) = keyboard {
            payload["reply_markup"] = keyboard_to_json(kb);
        }
        if let Some(reply_id) = reply_to_message_id {
            payload["reply_parameters"] = reply_parameters(reply_id);
        }
        let res = self.post_json("sendPhoto", &payload).await?;
        Ok(self.photo_result(chat_id, &res))
    }

    fn photo_result(&self, chat_id: i64, res: &Value) -> (i32, Option<String>) {
        let msg_id = res.get("message_id").and_then(Value::as_i64).unwrap_or(0) as i32;
        if msg_id > 0 {
            self.track_photo(chat_id, msg_id, true);
        }
        let file_id = res
            .get("photo")
            .and_then(Value::as_array)
            .and_then(|sizes| sizes.last())
            .and_then(|p| p.get("file_id"))
            .and_then(Value::as_str)
            .map(str::to_string);
        (msg_id, file_id)
    }

    pub async fn send_photo_url(
        &self,
        chat_id: i64,
        photo_url: &str,
        caption_html: &str,
        keyboard: Option<&RichKeyboard>,
        reply_to_message_id: Option<i32>,
    ) -> Result<i32> {
        Ok(self
            .send_photo_value(
                chat_id,
                photo_url,
                caption_html,
                keyboard,
                reply_to_message_id,
            )
            .await?
            .0)
    }

    /// Send a photo by URL with a file_id cache and full retry chain:
    /// cached file_id -> URL (Telegram fetches) -> download + multipart
    /// upload. Every failure is warn!-logged (host only, no query/token).
    /// Caller falls back to a text message on Err.
    pub async fn send_photo_cached(
        &self,
        chat_id: i64,
        photo_url: &str,
        caption_html: &str,
        keyboard: Option<&RichKeyboard>,
        reply_to_message_id: Option<i32>,
    ) -> Result<i32> {
        let host = url_host(photo_url).to_string();
        if photo_url.trim().is_empty() {
            return Err(anyhow!("send_photo_cached: empty photo URL"));
        }
        // 1) Cached file_id (host-independent).
        if let Some(fid) = self.photo_file_ids.get(photo_url).map(|v| v.clone()) {
            match self
                .send_photo_value(chat_id, &fid, caption_html, keyboard, reply_to_message_id)
                .await
            {
                Ok((msg_id, _)) => return Ok(msg_id),
                Err(e) => {
                    warn!("send_photo_cached: cached file_id failed (host={host}): {e}");
                    self.photo_file_ids.remove(photo_url);
                }
            }
        }
        // 2) URL — Telegram fetches it; cache the returned file_id.
        let url_err = match self
            .send_photo_value(
                chat_id,
                photo_url,
                caption_html,
                keyboard,
                reply_to_message_id,
            )
            .await
        {
            Ok((msg_id, file_id)) => {
                if let Some(fid) = file_id {
                    self.photo_file_ids.insert(photo_url.to_string(), fid);
                }
                return Ok(msg_id);
            }
            Err(e) => {
                warn!("send_photo_cached: URL send failed (host={host}): {e}");
                e
            }
        };
        // 3) Download ourselves and upload multipart (host may block
        //    Telegram's fetcher but allow us, or vice versa).
        match self.download_photo(photo_url).await {
            Ok((bytes, filename, mime)) => {
                match self
                    .send_photo_bytes(
                        chat_id,
                        bytes,
                        &filename,
                        &mime,
                        caption_html,
                        keyboard,
                        reply_to_message_id,
                    )
                    .await
                {
                    Ok((msg_id, file_id)) => {
                        if let Some(fid) = file_id {
                            self.photo_file_ids.insert(photo_url.to_string(), fid);
                        }
                        Ok(msg_id)
                    }
                    Err(e) => {
                        warn!("send_photo_cached: multipart upload failed (host={host}): {e}");
                        Err(e)
                    }
                }
            }
            Err(e) => {
                warn!("send_photo_cached: photo download failed (host={host}): {e}");
                Err(url_err)
            }
        }
    }

    async fn download_photo(&self, photo_url: &str) -> Result<(Vec<u8>, String, String)> {
        let resp = self
            .http
            .get(photo_url)
            .send()
            .await
            .map_err(|e| anyhow!("photo download failed: {}", e.without_url()))?;
        if !resp.status().is_success() {
            return Err(anyhow!("photo download HTTP {}", resp.status().as_u16()));
        }
        let mime = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        let bytes = resp
            .bytes()
            .await
            .map_err(|e| anyhow!("photo download failed: {}", e.without_url()))?;
        if bytes.len() < 256 {
            return Err(anyhow!("photo download too small ({} bytes)", bytes.len()));
        }
        if bytes.len() > 10 * 1024 * 1024 {
            return Err(anyhow!("photo download too large ({} bytes)", bytes.len()));
        }
        let (ext, mime) = match mime.as_str() {
            "image/png" => ("png", "image/png"),
            "image/webp" => ("webp", "image/webp"),
            "image/gif" => ("gif", "image/gif"),
            _ => ("jpg", "image/jpeg"),
        };
        Ok((bytes.to_vec(), format!("photo.{ext}"), mime.to_string()))
    }

    #[allow(clippy::too_many_arguments)]
    async fn send_photo_bytes(
        &self,
        chat_id: i64,
        bytes: Vec<u8>,
        filename: &str,
        mime: &str,
        caption_html: &str,
        keyboard: Option<&RichKeyboard>,
        reply_to_message_id: Option<i32>,
    ) -> Result<(i32, Option<String>)> {
        let part = multipart::Part::bytes(bytes)
            .file_name(filename.to_string())
            .mime_str(mime)?;
        let mut form = multipart::Form::new()
            .text("chat_id", chat_id.to_string())
            .text("caption", truncate_html(caption_html, 1024))
            .text("parse_mode", "HTML")
            .part("photo", part);
        if let Some(kb) = keyboard {
            form = form.text("reply_markup", keyboard_to_json(kb).to_string());
        }
        if let Some(reply_id) = reply_to_message_id {
            form = form.text("reply_parameters", reply_parameters(reply_id).to_string());
        }
        let url = format!("{}/sendPhoto", self.api_base);
        let resp = self
            .http
            .post(&url)
            .multipart(form)
            .send()
            .await
            .map_err(|e| anyhow!("telegram request failed: {}", e.without_url()))?;
        let val: Value = resp
            .json()
            .await
            .map_err(|e| anyhow!("telegram response parse failed: {}", e.without_url()))?;
        if val.get("ok").and_then(Value::as_bool) == Some(true) {
            let res = val.get("result").cloned().unwrap_or(Value::Null);
            Ok(self.photo_result(chat_id, &res))
        } else {
            let desc = val
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("sendPhoto multipart failed");
            Err(anyhow!("Telegram API sendPhoto failed: {desc}"))
        }
    }

    pub async fn send_photo_file(
        &self,
        chat_id: i64,
        file_path: &Path,
        caption_html: &str,
        keyboard: Option<&RichKeyboard>,
        reply_to_message_id: Option<i32>,
    ) -> Result<i32> {
        let bytes = tokio::fs::read(file_path).await?;
        let filename = file_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("card.png")
            .to_string();
        Ok(self
            .send_photo_bytes(
                chat_id,
                bytes,
                &filename,
                "image/png",
                caption_html,
                keyboard,
                reply_to_message_id,
            )
            .await?
            .0)
    }

    /// Edit either a photo caption or a text message, automatically falling back
    /// to the alternate endpoint if the message type wasn't tracked yet.
    pub async fn edit_message(
        &self,
        chat_id: i64,
        message_id: i32,
        html: &str,
        keyboard: Option<&RichKeyboard>,
        hint_is_photo: Option<bool>,
    ) -> Result<()> {
        let is_photo = hint_is_photo
            .or_else(|| self.msg_is_photo.get(&(chat_id, message_id)).map(|v| *v))
            .unwrap_or(false);

        let attempt = |photo_mode: bool| {
            let mut payload = if photo_mode {
                json!({
                    "chat_id": chat_id,
                    "message_id": message_id,
                    "caption": truncate_html(html, 1024),
                    "parse_mode": "HTML",
                })
            } else {
                json!({
                    "chat_id": chat_id,
                    "message_id": message_id,
                    "text": truncate_html(html, 4096),
                    "parse_mode": "HTML",
                    "link_preview_options": {"is_disabled": true},
                })
            };
            if let Some(kb) = keyboard {
                payload["reply_markup"] = keyboard_to_json(kb);
            }
            payload
        };

        let primary_method = if is_photo {
            "editMessageCaption"
        } else {
            "editMessageText"
        };
        let res = self.post_json(primary_method, &attempt(is_photo)).await;
        match res {
            Ok(_) => Ok(()),
            Err(e) => {
                let msg = e.to_string();
                if msg.contains("message is not modified") {
                    return Ok(());
                }
                // Try the alternate endpoint once (e.g. photo message edited after restart)
                if msg.contains("there is no text in the message to edit")
                    || msg.contains("there is no caption")
                    || msg.contains("message can't be edited")
                {
                    let alt_photo = !is_photo;
                    let alt_method = if alt_photo {
                        "editMessageCaption"
                    } else {
                        "editMessageText"
                    };
                    match self.post_json(alt_method, &attempt(alt_photo)).await {
                        Ok(_) => {
                            self.track_photo(chat_id, message_id, alt_photo);
                            Ok(())
                        }
                        Err(e2) if e2.to_string().contains("message is not modified") => Ok(()),
                        Err(e2) => {
                            warn!("edit_message alt {alt_method} failed chat={chat_id} msg={message_id}: {e2}");
                            Err(e2)
                        }
                    }
                } else {
                    warn!(
                        "edit_message {primary_method} failed chat={chat_id} msg={message_id}: {e}"
                    );
                    Err(e)
                }
            }
        }
    }

    pub async fn edit_reply_markup(
        &self,
        chat_id: i64,
        message_id: i32,
        keyboard: &RichKeyboard,
    ) -> Result<()> {
        let payload = json!({
            "chat_id": chat_id,
            "message_id": message_id,
            "reply_markup": keyboard_to_json(keyboard),
        });
        match self.post_json("editMessageReplyMarkup", &payload).await {
            Ok(_) => Ok(()),
            Err(e) if e.to_string().contains("message is not modified") => Ok(()),
            Err(e) => Err(e),
        }
    }

    pub async fn delete_message(&self, chat_id: i64, message_id: i32) -> Result<()> {
        let payload = json!({
            "chat_id": chat_id,
            "message_id": message_id,
        });
        self.msg_is_photo.remove(&(chat_id, message_id));
        self.post_json("deleteMessage", &payload).await.map(|_| ())
    }

    pub async fn answer_callback(
        &self,
        callback_query_id: &str,
        text: Option<&str>,
        show_alert: bool,
    ) -> Result<()> {
        let mut payload = json!({
            "callback_query_id": callback_query_id,
            "show_alert": show_alert,
        });
        if let Some(t) = text {
            payload["text"] = json!(callback_text(t));
        }
        self.post_json("answerCallbackQuery", &payload).await?;
        Ok(())
    }

    /// Download and cache the bot's own profile photo to `cache_path` (matches Python `get_bot_avatar_path`).
    pub async fn fetch_bot_avatar(&self, bot_id: u64, cache_path: &Path) -> Result<bool> {
        if cache_path.exists() {
            if let Ok(meta) = tokio::fs::metadata(cache_path).await {
                if meta.len() > 256 {
                    return Ok(true);
                }
            }
        }
        let payload = json!({
            "user_id": bot_id,
            "limit": 1,
        });
        let res = self.post_json("getUserProfilePhotos", &payload).await?;
        let file_id = res
            .pointer("/photos/0")
            .and_then(Value::as_array)
            .and_then(|sizes| sizes.last())
            .and_then(|s| s.get("file_id"))
            .and_then(Value::as_str);
        let Some(fid) = file_id else {
            return Ok(false);
        };
        let file_res = self
            .post_json("getFile", &json!({ "file_id": fid }))
            .await?;
        let Some(file_path) = file_res.get("file_path").and_then(Value::as_str) else {
            return Ok(false);
        };
        let dl_url = format!("{}/{file_path}", self.file_base);
        let bytes = self
            .http
            .get(&dl_url)
            .send()
            .await
            .map_err(|e| anyhow!("avatar download failed: {}", e.without_url()))?
            .bytes()
            .await
            .map_err(|e| anyhow!("avatar download failed: {}", e.without_url()))?;
        if bytes.len() < 256 {
            return Ok(false);
        }
        if let Some(parent) = cache_path.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        tokio::fs::write(cache_path, &bytes).await?;
        debug!("Cached bot avatar at {}", cache_path.display());
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use wiremock::{
        matchers::{body_partial_json, method, path},
        Mock, MockServer, ResponseTemplate,
    };

    #[test]
    fn user_input_cannot_change_table_structure_or_template_slots() {
        let html = rich_table(["A", "B"], [["<td>&".to_owned(), "रवि".to_owned()]]);
        assert!(html.contains("<table bordered striped compact>"));
        assert!(html.contains("<td>&lt;td&gt;&amp;</td><td>रवि</td>"));
        assert_eq!(
            format_lang("{0} · {1}", &["{1} {}", "name"]),
            "{1} {} · name"
        );
    }

    #[test]
    fn health_panel_has_one_row_per_metric_in_every_language() {
        let i18n = crate::utils::i18n::I18n::load("strings").unwrap();
        assert_eq!(i18n.langs.len(), 7);
        for lang in i18n.available_languages() {
            let text = format_lang(&i18n.get(&lang, "ping_status_panel"), &["x"; 11]);
            let html = rich_section(&text);
            assert_eq!(html.matches("<tr>").count(), 5, "{lang}: {html}");
            assert!(!html.contains('{'));
        }
    }

    #[tokio::test]
    async fn bot_full_info_supports_secondary_usernames_and_chat_callbacks() {
        let server = MockServer::start().await;
        let tg = TgRichClient::mock(&server);
        Mock::given(path("/getMe"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({"ok":true, "result":{
                    "id":73, "first_name":"Aoi", "is_bot":true,
                    "active_usernames":["PlayerBot","MusicAgent"], "has_topic_sidebar":true
                }})),
            )
            .expect(1)
            .mount(&server)
            .await;
        let info = tg.bot_info().await.unwrap();
        assert!(info.matches_username("playerbot"));
        assert!(info.matches_username("MUSICagent"));
        assert!(!info.matches_username("OtherBot"));
        Mock::given(path("/setMySettings"))
            .and(wiremock::matchers::body_json(
                json!({"callback_query_mode":"default"}),
            ))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({"ok":true,"result":true})),
            )
            .expect(1)
            .mount(&server)
            .await;
        tg.configure_callbacks().await.unwrap();
    }

    #[tokio::test]
    async fn rich_roundtrip_keeps_reply_and_controls() {
        let server = MockServer::start().await;
        let tg = TgRichClient::mock(&server);
        let rows = vec![vec![pbtn("Back", "queue_back_timer g", None, None)]];
        let body = "<h2>Queue</h2>";
        for endpoint in ["sendRichMessage", "editMessageText"] {
            Mock::given(method("POST"))
                .and(path(format!("/{endpoint}")))
                .and(body_partial_json(json!({
                    "chat_id": -123, "rich_message": {"html": body},
                    "reply_markup": keyboard_to_json(&rows)
                })))
                .respond_with(
                    ResponseTemplate::new(200)
                        .set_body_json(json!({"ok":true,"result":{"message_id":9}})),
                )
                .expect(1)
                .mount(&server)
                .await;
        }
        let mid = tg
            .send_card(-123, body, "Queue", Some(&rows), Some(7))
            .await
            .unwrap();
        tg.edit_card(-123, mid, body, "Queue", Some(&rows))
            .await
            .unwrap();
        let requests = server.received_requests().await.unwrap();
        assert_eq!(requests.len(), 2);
        assert_eq!(
            requests[0].body_json::<Value>().unwrap()["reply_parameters"],
            reply_parameters(7)
        );
        assert_eq!(requests[1].body_json::<Value>().unwrap()["message_id"], 9);
    }

    #[tokio::test]
    async fn only_explicit_rich_rejections_fall_back_to_text() {
        for status in [400, 404, 429, 500] {
            let server = MockServer::start().await;
            let tg = TgRichClient::mock(&server);
            Mock::given(path("/sendRichMessage"))
                .respond_with(ResponseTemplate::new(status).set_body_json(json!({
                    "ok":false, "error_code":status, "description":"rejected"
                })))
                .expect(1)
                .mount(&server)
                .await;
            let fallback = matches!(status, 400 | 404);
            Mock::given(path("/sendMessage"))
                .and(body_partial_json(json!({
                    "text":"Queue", "reply_parameters":reply_parameters(7),
                    "link_preview_options":{"is_disabled":true}
                })))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                    "ok":true,"result":{"message_id":9}
                })))
                .expect(u64::from(fallback))
                .mount(&server)
                .await;
            let result = tg
                .send_card(-123, "<h2>Queue</h2>", "Queue", None, Some(7))
                .await;
            assert_eq!(result.is_ok(), fallback);
        }
    }

    #[tokio::test]
    async fn logs_use_the_configured_group_and_optional_topic_and_report_failures() {
        let server = MockServer::start().await;
        let tg = TgRichClient::mock(&server);
        assert!(tg.send_log(0, None, "probe").await.is_err());
        Mock::given(path("/sendMessage"))
            .and(body_partial_json(json!({
                "chat_id":-100123, "message_thread_id":33, "disable_notification":true,
                "text":"probe", "parse_mode":"HTML"
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"ok":true,"result":{}})))
            .expect(1)
            .mount(&server)
            .await;
        tg.send_log(-100123, Some(33), "probe").await.unwrap();
        Mock::given(path("/sendMessage"))
            .and(body_partial_json(json!({"chat_id":-100456})))
            .respond_with(ResponseTemplate::new(403).set_body_json(json!({
                "ok":false,"description":"Forbidden: bot was kicked"
            })))
            .expect(1)
            .mount(&server)
            .await;
        let error = tg.send_log(-100456, None, "probe").await.unwrap_err();
        assert!(error.to_string().contains("bot was kicked"));
        let requests = server.received_requests().await.unwrap();
        assert_eq!(requests.len(), 2);
        assert!(requests[1]
            .body_json::<Value>()
            .unwrap()
            .get("message_thread_id")
            .is_none());
    }

    #[test]
    fn callback_notifications_fit_long_song_titles() {
        assert_eq!(callback_text("🎵 Track"), "🎵 Track");
        assert_eq!(
            callback_text(&"🎵".repeat(201)),
            format!("{}…", "🎵".repeat(199))
        );
    }

    #[test]
    fn buttons_use_normal_emoji_and_labels_never_blank() {
        let kb: RichKeyboard = vec![
            vec![pbtn_icon(
                "ADMIN Pp|-1001",
                Some(BtnStyle::Primary),
                "PAUSE",
            )],
            vec![pbtn(
                "ᴄʟᴏsᴇ",
                "close",
                Some(BtnStyle::Danger),
                Some("CLOSE"),
            )],
            vec![pbtn("", "noop", None, None)],
        ];
        let v = keyboard_to_json(&kb);
        let row0 = &v["inline_keyboard"][0][0];
        assert_eq!(row0["text"], "⏸️");
        assert_eq!(row0["style"], "primary");
        // Custom-emoji icons render blank without owner Premium: never sent.
        assert!(row0.get("icon_custom_emoji_id").is_none());
        let row1 = &v["inline_keyboard"][1][0];
        assert_eq!(row1["text"], "❌ ᴄʟᴏsᴇ");
        assert_eq!(row1["style"], "danger");
        assert!(row1.get("icon_custom_emoji_id").is_none());
        assert_eq!(v["inline_keyboard"][2][0]["text"], "🎵 Menu");
    }

    #[test]
    fn truncate_html_closes_tags_and_keeps_entities() {
        let html = format!(
            "<blockquote><b>{}</b> &amp; more</blockquote>",
            "x".repeat(2000)
        );
        let out = truncate_html(&html, 1024);
        assert!(out.chars().count() <= 1024, "len {}", out.chars().count());
        assert!(out.ends_with("</b></blockquote>"), "{out}");
        // Entity at the cut boundary is never split.
        let html2 = format!("{}&amp;tail", "y".repeat(1020));
        let out2 = truncate_html(&html2, 1024);
        assert!(out2.chars().count() <= 1024);
        assert!(!out2.contains("&am…") && !out2.contains("&…"), "{out2}");
        // Short input untouched; tg-emoji tags close too.
        assert_eq!(truncate_html("<b>hi</b>", 1024), "<b>hi</b>");
        let html3 = format!(
            "<tg-emoji emoji-id=\"123\">🎵</tg-emoji>{}",
            "z".repeat(2000)
        );
        let out3 = truncate_html(&html3, 100);
        assert!(out3.chars().count() <= 100);
        assert!(
            out3.contains("</tg-emoji>") || !out3.contains("<tg-emoji"),
            "{out3}"
        );
    }

    #[test]
    fn formats_lang_and_rich_markdown() {
        assert_eq!(
            format_lang("Hello {0}, welcome to {1}!", &["Ram", "Aoi"]),
            "Hello Ram, welcome to Aoi!"
        );
        assert_eq!(
            rich_md("**Bold** __Italic__ `code` [Link](https://t.me/aoi)"),
            "<b>Bold</b> <i>Italic</i> <code>code</code> <a href=\"https://t.me/aoi\">Link</a>"
        );
    }
}
