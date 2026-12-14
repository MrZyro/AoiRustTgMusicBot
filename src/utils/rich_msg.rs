//! Telegram Bot API 9.4+ rich message & styled custom-emoji inline button client.
//!
//! 1:1 port of `AoiMusic/utils/rich_msg.py`:
//! - Inline buttons with `style` (`"primary"` blue, `"success"` green, `"danger"` red)
//!   and `icon_custom_emoji_id` from the Musiciconis 150-emoji registry.
//! - Icon-only buttons using `BLANK_BTN_TEXT` (`\u{2060}`) so only the custom emoji renders.
//! - Direct Bot API `sendMessage`, `sendPhoto` (URL or local PNG), `editMessageText`,
//!   `editMessageCaption`, `editMessageReplyMarkup`, `deleteMessage`, `answerCallbackQuery`,
//!   and `getUserProfilePhotos`/`getFile` for caching the bot's own avatar.

use crate::utils::premium_emoji::{emoji_id, BLANK_BTN_TEXT};
use anyhow::{anyhow, Result};
use dashmap::DashMap;
use once_cell::sync::Lazy;
use regex::Regex;
use reqwest::multipart;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::Path;
use std::sync::Arc;
use tracing::debug;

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

/// Build a styled callback button with optional Musiciconis custom emoji icon.
pub fn pbtn(
    text: impl Into<String>,
    callback_data: impl Into<String>,
    style: Option<BtnStyle>,
    emoji_key: Option<&str>,
) -> RichBtn {
    let icon = emoji_key.and_then(emoji_id).map(str::to_string);
    RichBtn {
        text: text.into(),
        callback_data: Some(callback_data.into()),
        url: None,
        style,
        icon_custom_emoji_id: icon,
    }
}

/// Build an icon-only button (`text = "\u{2060}"`) with Bot API 9.4 `icon_custom_emoji_id`.
pub fn pbtn_icon(
    callback_data: impl Into<String>,
    style: Option<BtnStyle>,
    emoji_key: &str,
) -> RichBtn {
    let icon = emoji_id(emoji_key).map(str::to_string);
    RichBtn {
        text: BLANK_BTN_TEXT.to_string(),
        callback_data: Some(callback_data.into()),
        url: None,
        style,
        icon_custom_emoji_id: icon,
    }
}

/// Build a styled URL button with optional Musiciconis custom emoji icon.
pub fn pbtn_url(
    text: impl Into<String>,
    url: impl Into<String>,
    style: Option<BtnStyle>,
    emoji_key: Option<&str>,
) -> RichBtn {
    let icon = emoji_key.and_then(emoji_id).map(str::to_string);
    RichBtn {
        text: text.into(),
        callback_data: None,
        url: Some(url.into()),
        style,
        icon_custom_emoji_id: icon,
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
    let mut out = template.to_string();
    for (i, arg) in args.iter().enumerate() {
        let indexed = format!("{{{i}}}");
        if out.contains(&indexed) {
            out = out.replace(&indexed, arg);
        }
    }
    for arg in args {
        if let Some(pos) = out.find("{}") {
            out.replace_range(pos..pos + 2, arg);
        } else {
            break;
        }
    }
    out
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

/// Direct Telegram Bot API 9.4+ client preserving `style` and `icon_custom_emoji_id`.
/// Truncate to Telegram limits without leaving a half-open HTML tag.
pub fn truncate_html(html: &str, limit: usize) -> String {
    if html.chars().count() <= limit {
        return html.to_string();
    }
    let mut out: String = html.chars().take(limit.saturating_sub(1)).collect();
    if let (Some(lt), Some(gt)) = (out.rfind('<'), out.rfind('>')) {
        if lt > gt {
            out.truncate(lt);
        }
    } else if out.contains('<') && !out.contains('>') {
        if let Some(lt) = out.rfind('<') {
            out.truncate(lt);
        }
    }
    out.push('…');
    out
}

#[derive(Clone)]
pub struct TgRichClient {
    http: reqwest::Client,
    api_base: String,
    file_base: String,
    msg_is_photo: Arc<DashMap<(i64, i32), bool>>,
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
        }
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
        let resp = self.http.post(&url).json(payload).send().await.map_err(|e| anyhow!("telegram request failed: {}", e.without_url()))?;
        let val: Value = resp.json().await.map_err(|e| anyhow!("telegram response parse failed: {}", e.without_url()))?;
        if val.get("ok").and_then(Value::as_bool) == Some(true) {
            Ok(val.get("result").cloned().unwrap_or(Value::Null))
        } else {
            let desc = val
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("unknown telegram api error");
            Err(anyhow!("Telegram API {method} failed: {desc}"))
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
            "disable_web_page_preview": disable_web_page_preview,
        });
        if let Some(kb) = keyboard {
            payload["reply_markup"] = keyboard_to_json(kb);
        }
        if let Some(reply_id) = reply_to_message_id {
            payload["reply_to_message_id"] = json!(reply_id);
        }
        let res = self.post_json("sendMessage", &payload).await?;
        let msg_id = res
            .get("message_id")
            .and_then(Value::as_i64)
            .unwrap_or(0) as i32;
        if msg_id > 0 {
            self.track_photo(chat_id, msg_id, false);
        }
        Ok(msg_id)
    }

    pub async fn send_photo_url(
        &self,
        chat_id: i64,
        photo_url: &str,
        caption_html: &str,
        keyboard: Option<&RichKeyboard>,
        reply_to_message_id: Option<i32>,
    ) -> Result<i32> {
        let mut payload = json!({
            "chat_id": chat_id,
            "photo": photo_url,
            "caption": truncate_html(caption_html, 1024),
            "parse_mode": "HTML",
        });
        if let Some(kb) = keyboard {
            payload["reply_markup"] = keyboard_to_json(kb);
        }
        if let Some(reply_id) = reply_to_message_id {
            payload["reply_to_message_id"] = json!(reply_id);
        }
        let res = self.post_json("sendPhoto", &payload).await?;
        let msg_id = res
            .get("message_id")
            .and_then(Value::as_i64)
            .unwrap_or(0) as i32;
        if msg_id > 0 {
            self.track_photo(chat_id, msg_id, true);
        }
        Ok(msg_id)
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

        let part = multipart::Part::bytes(bytes)
            .file_name(filename)
            .mime_str("image/png")?;
        let mut form = multipart::Form::new()
            .text("chat_id", chat_id.to_string())
            .text("caption", truncate_html(caption_html, 1024))
            .text("parse_mode", "HTML")
            .part("photo", part);

        if let Some(kb) = keyboard {
            form = form.text("reply_markup", keyboard_to_json(kb).to_string());
        }
        if let Some(reply_id) = reply_to_message_id {
            form = form.text("reply_to_message_id", reply_id.to_string());
        }

        let url = format!("{}/sendPhoto", self.api_base);
        let resp = self.http.post(&url).multipart(form).send().await.map_err(|e| anyhow!("telegram request failed: {}", e.without_url()))?;
        let val: Value = resp.json().await.map_err(|e| anyhow!("telegram response parse failed: {}", e.without_url()))?;
        if val.get("ok").and_then(Value::as_bool) == Some(true) {
            let msg_id = val
                .pointer("/result/message_id")
                .and_then(Value::as_i64)
                .unwrap_or(0) as i32;
            if msg_id > 0 {
                self.track_photo(chat_id, msg_id, true);
            }
            Ok(msg_id)
        } else {
            let desc = val
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("sendPhoto multipart failed");
            Err(anyhow!("Telegram API sendPhoto failed: {desc}"))
        }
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
                    "disable_web_page_preview": true,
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
                        Err(e2) => Err(e2),
                    }
                } else {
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
        let _ = self.post_json("deleteMessage", &payload).await;
        self.msg_is_photo.remove(&(chat_id, message_id));
        Ok(())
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
            payload["text"] = json!(t);
        }
        let _ = self.post_json("answerCallbackQuery", &payload).await;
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
        let file_res = self.post_json("getFile", &json!({ "file_id": fid })).await?;
        let Some(file_path) = file_res.get("file_path").and_then(Value::as_str) else {
            return Ok(false);
        };
        let dl_url = format!("{}/{file_path}", self.file_base);
        let bytes = self.http.get(&dl_url).send().await.map_err(|e| anyhow!("avatar download failed: {}", e.without_url()))?.bytes().await.map_err(|e| anyhow!("avatar download failed: {}", e.without_url()))?;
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

    #[test]
    fn serializes_bot_api_94_style_and_custom_emoji() {
        let kb: RichKeyboard = vec![
            vec![pbtn_icon("ADMIN Pp|-1001", Some(BtnStyle::Primary), "PAUSE")],
            vec![pbtn("ᴄʟᴏsᴇ", "close", Some(BtnStyle::Danger), Some("CLOSE"))],
        ];
        let v = keyboard_to_json(&kb);
        let row0 = &v["inline_keyboard"][0][0];
        assert_eq!(row0["text"], BLANK_BTN_TEXT);
        assert_eq!(row0["style"], "primary");
        assert_eq!(row0["icon_custom_emoji_id"], "6066418362437608659");
        let row1 = &v["inline_keyboard"][1][0];
        assert_eq!(row1["text"], "ᴄʟᴏsᴇ");
        assert_eq!(row1["style"], "danger");
        assert_eq!(row1["icon_custom_emoji_id"], "6066466053754463286");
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
