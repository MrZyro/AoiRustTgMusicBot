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
    pub name: String,
}

impl Default for BotInfo {
    fn default() -> Self {
        Self {
            id: 0,
            username: "AoiMusicBot".to_string(),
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
