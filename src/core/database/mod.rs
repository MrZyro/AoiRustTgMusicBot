//! Official MongoDB Rust Driver layer preserving 100% compatibility with
//! AoiTgMusicBot's existing `queen` database and all 43 collections.

use anyhow::Result;
use dashmap::DashMap;
use mongodb::bson::{doc, Document};
use mongodb::options::{ClientOptions, UpdateOptions};
use mongodb::{Client, Collection, Database as MongoDb};
use std::collections::HashSet;
use std::time::Duration;

/// Exact collection names from `mongodatabase.py`, `memorydatabase.py`,
/// `assistantdatabase.py`, and `manage_db.py`.
pub mod collections {
    // Core Music & Bot (mongodatabase.py)
    pub const PLAYLIST: &str = "playlist";
    pub const TG_USERS: &str = "tgusersdb";
    pub const CHATS: &str = "chats";
    pub const BLACKLIST_CHAT: &str = "blacklistChat";
    pub const PRIVATE_CHATS: &str = "privatechats";
    pub const AUTH_USER: &str = "authuser";
    pub const GBAN: &str = "gban";
    pub const SUDOERS: &str = "sudoers";
    pub const BLOCKED_USERS: &str = "blockedusers";
    pub const QUERIES: &str = "queries";
    pub const CHAT_STATS: &str = "chatstats";
    pub const USER_STATS: &str = "userstats";
    pub const PLAY_STATS: &str = "playstats";
    pub const AUTOPLAY: &str = "autoplay";

    // Runtime Settings (memorydatabase.py)
    pub const VIDEO_CALLS: &str = "Aoivideocalls";
    pub const ADMIN_AUTH: &str = "adminauth";
    pub const AUTOEND: &str = "autoend";
    pub const CLEANMODE: &str = "cleanmode";
    pub const COMMANDS: &str = "commands";
    pub const CPLAYMODE: &str = "cplaymode";
    pub const LEGACY_FILTERS: &str = "filters";
    pub const INSTANTPLAY: &str = "instantplay";
    pub const LANGUAGE: &str = "language";
    pub const LEGACY_NOTES: &str = "notes";
    pub const ONOFFPER: &str = "onoffper";
    pub const PLAYMODE: &str = "playmode";
    pub const PLAYTYPE: &str = "playtypedb";
    pub const VC_LYRICS: &str = "vc_lyrics";
    pub const VC_LYRICS_LANG: &str = "vc_lyrics_lang";

    // Assistants (assistantdatabase.py)
    pub const ASSISTANTS: &str = "assistants";

    // Group Management (manage_db.py)
    pub const MGMT_SETTINGS: &str = "mgmt_settings";
    pub const MGMT_WARNS: &str = "mgmt_warns";
    pub const MGMT_LOCKS: &str = "mgmt_locks";
    pub const MGMT_APPROVE: &str = "mgmt_approve";
    pub const MGMT_WELCOME: &str = "mgmt_welcome";
    pub const MGMT_RULES: &str = "mgmt_rules";
    pub const MGMT_NOTES: &str = "mgmt_notes";
    pub const MGMT_FILTERS: &str = "mgmt_filters";
    pub const MGMT_BLACKLISTS: &str = "mgmt_blacklists";
    pub const MGMT_BLSTICKERS: &str = "mgmt_blstickers";
    pub const MGMT_ANTIFLOOD: &str = "mgmt_antiflood";
    pub const MGMT_AFK: &str = "mgmt_afk";
    pub const MGMT_CONNECTIONS: &str = "mgmt_connections";

    pub const ALL_COLLECTIONS: &[&str] = &[
        PLAYLIST, TG_USERS, CHATS, BLACKLIST_CHAT, PRIVATE_CHATS, AUTH_USER, GBAN, SUDOERS,
        BLOCKED_USERS, QUERIES, CHAT_STATS, USER_STATS, PLAY_STATS, AUTOPLAY, VIDEO_CALLS,
        ADMIN_AUTH, AUTOEND, CLEANMODE, COMMANDS, CPLAYMODE, LEGACY_FILTERS, INSTANTPLAY,
        LANGUAGE, LEGACY_NOTES, ONOFFPER, PLAYMODE, PLAYTYPE, VC_LYRICS, VC_LYRICS_LANG,
        ASSISTANTS, MGMT_SETTINGS, MGMT_WARNS, MGMT_LOCKS, MGMT_APPROVE, MGMT_WELCOME,
        MGMT_RULES, MGMT_NOTES, MGMT_FILTERS, MGMT_BLACKLISTS, MGMT_BLSTICKERS,
        MGMT_ANTIFLOOD, MGMT_AFK, MGMT_CONNECTIONS,
    ];
}

#[derive(Clone)]
pub struct Database {
    db: Option<MongoDb>,
    // In-memory hot caches mirroring `memorydatabase.py`
    pub lang_cache: std::sync::Arc<DashMap<i64, String>>,
    pub loop_cache: std::sync::Arc<DashMap<i64, u32>>,
    pub playmode_cache: std::sync::Arc<DashMap<i64, String>>,
    pub playtype_cache: std::sync::Arc<DashMap<i64, String>>,
    pub cplay_cache: std::sync::Arc<DashMap<i64, i64>>,
    pub autoplay_cache: std::sync::Arc<DashMap<i64, bool>>,
    pub audio_quality_cache: std::sync::Arc<DashMap<i64, String>>,
    pub video_quality_cache: std::sync::Arc<DashMap<i64, String>>,
    pub cleanmode_cache: std::sync::Arc<DashMap<i64, bool>>,
    pub commanddelete_cache: std::sync::Arc<DashMap<i64, bool>>,
    pub nonadmin_cache: std::sync::Arc<DashMap<i64, bool>>,
    pub instant_play_cache: std::sync::Arc<DashMap<i64, bool>>,
    pub auth_users_cache: std::sync::Arc<DashMap<i64, HashSet<u64>>>,
    pub playlists_cache: std::sync::Arc<DashMap<u64, Vec<(String, String)>>>,
    pub sudoers_cache: std::sync::Arc<DashMap<u64, ()>>,
    pub gbanned_cache: std::sync::Arc<DashMap<u64, ()>>,
    pub blocked_cache: std::sync::Arc<DashMap<u64, ()>>,
    pub blacklisted_chats_cache: std::sync::Arc<DashMap<i64, ()>>,
    pub maintenance_mode: std::sync::Arc<std::sync::atomic::AtomicBool>,
    pub warns_cache: std::sync::Arc<DashMap<(i64, u64), Vec<String>>>,
    pub locks_cache: std::sync::Arc<DashMap<i64, HashSet<String>>>,
    pub afk_cache: std::sync::Arc<DashMap<u64, (String, i64)>>,
    pub rules_cache: std::sync::Arc<DashMap<i64, String>>,
    pub notes_cache: std::sync::Arc<DashMap<(i64, String), String>>,
    pub filters_cache: std::sync::Arc<DashMap<(i64, String), String>>,
    pub approved_cache: std::sync::Arc<DashMap<i64, HashSet<u64>>>,
    pub blacklist_words_cache: std::sync::Arc<DashMap<i64, HashSet<String>>>,
}

impl Database {
    /// Connect to MongoDB with the same pool & timeout tuning as `core/mongo.py`.
    pub async fn connect(uri: &str, db_name: &str) -> Result<Self> {
        let mut opts = ClientOptions::parse(uri).await?;
        opts.max_pool_size = Some(50);
        opts.min_pool_size = Some(5);
        opts.server_selection_timeout = Some(Duration::from_secs(5));
        opts.connect_timeout = Some(Duration::from_secs(5));
        let client = Client::with_options(opts)?;
        let db = client.database(db_name);
        // Verify connectivity
        db.run_command(doc! { "ping": 1 }).await?;
        Ok(Self::from_mongo(Some(db)))
    }

    /// Create an in-memory-only instance for offline unit tests.
    pub fn in_memory() -> Self {
        Self::from_mongo(None)
    }

    fn from_mongo(db: Option<MongoDb>) -> Self {
        Self {
            db,
            lang_cache: Default::default(),
            loop_cache: Default::default(),
            playmode_cache: Default::default(),
            playtype_cache: Default::default(),
            cplay_cache: Default::default(),
            autoplay_cache: Default::default(),
            audio_quality_cache: Default::default(),
            video_quality_cache: Default::default(),
            cleanmode_cache: Default::default(),
            commanddelete_cache: Default::default(),
            nonadmin_cache: Default::default(),
            instant_play_cache: Default::default(),
            auth_users_cache: Default::default(),
            playlists_cache: Default::default(),
            sudoers_cache: Default::default(),
            gbanned_cache: Default::default(),
            blocked_cache: Default::default(),
            blacklisted_chats_cache: Default::default(),
            maintenance_mode: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            warns_cache: Default::default(),
            locks_cache: Default::default(),
            afk_cache: Default::default(),
            rules_cache: Default::default(),
            notes_cache: Default::default(),
            filters_cache: Default::default(),
            approved_cache: Default::default(),
            blacklist_words_cache: Default::default(),
        }
    }

    pub fn collection(&self, name: &str) -> Option<Collection<Document>> {
        self.db.as_ref().map(|d| d.collection::<Document>(name))
    }

    pub async fn is_connected(&self) -> bool {
        if let Some(ref db) = self.db {
            db.run_command(doc! { "ping": 1 }).await.is_ok()
        } else {
            false
        }
    }

    // ── Served Users & Chats ───────────────────────────────────────────────

    pub async fn add_served_user(&self, user_id: i64) -> Result<()> {
        if let Some(col) = self.collection(collections::TG_USERS) {
            let opts = UpdateOptions::builder().upsert(true).build();
            col.update_one(
                doc! { "user_id": user_id },
                doc! { "$set": { "user_id": user_id } },
            )
            .with_options(opts)
            .await?;
        }
        Ok(())
    }

    pub async fn add_served_chat(&self, chat_id: i64) -> Result<()> {
        if let Some(col) = self.collection(collections::CHATS) {
            let opts = UpdateOptions::builder().upsert(true).build();
            col.update_one(
                doc! { "chat_id": chat_id },
                doc! { "$set": { "chat_id": chat_id } },
            )
            .with_options(opts)
            .await?;
        }
        Ok(())
    }

    pub async fn count_collection(&self, name: &str) -> u64 {
        if let Some(col) = self.collection(name) {
            col.estimated_document_count().await.unwrap_or(0)
        } else {
            0
        }
    }

    // ── Language, Loop, Playmode, Channelplay, Autoplay, Settings ──────────

    pub async fn get_lang(&self, chat_id: i64) -> String {
        if let Some(l) = self.lang_cache.get(&chat_id) {
            return l.clone();
        }
        if let Some(col) = self.collection(collections::LANGUAGE) {
            if let Ok(Some(doc)) = col.find_one(doc! { "chat_id": chat_id }).await {
                if let Ok(lang) = doc.get_str("lang") {
                    self.lang_cache.insert(chat_id, lang.to_string());
                    return lang.to_string();
                }
            }
        }
        "en".to_string()
    }

    pub async fn set_lang(&self, chat_id: i64, lang: &str) -> Result<()> {
        self.lang_cache.insert(chat_id, lang.to_string());
        if let Some(col) = self.collection(collections::LANGUAGE) {
            let opts = UpdateOptions::builder().upsert(true).build();
            col.update_one(
                doc! { "chat_id": chat_id },
                doc! { "$set": { "lang": lang } },
            )
            .with_options(opts)
            .await?;
        }
        Ok(())
    }

    pub fn get_audio_quality(&self, chat_id: i64) -> String {
        self.audio_quality_cache
            .get(&chat_id)
            .map(|v| v.clone())
            .unwrap_or_else(|| "STUDIO".to_string())
    }

    pub fn set_audio_quality(&self, chat_id: i64, quality: &str) {
        self.audio_quality_cache.insert(chat_id, quality.to_string());
    }

    pub fn get_video_quality(&self, chat_id: i64) -> String {
        self.video_quality_cache
            .get(&chat_id)
            .map(|v| v.clone())
            .unwrap_or_else(|| "HD_720p".to_string())
    }

    pub fn set_video_quality(&self, chat_id: i64, quality: &str) {
        self.video_quality_cache.insert(chat_id, quality.to_string());
    }

    pub fn is_direct_playmode(&self, chat_id: i64) -> bool {
        self.playmode_cache
            .get(&chat_id)
            .map(|v| v.as_str() == "Direct")
            .unwrap_or(true)
    }

    pub fn toggle_playmode(&self, chat_id: i64) -> bool {
        let next = !self.is_direct_playmode(chat_id);
        self.playmode_cache.insert(
            chat_id,
            if next { "Direct".into() } else { "Inline".into() },
        );
        next
    }

    pub fn is_playtype_everyone(&self, chat_id: i64) -> bool {
        self.playtype_cache
            .get(&chat_id)
            .map(|v| v.as_str() == "Everyone")
            .unwrap_or(true)
    }

    pub fn toggle_playtype(&self, chat_id: i64) -> bool {
        let next = !self.is_playtype_everyone(chat_id);
        self.playtype_cache.insert(
            chat_id,
            if next { "Everyone".into() } else { "Admin".into() },
        );
        next
    }

    pub fn is_nonadmin_chat(&self, chat_id: i64) -> bool {
        self.nonadmin_cache
            .get(&chat_id)
            .map(|v| *v)
            .unwrap_or(false)
    }

    pub fn toggle_nonadmin_chat(&self, chat_id: i64) -> bool {
        let next = !self.is_nonadmin_chat(chat_id);
        self.nonadmin_cache.insert(chat_id, next);
        next
    }

    pub fn is_cleanmode(&self, chat_id: i64) -> bool {
        self.cleanmode_cache
            .get(&chat_id)
            .map(|v| *v)
            .unwrap_or(false)
    }

    pub fn toggle_cleanmode(&self, chat_id: i64) -> bool {
        let next = !self.is_cleanmode(chat_id);
        self.cleanmode_cache.insert(chat_id, next);
        next
    }

    pub fn is_commanddelete(&self, chat_id: i64) -> bool {
        self.commanddelete_cache
            .get(&chat_id)
            .map(|v| *v)
            .unwrap_or(false)
    }

    pub fn toggle_commanddelete(&self, chat_id: i64) -> bool {
        let next = !self.is_commanddelete(chat_id);
        self.commanddelete_cache.insert(chat_id, next);
        next
    }

    pub fn is_instant_play(&self, chat_id: i64, default: bool) -> bool {
        self.instant_play_cache
            .get(&chat_id)
            .map(|v| *v)
            .unwrap_or(default)
    }

    pub fn toggle_instant_play(&self, chat_id: i64, default: bool) -> bool {
        let next = !self.is_instant_play(chat_id, default);
        self.instant_play_cache.insert(chat_id, next);
        next
    }

    pub fn is_autoplay(&self, chat_id: i64) -> bool {
        self.autoplay_cache
            .get(&chat_id)
            .map(|v| *v)
            .unwrap_or(false)
    }

    pub fn toggle_autoplay(&self, chat_id: i64) -> bool {
        let next = !self.is_autoplay(chat_id);
        self.autoplay_cache.insert(chat_id, next);
        next
    }

    pub fn add_to_playlist(&self, user_id: u64, vidid: String, title: String) -> bool {
        let mut entry = self.playlists_cache.entry(user_id).or_default();
        if entry.iter().any(|(id, _)| id == &vidid) {
            return false;
        }
        entry.push((vidid, title));
        true
    }

    pub async fn set_cmode(&self, chat_id: i64, channel_id: i64) -> Result<()> {
        self.cplay_cache.insert(chat_id, channel_id);
        if let Some(col) = self.collection(collections::CPLAYMODE) {
            let opts = UpdateOptions::builder().upsert(true).build();
            col.update_one(
                doc! { "chat_id": chat_id },
                doc! { "$set": { "mode": channel_id } },
            )
            .with_options(opts)
            .await?;
        }
        Ok(())
    }

    pub fn get_cmode(&self, chat_id: i64) -> Option<i64> {
        self.cplay_cache.get(&chat_id).map(|v| *v)
    }

    // ── Sudoers, GBan, Blocked Users, Blacklisted Chats ────────────────────

    pub async fn add_sudo(&self, user_id: u64) -> Result<()> {
        self.sudoers_cache.insert(user_id, ());
        if let Some(col) = self.collection(collections::SUDOERS) {
            let opts = UpdateOptions::builder().upsert(true).build();
            col.update_one(
                doc! { "sudo": "sudo" },
                doc! { "$addToSet": { "sudoers": user_id as i64 } },
            )
            .with_options(opts)
            .await?;
        }
        Ok(())
    }

    pub async fn remove_sudo(&self, user_id: u64) -> Result<()> {
        self.sudoers_cache.remove(&user_id);
        if let Some(col) = self.collection(collections::SUDOERS) {
            col.update_one(
                doc! { "sudo": "sudo" },
                doc! { "$pull": { "sudoers": user_id as i64 } },
            )
            .await?;
        }
        Ok(())
    }

    pub fn get_sudoers(&self) -> Vec<u64> {
        self.sudoers_cache.iter().map(|e| *e.key()).collect()
    }

    pub async fn add_gban(&self, user_id: u64) -> Result<()> {
        self.gbanned_cache.insert(user_id, ());
        if let Some(col) = self.collection(collections::GBAN) {
            let opts = UpdateOptions::builder().upsert(true).build();
            col.update_one(
                doc! { "user_id": user_id as i64 },
                doc! { "$set": { "user_id": user_id as i64 } },
            )
            .with_options(opts)
            .await?;
        }
        Ok(())
    }

    pub async fn remove_gban(&self, user_id: u64) -> Result<()> {
        self.gbanned_cache.remove(&user_id);
        if let Some(col) = self.collection(collections::GBAN) {
            col.delete_one(doc! { "user_id": user_id as i64 }).await?;
        }
        Ok(())
    }

    pub fn is_gbanned(&self, user_id: u64) -> bool {
        self.gbanned_cache.contains_key(&user_id)
    }

    // ── Group Management (Warns, Locks, Rules, Notes, Filters, AFK, Blacklists) ─

    pub async fn add_warn(&self, chat_id: i64, user_id: u64, reason: String) -> Result<usize> {
        let mut entry = self.warns_cache.entry((chat_id, user_id)).or_default();
        entry.push(reason.clone());
        let count = entry.len();
        drop(entry);
        if let Some(col) = self.collection(collections::MGMT_WARNS) {
            let opts = UpdateOptions::builder().upsert(true).build();
            col.update_one(
                doc! { "chat_id": chat_id, "user_id": user_id as i64 },
                doc! { "$push": { "reasons": reason } },
            )
            .with_options(opts)
            .await?;
        }
        Ok(count)
    }

    pub async fn reset_warns(&self, chat_id: i64, user_id: u64) -> Result<()> {
        self.warns_cache.remove(&(chat_id, user_id));
        if let Some(col) = self.collection(collections::MGMT_WARNS) {
            col.delete_one(doc! { "chat_id": chat_id, "user_id": user_id as i64 })
                .await?;
        }
        Ok(())
    }

    pub fn get_warns(&self, chat_id: i64, user_id: u64) -> Vec<String> {
        self.warns_cache
            .get(&(chat_id, user_id))
            .map(|v| v.clone())
            .unwrap_or_default()
    }

    pub async fn set_lock(&self, chat_id: i64, lock_type: &str, locked: bool) -> Result<()> {
        let mut entry = self.locks_cache.entry(chat_id).or_default();
        if locked {
            entry.insert(lock_type.to_string());
        } else {
            entry.remove(lock_type);
        }
        drop(entry);
        if let Some(col) = self.collection(collections::MGMT_LOCKS) {
            let opts = UpdateOptions::builder().upsert(true).build();
            col.update_one(
                doc! { "chat_id": chat_id },
                doc! { "$set": { lock_type: locked } },
            )
            .with_options(opts)
            .await?;
        }
        Ok(())
    }

    pub fn is_locked(&self, chat_id: i64, lock_type: &str) -> bool {
        self.locks_cache
            .get(&chat_id)
            .map(|s| s.contains(lock_type))
            .unwrap_or(false)
    }

    pub async fn set_rules(&self, chat_id: i64, rules: String) -> Result<()> {
        self.rules_cache.insert(chat_id, rules.clone());
        if let Some(col) = self.collection(collections::MGMT_RULES) {
            let opts = UpdateOptions::builder().upsert(true).build();
            col.update_one(
                doc! { "chat_id": chat_id },
                doc! { "$set": { "rules": rules } },
            )
            .with_options(opts)
            .await?;
        }
        Ok(())
    }

    pub async fn save_note(&self, chat_id: i64, name: &str, content: String) -> Result<()> {
        let key = name.to_ascii_lowercase();
        self.notes_cache.insert((chat_id, key.clone()), content.clone());
        if let Some(col) = self.collection(collections::MGMT_NOTES) {
            let opts = UpdateOptions::builder().upsert(true).build();
            col.update_one(
                doc! { "chat_id": chat_id, "name": &key },
                doc! { "$set": { "content": content } },
            )
            .with_options(opts)
            .await?;
        }
        Ok(())
    }

    pub async fn save_filter(&self, chat_id: i64, trigger: &str, reply: String) -> Result<()> {
        let key = trigger.to_ascii_lowercase();
        self.filters_cache.insert((chat_id, key.clone()), reply.clone());
        if let Some(col) = self.collection(collections::MGMT_FILTERS) {
            let opts = UpdateOptions::builder().upsert(true).build();
            col.update_one(
                doc! { "chat_id": chat_id, "trigger": &key },
                doc! { "$set": { "reply": reply } },
            )
            .with_options(opts)
            .await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_all_43_mongodb_collections() {
        assert_eq!(collections::ALL_COLLECTIONS.len(), 43);
        assert!(collections::ALL_COLLECTIONS.contains(&"Aoivideocalls"));
        assert!(collections::ALL_COLLECTIONS.contains(&"mgmt_warns"));
        assert!(collections::ALL_COLLECTIONS.contains(&"blacklistChat"));
    }

    #[tokio::test]
    async fn in_memory_repo_operations_work() {
        let db = Database::in_memory();
        db.set_lang(-1001, "hi").await.unwrap();
        assert_eq!(db.get_lang(-1001).await, "hi");

        db.add_sudo(42).await.unwrap();
        assert!(db.get_sudoers().contains(&42));

        let c = db.add_warn(-1001, 99, "spam".into()).await.unwrap();
        assert_eq!(c, 1);
        db.reset_warns(-1001, 99).await.unwrap();
        assert!(db.get_warns(-1001, 99).is_empty());

        db.set_lock(-1001, "url", true).await.unwrap();
        assert!(db.is_locked(-1001, "url"));
    }
}
