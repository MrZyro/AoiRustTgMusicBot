//! Official MongoDB Rust Driver layer preserving 100% compatibility with
//! AoiTgMusicBot's existing `queen` database and all 43 collections.

use anyhow::Result;
use futures::TryStreamExt;
use dashmap::DashMap;
use mongodb::bson::{doc, Bson, Document};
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
    pub private_chats_cache: std::sync::Arc<DashMap<i64, ()>>,
    pub maintenance_mode: std::sync::Arc<std::sync::atomic::AtomicBool>,
    pub warns_cache: std::sync::Arc<DashMap<(i64, u64), Vec<String>>>,
    pub locks_cache: std::sync::Arc<DashMap<i64, HashSet<String>>>,
    pub afk_cache: std::sync::Arc<DashMap<u64, (String, i64)>>,
    pub rules_cache: std::sync::Arc<DashMap<i64, String>>,
    pub notes_cache: std::sync::Arc<DashMap<(i64, String), String>>,
    pub filters_cache: std::sync::Arc<DashMap<(i64, String), String>>,
    pub approved_cache: std::sync::Arc<DashMap<i64, HashSet<u64>>>,
    pub blacklist_words_cache: std::sync::Arc<DashMap<i64, HashSet<String>>>,
    /// Generic per-chat (chat_id=0 = global) string settings, persisted to
    /// the existing `mgmt_settings` collection as {chat_id, key, value}.
    pub settings_cache: std::sync::Arc<DashMap<(i64, String), String>>,
    /// Runtime config vars set via /set_var (persisted in mgmt_settings
    /// under chat_id=0, key="var:<NAME>").
    pub vars_cache: std::sync::Arc<DashMap<String, String>>,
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
            private_chats_cache: Default::default(),
            maintenance_mode: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            warns_cache: Default::default(),
            locks_cache: Default::default(),
            afk_cache: Default::default(),
            rules_cache: Default::default(),
            notes_cache: Default::default(),
            filters_cache: Default::default(),
            approved_cache: Default::default(),
            blacklist_words_cache: Default::default(),
            settings_cache: Default::default(),
            vars_cache: Default::default(),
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

    pub async fn block_user(&self, user_id: u64) -> Result<()> {
        self.blocked_cache.insert(user_id, ());
        if let Some(col) = self.collection(collections::BLOCKED_USERS) {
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

    pub async fn unblock_user(&self, user_id: u64) -> Result<()> {
        self.blocked_cache.remove(&user_id);
        if let Some(col) = self.collection(collections::BLOCKED_USERS) {
            col.delete_one(doc! { "user_id": user_id as i64 }).await?;
        }
        Ok(())
    }

    pub async fn served_chat_ids(&self) -> Vec<i64> {
        use futures::StreamExt;
        let mut out = Vec::new();
        if let Some(col) = self.collection(collections::CHATS) {
            if let Ok(mut cursor) = col.find(doc! {}).await {
                while let Some(Ok(doc)) = cursor.next().await {
                    if let Ok(id) = doc.get_i64("chat_id") {
                        out.push(id);
                        if out.len() >= 1000 {
                            break;
                        }
                    }
                }
            }
        }
        out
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
            // A slow database must not delay every command in a new group.
            // Cache a missing preference, never a timeout or a database error.
            let lookup = col.find_one(doc! { "chat_id": chat_id });
            if let Ok(Ok(row)) = tokio::time::timeout(std::time::Duration::from_secs(2), async { lookup.await }).await {
                let lang = row.as_ref().and_then(|r| r.get_str("lang").ok()).unwrap_or("en");
                return self.lang_cache.entry(chat_id).or_insert_with(|| lang.to_string()).clone();
            }
        }
        "en".to_string()
    }

    pub async fn set_lang(&self, chat_id: i64, lang: &str) -> Result<()> {
        // Persist first, cache second: on a DB error the cache keeps the
        // old language, so callers can alert + roll back cleanly.
        if let Some(col) = self.collection(collections::LANGUAGE) {
            let opts = UpdateOptions::builder().upsert(true).build();
            col.update_one(
                doc! { "chat_id": chat_id },
                doc! { "$set": { "lang": lang } },
            )
            .with_options(opts)
            .await?;
        }
        self.lang_cache.insert(chat_id, lang.to_string());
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
        self.persist(collections::ONOFFPER, doc! { "chat_id": chat_id }, doc! { "chat_id": chat_id, "audio_quality": quality });
    }

    pub fn get_video_quality(&self, chat_id: i64) -> String {
        self.video_quality_cache
            .get(&chat_id)
            .map(|v| v.clone())
            .unwrap_or_else(|| "HD_720p".to_string())
    }

    pub fn set_video_quality(&self, chat_id: i64, quality: &str) {
        self.video_quality_cache.insert(chat_id, quality.to_string());
        self.persist(collections::ONOFFPER, doc! { "chat_id": chat_id }, doc! { "chat_id": chat_id, "video_quality": quality });
    }

    pub fn is_direct_playmode(&self, chat_id: i64) -> bool {
        self.playmode_cache
            .get(&chat_id)
            .map(|v| v.as_str() == "Direct")
            .unwrap_or(true)
    }

    pub fn toggle_playmode(&self, chat_id: i64) -> bool {
        let next = !self.is_direct_playmode(chat_id);
        let mode = if next { "Direct" } else { "Inline" };
        self.playmode_cache.insert(chat_id, mode.into());
        self.persist(collections::PLAYMODE, doc! { "chat_id": chat_id }, doc! { "chat_id": chat_id, "mode": mode });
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
        let mode = if next { "Everyone" } else { "Admin" };
        self.playtype_cache.insert(chat_id, mode.into());
        self.persist(collections::PLAYTYPE, doc! { "chat_id": chat_id }, doc! { "chat_id": chat_id, "mode": mode });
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
        self.persist(collections::ADMIN_AUTH, doc! { "chat_id": chat_id }, doc! { "chat_id": chat_id, "nonadmin": next });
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
        self.persist(collections::CLEANMODE, doc! { "chat_id": chat_id }, doc! { "chat_id": chat_id, "enabled": next });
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
        self.persist(collections::COMMANDS, doc! { "chat_id": chat_id }, doc! { "chat_id": chat_id, "enabled": next });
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
        self.persist(collections::INSTANTPLAY, doc! { "chat_id": chat_id }, doc! { "chat_id": chat_id, "enabled": next });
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
        self.set_autoplay(chat_id, next);
        next
    }

    pub fn add_to_playlist(&self, user_id: u64, vidid: String, title: String) -> bool {
        let mut entry = self.playlists_cache.entry(user_id).or_default();
        if entry.iter().any(|(id, _)| id == &vidid) {
            return false;
        }
        entry.push((vidid.clone(), title.clone()));
        drop(entry);
        self.persist(
            collections::PLAYLIST,
            doc! { "user_id": user_id as i64, "vidid": &vidid },
            doc! { "user_id": user_id as i64, "vidid": vidid, "title": title },
        );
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
        if let Some(col) = self.collection(collections::MGMT_LOCKS) {
            let opts = UpdateOptions::builder().upsert(true).build();
            col.update_one(
                doc! { "chat_id": chat_id },
                doc! { "$set": { (lock_type): locked } },
            )
            .with_options(opts)
            .await?;
        }
        let mut entry = self.locks_cache.entry(chat_id).or_default();
        if locked {
            entry.insert(lock_type.to_string());
        } else {
            entry.remove(lock_type);
        }
        drop(entry);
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


    /// Fire-and-forget Mongo upsert for sync toggle-style setters.
    fn persist(&self, collection: &'static str, filter: Document, set: Document) {
        if self.db.is_none() {
            return;
        }
        let db = self.clone();
        tokio::spawn(async move {
            if let Some(col) = db.collection(collection) {
                let opts = UpdateOptions::builder().upsert(true).build();
                if let Err(e) = col
                    .update_one(filter, doc! { "$set": set })
                    .with_options(opts)
                    .await
                {
                    tracing::warn!("persist {collection} failed: {e}");
                }
            }
        });
    }

    pub fn set_autoplay(&self, chat_id: i64, enabled: bool) {
        self.autoplay_cache.insert(chat_id, enabled);
        self.persist(
            collections::AUTOPLAY,
            doc! { "chat_id": chat_id },
            doc! { "chat_id": chat_id, "autoplay": enabled },
        );
    }

    pub fn is_auth_user(&self, chat_id: i64, user_id: u64) -> bool {
        self.auth_users_cache
            .get(&chat_id)
            .map(|s| s.contains(&user_id))
            .unwrap_or(false)
    }

    pub async fn add_auth_user(&self, chat_id: i64, user_id: u64) -> Result<()> {
        self.auth_users_cache.entry(chat_id).or_default().insert(user_id);
        if let Some(col) = self.collection(collections::AUTH_USER) {
            let opts = UpdateOptions::builder().upsert(true).build();
            col.update_one(
                doc! { "chat_id": chat_id },
                doc! { "$addToSet": { "users": user_id as i64 } },
            )
            .with_options(opts)
            .await?;
        }
        Ok(())
    }

    pub async fn remove_auth_user(&self, chat_id: i64, user_id: u64) -> Result<()> {
        if let Some(mut set) = self.auth_users_cache.get_mut(&chat_id) {
            set.remove(&user_id);
        }
        if let Some(col) = self.collection(collections::AUTH_USER) {
            col.update_one(
                doc! { "chat_id": chat_id },
                doc! { "$pull": { "users": user_id as i64 } },
            )
            .await?;
        }
        Ok(())
    }

    pub fn is_blacklisted_chat(&self, chat_id: i64) -> bool {
        self.blacklisted_chats_cache.contains_key(&chat_id)
    }

    pub async fn blacklist_chat(&self, chat_id: i64) -> Result<()> {
        self.blacklisted_chats_cache.insert(chat_id, ());
        if let Some(col) = self.collection(collections::BLACKLIST_CHAT) {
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

    pub async fn unblacklist_chat(&self, chat_id: i64) -> Result<()> {
        self.blacklisted_chats_cache.remove(&chat_id);
        if let Some(col) = self.collection(collections::BLACKLIST_CHAT) {
            col.delete_one(doc! { "chat_id": chat_id }).await?;
        }
        Ok(())
    }

    pub fn private_chats_cache_contains(&self, chat_id: i64) -> bool {
        self.private_chats_cache.contains_key(&chat_id)
    }

    pub async fn authorize_chat(&self, chat_id: i64) -> Result<()> {
        self.private_chats_cache.insert(chat_id, ());
        if let Some(col) = self.collection(collections::PRIVATE_CHATS) {
            let opts = UpdateOptions::builder().upsert(true).build();
            col.update_one(doc! { "chat_id": chat_id }, doc! { "$set": { "chat_id": chat_id } })
                .with_options(opts).await?;
        }
        Ok(())
    }

    pub async fn unauthorize_chat(&self, chat_id: i64) -> Result<()> {
        self.private_chats_cache.remove(&chat_id);
        if let Some(col) = self.collection(collections::PRIVATE_CHATS) {
            col.delete_one(doc! { "chat_id": chat_id }).await?;
        }
        Ok(())
    }

    pub async fn remove_cmode(&self, chat_id: i64) -> Result<()> {
        self.cplay_cache.remove(&chat_id);
        if let Some(col) = self.collection(collections::CPLAYMODE) {
            col.delete_one(doc! { "chat_id": chat_id }).await?;
        }
        Ok(())
    }

    /// Hydrate in-memory caches from MongoDB at startup. Without this,
    /// sudoers/gbans/auth users/autoplay/channel-play/warns/locks/rules/
    /// notes/filters all silently reset on every restart.
    pub async fn load_caches(&self) {
        fn as_i64(v: Option<&Bson>) -> Option<i64> {
            match v {
                Some(Bson::Int64(n)) => Some(*n),
                Some(Bson::Int32(n)) => Some(*n as i64),
                Some(Bson::Double(n)) => Some(*n as i64),
                _ => None,
            }
        }
        async fn docs(db: &Database, name: &str) -> Vec<Document> {
            let Some(col) = db.collection(name) else { return Vec::new() };
            let Ok(mut cursor) = col.find(doc! {}).await else { return Vec::new() };
            let mut out = Vec::new();
            while let Ok(Some(d)) = cursor.try_next().await {
                out.push(d);
                if out.len() >= 100_000 { break; }
            }
            out
        }

        for d in docs(self, collections::SUDOERS).await {
            if let Ok(arr) = d.get_array("sudoers") {
                for v in arr {
                    if let Some(id) = as_i64(Some(v)) {
                        if id > 0 { self.sudoers_cache.insert(id as u64, ()); }
                    }
                }
            }
        }
        for d in docs(self, collections::GBAN).await {
            if let Some(id) = as_i64(d.get("user_id")) {
                if id > 0 { self.gbanned_cache.insert(id as u64, ()); }
            }
        }
        for d in docs(self, collections::BLOCKED_USERS).await {
            if let Some(id) = as_i64(d.get("user_id")) {
                if id > 0 { self.blocked_cache.insert(id as u64, ()); }
            }
        }
        for d in docs(self, collections::BLACKLIST_CHAT).await {
            if let Some(id) = as_i64(d.get("chat_id")) {
                self.blacklisted_chats_cache.insert(id, ());
            }
        }
        for d in docs(self, collections::PRIVATE_CHATS).await {
            if let Some(id) = as_i64(d.get("chat_id")) {
                self.private_chats_cache.insert(id, ());
            }
        }
        for d in docs(self, collections::AUTH_USER).await {
            if let Some(chat_id) = as_i64(d.get("chat_id")) {
                let mut set = HashSet::new();
                if let Ok(arr) = d.get_array("users") {
                    for v in arr {
                        if let Some(id) = as_i64(Some(v)) {
                            if id > 0 { set.insert(id as u64); }
                        }
                    }
                }
                if let Some(id) = as_i64(d.get("user_id")) {
                    if id > 0 { set.insert(id as u64); }
                }
                if !set.is_empty() { self.auth_users_cache.insert(chat_id, set); }
            }
        }
        for d in docs(self, collections::AUTOPLAY).await {
            if let Some(chat_id) = as_i64(d.get("chat_id")) {
                let on = d.get_bool("autoplay").unwrap_or_else(|_| d.get_bool("enabled").unwrap_or(false));
                self.autoplay_cache.insert(chat_id, on);
            }
        }
        for d in docs(self, collections::CPLAYMODE).await {
            if let (Some(chat_id), Some(mode)) = (as_i64(d.get("chat_id")), as_i64(d.get("mode"))) {
                self.cplay_cache.insert(chat_id, mode);
            }
        }
        for d in docs(self, collections::LANGUAGE).await {
            if let (Some(chat_id), Ok(lang)) = (as_i64(d.get("chat_id")), d.get_str("lang")) {
                self.lang_cache.insert(chat_id, lang.to_string());
            }
        }
        // Generic per-chat settings written by persist()
        for d in docs(self, collections::PLAYMODE).await {
            if let (Some(c), Ok(v)) = (as_i64(d.get("chat_id")), d.get_str("mode")) {
                self.playmode_cache.insert(c, v.to_string());
            }
        }
        for d in docs(self, collections::PLAYTYPE).await {
            if let (Some(c), Ok(v)) = (as_i64(d.get("chat_id")), d.get_str("mode")) {
                self.playtype_cache.insert(c, v.to_string());
            }
        }
        for d in docs(self, collections::ADMIN_AUTH).await {
            if let Some(c) = as_i64(d.get("chat_id")) {
                self.nonadmin_cache.insert(c, d.get_bool("nonadmin").unwrap_or(false));
            }
        }
        for d in docs(self, collections::CLEANMODE).await {
            if let Some(c) = as_i64(d.get("chat_id")) {
                self.cleanmode_cache.insert(c, d.get_bool("enabled").unwrap_or(false));
            }
        }
        for d in docs(self, collections::COMMANDS).await {
            if let Some(c) = as_i64(d.get("chat_id")) {
                self.commanddelete_cache.insert(c, d.get_bool("enabled").unwrap_or(false));
            }
        }
        for d in docs(self, collections::INSTANTPLAY).await {
            if let Some(c) = as_i64(d.get("chat_id")) {
                self.instant_play_cache.insert(c, d.get_bool("enabled").unwrap_or(true));
            }
        }
        for d in docs(self, collections::ONOFFPER).await {
            if let Some(c) = as_i64(d.get("chat_id")) {
                if let Ok(q) = d.get_str("audio_quality") {
                    self.audio_quality_cache.insert(c, q.to_string());
                }
                if let Ok(q) = d.get_str("video_quality") {
                    self.video_quality_cache.insert(c, q.to_string());
                }
            }
        }
        for d in docs(self, collections::MGMT_WARNS).await {
            if let (Some(c), Some(u)) = (as_i64(d.get("chat_id")), as_i64(d.get("user_id"))) {
                if u > 0 {
                    let reasons: Vec<String> = d
                        .get_array("reasons")
                        .map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect())
                        .unwrap_or_default();
                    if !reasons.is_empty() {
                        self.warns_cache.insert((c, u as u64), reasons);
                    }
                }
            }
        }
        for d in docs(self, collections::MGMT_LOCKS).await {
            if let Some(c) = as_i64(d.get("chat_id")) {
                let mut set = HashSet::new();
                for (k, v) in d.iter() {
                    if k != "chat_id" && k != "_id" && v.as_bool() == Some(true) {
                        set.insert(k.clone());
                    }
                }
                if !set.is_empty() { self.locks_cache.insert(c, set); }
            }
        }
        for d in docs(self, collections::MGMT_RULES).await {
            if let (Some(c), Ok(r)) = (as_i64(d.get("chat_id")), d.get_str("rules")) {
                self.rules_cache.insert(c, r.to_string());
            }
        }
        for d in docs(self, collections::MGMT_NOTES).await {
            if let (Some(c), Ok(n), Ok(content)) =
                (as_i64(d.get("chat_id")), d.get_str("name"), d.get_str("content"))
            {
                self.notes_cache.insert((c, n.to_ascii_lowercase()), content.to_string());
            }
        }
        for d in docs(self, collections::MGMT_FILTERS).await {
            if let (Some(c), Ok(t), Ok(r)) =
                (as_i64(d.get("chat_id")), d.get_str("trigger"), d.get_str("reply"))
            {
                self.filters_cache.insert((c, t.to_ascii_lowercase()), r.to_string());
            }
        }
        for d in docs(self, collections::PLAYLIST).await {
            if let (Some(u), Ok(vid), Ok(title)) =
                (as_i64(d.get("user_id")), d.get_str("vidid"), d.get_str("title"))
            {
                if u > 0 {
                    self.playlists_cache
                        .entry(u as u64)
                        .or_default()
                        .push((vid.to_string(), title.to_string()));
                }
            }
        }

        for d in docs(self, collections::MGMT_SETTINGS).await {
            if let (Some(c), Ok(k), Ok(v)) = (as_i64(d.get("chat_id")), d.get_str("key"), d.get_str("value")) {
                self.settings_cache.insert((c, k.to_string()), v.to_string());
                if c == 0 {
                    if let Some(name) = k.strip_prefix("var:") {
                        self.vars_cache.insert(name.to_string(), v.to_string());
                    }
                }
            }
        }
        for d in docs(self, collections::MGMT_APPROVE).await {
            if let (Some(c), Some(u)) = (as_i64(d.get("chat_id")), as_i64(d.get("user_id"))) {
                if u > 0 && d.get_bool("approved").unwrap_or(true) {
                    self.approved_cache.entry(c).or_default().insert(u as u64);
                }
            }
        }
        for d in docs(self, collections::MGMT_BLACKLISTS).await {
            if let Some(c) = as_i64(d.get("chat_id")) {
                if let Ok(arr) = d.get_array("words") {
                    let set: HashSet<String> = arr.iter().filter_map(|v| v.as_str().map(|s| s.to_ascii_lowercase())).collect();
                    if !set.is_empty() { self.blacklist_words_cache.insert(c, set); }
                }
            }
        }
        // Maintenance flag persists across restarts (global setting).
        if self.setting_bool(0, "maintenance", false) {
            self.maintenance_mode.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        tracing::info!(
            "DB caches loaded: {} sudoers, {} gbanned, {} auth chats, {} autoplay chats",
            self.sudoers_cache.len(),
            self.gbanned_cache.len(),
            self.auth_users_cache.len(),
            self.autoplay_cache.len()
        );
    }


    // ── Generic per-chat settings KV (mgmt_settings) ─────────────────────
    pub fn get_setting(&self, chat_id: i64, key: &str) -> Option<String> {
        self.settings_cache.get(&(chat_id, key.to_string())).map(|v| v.clone())
    }
    pub fn setting_bool(&self, chat_id: i64, key: &str, default: bool) -> bool {
        match self.get_setting(chat_id, key).as_deref() {
            Some("1") | Some("true") | Some("on") | Some("yes") => true,
            Some("0") | Some("false") | Some("off") | Some("no") => false,
            _ => default,
        }
    }
    pub fn setting_i64(&self, chat_id: i64, key: &str, default: i64) -> i64 {
        self.get_setting(chat_id, key).and_then(|v| v.parse().ok()).unwrap_or(default)
    }
    pub fn set_setting(&self, chat_id: i64, key: &str, value: &str) {
        self.settings_cache.insert((chat_id, key.to_string()), value.to_string());
        self.persist(collections::MGMT_SETTINGS,
            doc! { "chat_id": chat_id, "key": key },
            doc! { "chat_id": chat_id, "key": key, "value": value });
    }
    pub fn del_setting(&self, chat_id: i64, key: &str) {
        self.settings_cache.remove(&(chat_id, key.to_string()));
        if self.db.is_some() {
            let db = self.clone(); let key = key.to_string();
            tokio::spawn(async move {
                if let Some(col) = db.collection(collections::MGMT_SETTINGS) {
                    let _ = col.delete_one(doc! { "chat_id": chat_id, "key": key }).await;
                }
            });
        }
    }
    pub fn chat_settings(&self, chat_id: i64) -> Vec<(String, String)> {
        self.settings_cache.iter().filter(|e| e.key().0 == chat_id)
            .map(|e| (e.key().1.clone(), e.value().clone())).collect()
    }
    pub fn get_var(&self, name: &str) -> Option<String> {
        self.vars_cache.get(&name.to_ascii_uppercase()).map(|v| v.clone())
    }
    pub fn set_var(&self, name: &str, value: &str) {
        let name = name.to_ascii_uppercase();
        self.vars_cache.insert(name.clone(), value.to_string());
        self.set_setting(0, &format!("var:{name}"), value);
    }
    pub fn del_var(&self, name: &str) -> bool {
        let name = name.to_ascii_uppercase();
        let had = self.vars_cache.remove(&name).is_some();
        self.del_setting(0, &format!("var:{name}"));
        had
    }

    // ── Notes / filters / approved / blacklist-words / playlist helpers ──
    pub fn list_notes(&self, chat_id: i64) -> Vec<String> {
        let mut v: Vec<String> = self.notes_cache.iter()
            .filter(|e| e.key().0 == chat_id).map(|e| e.key().1.clone()).collect();
        v.sort(); v
    }
    pub fn get_note(&self, chat_id: i64, name: &str) -> Option<String> {
        self.notes_cache.get(&(chat_id, name.to_ascii_lowercase())).map(|v| v.clone())
    }
    pub async fn delete_note(&self, chat_id: i64, name: &str) -> bool {
        let key = name.to_ascii_lowercase();
        let had = self.notes_cache.remove(&(chat_id, key.clone())).is_some();
        if let Some(col) = self.collection(collections::MGMT_NOTES) {
            let _ = col.delete_one(doc! { "chat_id": chat_id, "name": &key }).await;
        }
        had
    }
    pub async fn clear_notes(&self, chat_id: i64) -> usize {
        let names = self.list_notes(chat_id);
        for n in &names { self.delete_note(chat_id, n).await; }
        names.len()
    }
    pub fn list_filters(&self, chat_id: i64) -> Vec<String> {
        let mut v: Vec<String> = self.filters_cache.iter()
            .filter(|e| e.key().0 == chat_id).map(|e| e.key().1.clone()).collect();
        v.sort(); v
    }
    pub async fn delete_filter(&self, chat_id: i64, trigger: &str) -> bool {
        let key = trigger.to_ascii_lowercase();
        let had = self.filters_cache.remove(&(chat_id, key.clone())).is_some();
        if let Some(col) = self.collection(collections::MGMT_FILTERS) {
            let _ = col.delete_one(doc! { "chat_id": chat_id, "trigger": &key }).await;
        }
        had
    }
    pub async fn clear_filters(&self, chat_id: i64) -> usize {
        let names = self.list_filters(chat_id);
        for n in &names { self.delete_filter(chat_id, n).await; }
        names.len()
    }
    pub fn is_approved(&self, chat_id: i64, user_id: u64) -> bool {
        self.approved_cache.get(&chat_id).map(|s| s.contains(&user_id)).unwrap_or(false)
    }
    pub fn set_approved(&self, chat_id: i64, user_id: u64, approved: bool) {
        if approved {
            self.approved_cache.entry(chat_id).or_default().insert(user_id);
        } else if let Some(mut set) = self.approved_cache.get_mut(&chat_id) {
            set.remove(&user_id);
        }
        self.persist(collections::MGMT_APPROVE,
            doc! { "chat_id": chat_id, "user_id": user_id as i64 },
            doc! { "chat_id": chat_id, "user_id": user_id as i64, "approved": approved });
    }
    pub fn approved_users(&self, chat_id: i64) -> Vec<u64> {
        self.approved_cache.get(&chat_id).map(|s| s.iter().copied().collect()).unwrap_or_default()
    }
    pub fn clear_approved(&self, chat_id: i64) -> usize {
        let users = self.approved_users(chat_id);
        for u in &users { self.set_approved(chat_id, *u, false); }
        users.len()
    }
    pub fn blacklist_words(&self, chat_id: i64) -> Vec<String> {
        let mut v: Vec<String> = self.blacklist_words_cache.get(&chat_id)
            .map(|s| s.iter().cloned().collect()).unwrap_or_default();
        v.sort(); v
    }
    pub fn add_blacklist_words(&self, chat_id: i64, words: &[String]) -> usize {
        let mut entry = self.blacklist_words_cache.entry(chat_id).or_default();
        let mut added = 0;
        for w in words { if entry.insert(w.to_ascii_lowercase()) { added += 1; } }
        let all: Vec<String> = entry.iter().cloned().collect();
        drop(entry);
        self.persist(collections::MGMT_BLACKLISTS,
            doc! { "chat_id": chat_id },
            doc! { "chat_id": chat_id, "words": all });
        added
    }
    pub fn remove_blacklist_words(&self, chat_id: i64, words: &[String]) -> usize {
        let mut removed = 0;
        if let Some(mut entry) = self.blacklist_words_cache.get_mut(&chat_id) {
            for w in words { if entry.remove(&w.to_ascii_lowercase()) { removed += 1; } }
            let all: Vec<String> = entry.iter().cloned().collect();
            drop(entry);
            self.persist(collections::MGMT_BLACKLISTS,
                doc! { "chat_id": chat_id },
                doc! { "chat_id": chat_id, "words": all });
        }
        removed
    }
    pub fn get_playlist(&self, user_id: u64) -> Vec<(String, String)> {
        self.playlists_cache.get(&user_id).map(|v| v.clone()).unwrap_or_default()
    }
    pub async fn remove_from_playlist(&self, user_id: u64, vidid: &str) -> bool {
        let mut had = false;
        if let Some(mut entry) = self.playlists_cache.get_mut(&user_id) {
            let before = entry.len();
            entry.retain(|(id, _)| id != vidid);
            had = entry.len() != before;
        }
        if had {
            if let Some(col) = self.collection(collections::PLAYLIST) {
                let _ = col.delete_one(doc! { "user_id": user_id as i64, "vidid": vidid }).await;
            }
        }
        had
    }
    pub async fn clear_playlist(&self, user_id: u64) -> usize {
        let n = self.get_playlist(user_id).len();
        self.playlists_cache.remove(&user_id);
        if let Some(col) = self.collection(collections::PLAYLIST) {
            let _ = col.delete_many(doc! { "user_id": user_id as i64 }).await;
        }
        n
    }

    /// Record a played track for /hot, /topplayed and stats (playstats).
    pub fn record_play(&self, chat_id: i64, user_id: u64, vidid: &str, title: &str) {
        if self.db.is_none() { return; }
        let db = self.clone();
        let (vidid, title) = (vidid.to_string(), title.to_string());
        tokio::spawn(async move {
            let opts = UpdateOptions::builder().upsert(true).build();
            if let Some(col) = db.collection(collections::PLAY_STATS) {
                let _ = col.update_one(
                    doc! { "chat_id": chat_id, "vidid": &vidid },
                    doc! { "$inc": { "count": 1 }, "$set": { "title": &title, "chat_id": chat_id, "vidid": &vidid } },
                ).with_options(opts.clone()).await;
            }
            if let Some(col) = db.collection(collections::CHAT_STATS) {
                let _ = col.update_one(
                    doc! { "chat_id": chat_id },
                    doc! { "$inc": { "plays": 1 }, "$set": { "chat_id": chat_id } },
                ).with_options(opts.clone()).await;
            }
            if user_id > 0 {
                if let Some(col) = db.collection(collections::USER_STATS) {
                    let _ = col.update_one(
                        doc! { "user_id": user_id as i64 },
                        doc! { "$inc": { "plays": 1 }, "$set": { "user_id": user_id as i64 } },
                    ).with_options(opts).await;
                }
            }
        });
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
