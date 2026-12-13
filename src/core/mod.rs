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
use std::time::Instant;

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
    pub started_at: Instant,
}
