pub mod bot;
pub mod database;
pub mod media_api;
pub mod music;
pub mod userbot;
pub mod voice;

use crate::config::AppConfig;
use crate::core::database::Database;
use crate::core::media_api::AoiMusicApi;
use crate::core::music::QueueManager;
use crate::core::userbot::AssistantManager;
use crate::core::voice::VoiceEngine;
use crate::platforms::Platforms;
use crate::utils::i18n::I18n;
use crate::utils::rich_msg::TgRichClient;
use crate::utils::rich_panels::PanelManager;
use std::sync::{Arc, RwLock};
use std::time::Instant;

#[derive(Debug, Clone)]
pub struct BotInfo {
    pub id: u64,
    pub username: String,
    pub active_usernames: Vec<String>,
    pub name: String,
}

impl BotInfo {
    pub fn matches_username(&self, name: &str) -> bool {
        self.username.eq_ignore_ascii_case(name)
            || self.active_usernames.iter().any(|alias| alias.eq_ignore_ascii_case(name))
    }
}

impl Default for BotInfo {
    fn default() -> Self {
        Self {
            id: 0,
            username: "AoiMusicBot".to_string(),
            active_usernames: Vec::new(),
            name: "AoiMusic".to_string(),
        }
    }
}

#[derive(Clone)]
pub struct AppState {
    pub config: AppConfig,
    pub db: Database,
    pub i18n: I18n,
    pub media_api: AoiMusicApi,
    pub platforms: Platforms,
    pub queue: QueueManager,
    pub assistants: AssistantManager,
    pub voice: VoiceEngine,
    pub tg_rich: TgRichClient,
    pub panels: PanelManager,
    pub bot_info: Arc<RwLock<BotInfo>>,
    pub started_at: Instant,
}

impl AppState {
    pub fn logger_enabled(&self) -> bool {
        self.config.logger_id != 0 && self.db.setting_bool(0, "logger", true)
    }

    pub async fn send_log(&self, text: &str) -> anyhow::Result<()> {
        self.tg_rich.send_log(self.config.logger_id, self.config.logger_thread_id, text).await
    }

    pub fn bot_username(&self) -> String {
        self.bot_info
            .read()
            .map(|b| b.username.clone())
            .unwrap_or_else(|_| "AoiMusicBot".to_string())
    }

    pub fn bot_mention(&self) -> String {
        self.bot_info
            .read()
            .map(|b| format!("<a href=\"https://t.me/{}\">{}</a>", b.username, crate::utils::premium_emoji::escape_html(&b.name)))
            .unwrap_or_else(|_| "<b>AoiMusic</b>".to_string())
    }
}

impl AppState {
    pub fn is_owner_or_sudo(&self, user_id: u64) -> bool {
        self.config.is_owner(user_id) || self.db.sudoers_cache.contains_key(&user_id)
    }

    /// Is `user_id` an admin/owner of `chat_id` according to Telegram?
    pub async fn is_chat_admin(
        &self,
        bot: &teloxide::Bot,
        chat_id: i64,
        user_id: u64,
    ) -> bool {
        use teloxide::prelude::*;
        use teloxide::types::{ChatId, ChatMemberStatus, UserId};
        if user_id == 0 {
            return false;
        }
        match bot.get_chat_member(ChatId(chat_id), UserId(user_id)).await {
            Ok(member) => matches!(
                member.status(),
                ChatMemberStatus::Owner | ChatMemberStatus::Administrator
            ),
            Err(_) => false,
        }
    }

    /// Who may pause/skip/stop/seek/mute: owner, sudo, chat admin, auth
    /// user, or anyone when the chat enabled non-admin mode.
    pub async fn can_control_playback(
        &self,
        bot: &teloxide::Bot,
        chat_id: i64,
        user_id: u64,
    ) -> bool {
        self.playback_access(bot, chat_id, user_id).await.unwrap_or(false)
    }

    /// Distinguish missing permissions from an unavailable Telegram check.
    /// Neither failure grants control of the voice chat.
    pub(crate) async fn playback_access(
        &self,
        bot: &teloxide::Bot,
        chat_id: i64,
        user_id: u64,
    ) -> Result<bool, ()> {
        use teloxide::prelude::*;
        use teloxide::types::ChatMemberStatus;
        if user_id == 0 { return Ok(false); }
        if self.is_owner_or_sudo(user_id)
            || self.db.is_auth_user(chat_id, user_id)
            || self.db.is_nonadmin_chat(chat_id)
        {
            return Ok(true);
        }
        match tokio::time::timeout(std::time::Duration::from_secs(8),
            bot.get_chat_member(ChatId(chat_id), UserId(user_id)).send()).await {
            Ok(Ok(member)) => Ok(matches!(member.status(),
                ChatMemberStatus::Owner | ChatMemberStatus::Administrator)),
            _ => {
                tracing::warn!("Telegram could not verify playback permission in {chat_id}");
                Err(())
            }
        }
    }

    /// Who may moderate (ban/promote/settings): owner, sudo, chat admin.
    pub async fn can_moderate(
        &self,
        bot: &teloxide::Bot,
        chat_id: i64,
        user_id: u64,
    ) -> bool {
        if self.is_owner_or_sudo(user_id) {
            return true;
        }
        self.is_chat_admin(bot, chat_id, user_id).await
    }
}
