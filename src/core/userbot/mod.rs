//! Multi-Assistant Userbot Manager & Pyrogram v2 / Kurigram `STRING_SESSIONS` Decoder.
//!
//! Decodes existing Pyrogram v2 Base64 string sessions natively in pure Rust
//! (`>BI?256sQ?` big-endian layout: `dc_id`, `api_id`, `test_mode`, `auth_key[256]`,
//! `user_id`, `is_bot`) without any Python dependency.

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use dashmap::DashMap;
use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;
use std::sync::Arc;
use thiserror::Error;
use tracing::{info, warn};

#[derive(Debug, Error)]
pub enum SessionError {
    #[error("invalid base64 in Pyrogram string session: {0}")]
    InvalidBase64(#[from] base64::DecodeError),
    #[error("unexpected Pyrogram session payload length: {0} bytes (expected 271 for v2 or 267 for v1)")]
    InvalidLength(usize),
}

/// Decoded MTProto credentials extracted from a Pyrogram v2 / Kurigram string session.
#[derive(Clone)]
pub struct DecodedPyrogramSession {
    pub dc_id: u8,
    pub api_id: u32,
    pub test_mode: bool,
    pub auth_key: [u8; 256],
    pub user_id: u64,
    pub is_bot: bool,
}

impl fmt::Debug for DecodedPyrogramSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DecodedPyrogramSession")
            .field("dc_id", &self.dc_id)
            .field("api_id", &self.api_id)
            .field("test_mode", &self.test_mode)
            .field("auth_key", &"[REDACTED 256B]")
            .field("user_id", &self.user_id)
            .field("is_bot", &self.is_bot)
            .finish()
    }
}

/// Decode a Pyrogram v2 / Kurigram URL-safe Base64 string session into raw MTProto fields.
pub fn decode_pyrogram_session(session_str: &str) -> Result<DecodedPyrogramSession, SessionError> {
    let trimmed = session_str.trim().trim_end_matches('=');
    let raw = URL_SAFE_NO_PAD.decode(trimmed)?;

    // Pyrogram v2 layout: >BI?256sQ? = 1 + 4 + 1 + 256 + 8 + 1 = 271 bytes
    if raw.len() == 271 {
        let dc_id = raw[0];
        let api_id = u32::from_be_bytes([raw[1], raw[2], raw[3], raw[4]]);
        let test_mode = raw[5] != 0;
        let mut auth_key = [0u8; 256];
        auth_key.copy_from_slice(&raw[6..262]);
        let user_id = u64::from_be_bytes([
            raw[262], raw[263], raw[264], raw[265], raw[266], raw[267], raw[268], raw[269],
        ]);
        let is_bot = raw[270] != 0;
        return Ok(DecodedPyrogramSession {
            dc_id,
            api_id,
            test_mode,
            auth_key,
            user_id,
            is_bot,
        });
    }

    // Pyrogram v1 legacy layout: >BI?256sI? = 267 bytes
    if raw.len() == 267 {
        let dc_id = raw[0];
        let api_id = u32::from_be_bytes([raw[1], raw[2], raw[3], raw[4]]);
        let test_mode = raw[5] != 0;
        let mut auth_key = [0u8; 256];
        auth_key.copy_from_slice(&raw[6..262]);
        let user_id = u32::from_be_bytes([raw[262], raw[263], raw[264], raw[265]]) as u64;
        let is_bot = raw[266] != 0;
        return Ok(DecodedPyrogramSession {
            dc_id,
            api_id,
            test_mode,
            auth_key,
            user_id,
            is_bot,
        });
    }

    Err(SessionError::InvalidLength(raw.len()))
}

#[derive(Debug)]
pub struct AssistantInstance {
    pub index: usize,
    pub session: Option<DecodedPyrogramSession>,
    /// True ONLY after MTProto connect + authorization check succeed.
    /// (Previously true right after decoding, so a dead/revoked session
    /// looked healthy and every /play failed silently in the VC join.)
    pub healthy: AtomicBool,
    pub active_calls: AtomicUsize,
    /// Real Telegram user id, confirmed via get_me() after connecting.
    pub user_id: AtomicU64,
}

/// Manages multiple Telegram assistant userbots, sticky chat assignment, and automatic failover.
#[derive(Clone)]
pub struct AssistantManager {
    assistants: Arc<Vec<Arc<AssistantInstance>>>,
    chat_assignments: Arc<DashMap<i64, usize>>,
    next_rr: Arc<AtomicUsize>,
    #[cfg(feature = "mtproto")]
    clients: Arc<DashMap<usize, ferogram::Client>>,
    #[cfg(feature = "mtproto")]
    shutdowns: Arc<DashMap<usize, ferogram::ShutdownToken>>,
}

impl AssistantManager {
    pub fn from_sessions(sessions: &[String]) -> Self {
        let mut list = Vec::with_capacity(sessions.len());
        for (i, raw) in sessions.iter().enumerate() {
            let idx = i + 1;
            match decode_pyrogram_session(raw) {
                Ok(decoded) => {
                    info!(
                        "Decoded Assistant #{idx}: DC {} | user_id={} | test_mode={}",
                        decoded.dc_id, decoded.user_id, decoded.test_mode
                    );
                    let uid = decoded.user_id;
                    let is_bot = decoded.is_bot;
                    if is_bot {
                        warn!("Assistant #{idx} session belongs to a BOT account — bots cannot stream in voice chats, use a user account session");
                    }
                    list.push(Arc::new(AssistantInstance {
                        index: idx,
                        session: Some(decoded),
                        healthy: AtomicBool::new(false),
                        active_calls: AtomicUsize::new(0),
                        user_id: AtomicU64::new(uid),
                    }));
                }
                Err(e) => {
                    warn!("Assistant #{idx} session could not be decoded as Pyrogram v1/v2 ({e}); registered as raw token slot");
                    list.push(Arc::new(AssistantInstance {
                        index: idx,
                        session: None,
                        healthy: AtomicBool::new(false),
                        active_calls: AtomicUsize::new(0),
                        user_id: AtomicU64::new(0),
                    }));
                }
            }
        }

        Self {
            assistants: Arc::new(list),
            chat_assignments: Arc::new(DashMap::new()),
            next_rr: Arc::new(AtomicUsize::new(0)),
            #[cfg(feature = "mtproto")]
            clients: Arc::new(DashMap::new()),
            #[cfg(feature = "mtproto")]
            shutdowns: Arc::new(DashMap::new()),
        }
    }


    /// Connect all decoded Pyrogram v2 / Kurigram assistants to Telegram MTProto via `ferogram`.
    #[cfg(feature = "mtproto")]
    pub async fn connect_all(&self, api_id: u32, api_hash: &str) {
        for inst in self.assistants.iter() {
            let Some(ref decoded) = inst.session else {
                continue;
            };
            let dc_addr = match (decoded.dc_id, decoded.test_mode) {
                (1, false) => "149.154.175.53:443",
                (2, false) => "149.154.167.51:443",
                (3, false) => "149.154.175.100:443",
                (4, false) => "149.154.167.91:443",
                (5, false) => "91.108.56.130:443",
                (1, true) => "149.154.175.10:443",
                (2, true) => "149.154.167.40:443",
                (3, true) => "149.154.175.117:443",
                _ => "149.154.167.51:443",
            };
            let backend = Arc::new(ferogram::InMemoryBackend::new());
            let persisted = ferogram_session::PersistedSession {
                home_dc_id: decoded.dc_id as i32,
                dcs: vec![ferogram::DcEntry {
                    dc_id: decoded.dc_id as i32,
                    addr: dc_addr.to_string(),
                    auth_key: Some(decoded.auth_key),
                    first_salt: 0,
                    time_offset: 0,
                    flags: ferogram::DcFlags::NONE,
                }],
                ..Default::default()
            };
            let _ = ferogram::SessionBackend::save(backend.as_ref(), &persisted);

            if decoded.is_bot {
                inst.healthy.store(false, Ordering::SeqCst);
                continue;
            }
            let effective_api_id = if api_id > 0 { api_id } else { decoded.api_id };
            // Hard timeouts: one dead session must not hang startup forever.
            let connect_fut = ferogram::Client::builder()
                .api_id(effective_api_id as i32)
                .api_hash(api_hash)
                .session_backend(backend)
                // Drain task (below) consumes instantly, so the default
                // 2048-slot update queue is wasted RAM per assistant.
                .update_queue_capacity(256)
                .connect();
            match tokio::time::timeout(Duration::from_secs(30), connect_fut).await {
                Ok(Ok((client, shutdown))) => {
                    // Connecting a socket is NOT authorization. A revoked /
                    // expired string session connects fine and then fails
                    // every VC join — verify with get_me() before marking
                    // this assistant healthy.
                    match tokio::time::timeout(Duration::from_secs(15), client.get_me()).await {
                        Ok(Ok(me)) => {
                            let real_id = me.id.max(0) as u64;
                            if real_id != 0 {
                                inst.user_id.store(real_id, Ordering::SeqCst);
                            }
                            info!(
                                "Assistant #{} authorized on Telegram MTProto (DC {}, user_id={})",
                                inst.index, decoded.dc_id, inst.user_id.load(Ordering::Relaxed)
                            );
                            self.shutdowns.insert(inst.index, shutdown);
                            // BACKPRESSURE fix: ferogram queues every MTProto
                            // update (all messages/typing/VC events in every
                            // group the assistant sits in) into a bounded
                            // channel. With no consumer it fills up and then
                            // drops + warns on every update forever
                            // ("update channel is full; dropping update").
                            // No feature consumes assistant updates yet (bot
                            // commands come via teloxide, voice events via
                            // tgcalls), so drain and discard. This task is
                            // the ONE allowed stream_updates() consumer per
                            // client — a future real handler must replace
                            // this loop, not add a second consumer. The
                            // stream ends (None) on disconnect, so no
                            // separate cancellation is needed.
                            let drain_client = client.clone();
                            let drain_index = inst.index;
                            tokio::spawn(async move {
                                let mut stream = drain_client.stream_updates();
                                while stream.next().await.is_some() {
                                    // Discard: see comment above.
                                }
                                info!(
                                    "Assistant #{drain_index} update drain ended (disconnected)"
                                );
                            });
                            self.clients.insert(inst.index, client);
                            inst.healthy.store(true, Ordering::SeqCst);
                        }
                        Ok(Err(e)) => {
                            warn!("Assistant #{} session NOT authorized ({e}) — string session is revoked/expired, generate a new one", inst.index);
                            inst.healthy.store(false, Ordering::SeqCst);
                        }
                        Err(_) => {
                            warn!("Assistant #{} authorization check timed out", inst.index);
                            inst.healthy.store(false, Ordering::SeqCst);
                        }
                    }
                }
                Ok(Err(e)) => {
                    warn!("Assistant #{} MTProto connect failed: {e}", inst.index);
                    inst.healthy.store(false, Ordering::SeqCst);
                }
                Err(_) => {
                    warn!("Assistant #{} MTProto connect timed out after 30s", inst.index);
                    inst.healthy.store(false, Ordering::SeqCst);
                }
            }
        }
    }

    #[cfg(not(feature = "mtproto"))]
    pub async fn connect_all(&self, _api_id: u32, _api_hash: &str) {
        warn!("Built without `--features mtproto`; assistants cannot connect to Telegram MTProto");
    }

    #[cfg(feature = "mtproto")]
    pub fn get_client(&self, assistant_index: usize) -> Option<ferogram::Client> {
        self.clients.get(&assistant_index).map(|c| c.value().clone())
    }

    pub fn count(&self) -> usize {
        self.assistants.len()
    }

    pub fn total_count(&self) -> usize {
        self.assistants.len()
    }

    pub fn healthy_count(&self) -> usize {
        self.assistants
            .iter()
            .filter(|a| a.healthy.load(Ordering::Relaxed))
            .count()
    }

    /// Assign or return the sticky healthy assistant for `chat_id`, failing over if unhealthy.
    pub fn assign_for_chat(&self, chat_id: i64) -> Option<Arc<AssistantInstance>> {
        if self.assistants.is_empty() {
            return None;
        }
        if let Some(existing_idx) = self.chat_assignments.get(&chat_id) {
            if let Some(inst) = self.assistants.get(*existing_idx) {
                if inst.healthy.load(Ordering::Relaxed) {
                    return Some(Arc::clone(inst));
                }
            }
        }
        // Round-robin over healthy assistants
        let len = self.assistants.len();
        for _ in 0..len {
            let slot = self.next_rr.fetch_add(1, Ordering::Relaxed) % len;
            let inst = &self.assistants[slot];
            if inst.healthy.load(Ordering::Relaxed) {
                self.chat_assignments.insert(chat_id, slot);
                return Some(Arc::clone(inst));
            }
        }
        None
    }

    /// Is this assistant actually connected to MTProto right now?
    pub fn is_connected(&self, index: usize) -> bool {
        #[cfg(feature = "mtproto")]
        {
            self.clients.contains_key(&index)
        }
        #[cfg(not(feature = "mtproto"))]
        {
            let _ = index;
            false
        }
    }

    /// Telegram user id of an assistant (0 if unknown).
    pub fn assistant_user_id(&self, index: usize) -> u64 {
        self.assistants
            .iter()
            .find(|a| a.index == index)
            .map(|a| a.user_id.load(Ordering::Relaxed))
            .unwrap_or(0)
    }

    pub fn get_instance(&self, index: usize) -> Option<Arc<AssistantInstance>> {
        self.assistants.iter().find(|a| a.index == index).cloned()
    }

    /// Make the assistant join a group via an invite link exported by the bot.
    /// This step was completely missing: the assistant was never added to the
    /// group, so the voice-chat join always failed for new groups.
    pub async fn join_group_via_invite(
        &self,
        index: usize,
        invite_link: &str,
    ) -> anyhow::Result<()> {
        #[cfg(feature = "mtproto")]
        {
            let client = self.get_client(index).ok_or_else(|| {
                anyhow::anyhow!("Assistant #{index} is not connected to Telegram MTProto")
            })?;
            match tokio::time::timeout(Duration::from_secs(30), client.join_link(invite_link)).await {
                Ok(Ok(Some(_))) => Ok(()),
                Ok(Ok(None)) => Err(anyhow::anyhow!(
                    "assistant join needs a WebView/approval flow (join-request group?) — add the assistant manually"
                )),
                Ok(Err(e)) => {
                    let msg = e.to_string();
                    // Already a member is success for our purposes.
                    if msg.contains("USER_ALREADY_PARTICIPANT") || msg.contains("already") {
                        Ok(())
                    } else {
                        Err(anyhow::anyhow!("assistant could not join group: {msg}"))
                    }
                }
                Err(_) => Err(anyhow::anyhow!("assistant group join timed out")),
            }
        }
        #[cfg(not(feature = "mtproto"))]
        {
            let _ = (index, invite_link);
            Err(anyhow::anyhow!(
                "built without voice support (--features voice-native); assistant cannot join"
            ))
        }
    }

    /// Join a public group/channel by username via channels.joinChannel.
    /// join_link only imports invite hashes: handing it a t.me/<username>
    /// link made it treat the username as an invite hash and fail.
    pub async fn join_public_chat(&self, index: usize, username: &str) -> anyhow::Result<()> {
        #[cfg(feature = "mtproto")]
        {
            let client = self.get_client(index).ok_or_else(|| {
                anyhow::anyhow!("Assistant #{index} is not connected to Telegram MTProto")
            })?;
            match tokio::time::timeout(Duration::from_secs(30), client.join_chat(username)).await {
                Ok(Ok(())) => Ok(()),
                Ok(Err(e)) => {
                    let msg = e.to_string();
                    if msg.contains("USER_ALREADY_PARTICIPANT") || msg.contains("already") {
                        Ok(())
                    } else {
                        Err(anyhow::anyhow!("assistant could not join group: {msg}"))
                    }
                }
                Err(_) => Err(anyhow::anyhow!("assistant group join timed out")),
            }
        }
        #[cfg(not(feature = "mtproto"))]
        {
            let _ = (index, username);
            Err(anyhow::anyhow!(
                "built without voice support (--features voice-native); assistant cannot join"
            ))
        }
    }

    /// Inspect an invite link from the assistant's side without joining.
    /// Diagnostic for fresh links surfacing as INVITE_HASH_EXPIRED on
    /// import: tells whether the hash is already dead at check time
    /// (link creation problem) or only dies on import (account/chat
    /// restriction). Returns only the result variant name, no chat data.
    pub async fn check_invite_link(&self, index: usize, invite_link: &str) -> anyhow::Result<String> {
        #[cfg(feature = "mtproto")]
        {
            let client = self.get_client(index).ok_or_else(|| {
                anyhow::anyhow!("Assistant #{index} is not connected to Telegram MTProto")
            })?;
            match tokio::time::timeout(Duration::from_secs(30), client.check_invite(invite_link)).await {
                Ok(Ok(invite)) => {
                    let dbg = format!("{invite:?}");
                    let variant = dbg
                        .split(['(', '{', ' '])
                        .next()
                        .unwrap_or("unknown")
                        .to_string();
                    Ok(variant)
                }
                Ok(Err(e)) => Err(anyhow::anyhow!("{e}")),
                Err(_) => Err(anyhow::anyhow!("assistant invite check timed out")),
            }
        }
        #[cfg(not(feature = "mtproto"))]
        {
            let _ = (index, invite_link);
            Err(anyhow::anyhow!(
                "built without voice support (--features voice-native); assistant cannot join"
            ))
        }
    }

    pub fn mark_unhealthy(&self, index: usize) {
        if let Some(inst) = self.assistants.iter().find(|a| a.index == index) {
            inst.healthy.store(false, Ordering::Relaxed);
        }
    }

    pub fn mark_healthy(&self, index: usize) {
        if let Some(inst) = self.assistants.iter().find(|a| a.index == index) {
            inst.healthy.store(true, Ordering::Relaxed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_fake_pyrogram_v2(dc_id: u8, api_id: u32, user_id: u64) -> String {
        let mut buf = Vec::with_capacity(271);
        buf.push(dc_id);
        buf.extend_from_slice(&api_id.to_be_bytes());
        buf.push(0u8); // test_mode = false
        buf.extend_from_slice(&[0xABu8; 256]); // auth_key
        buf.extend_from_slice(&user_id.to_be_bytes());
        buf.push(0u8); // is_bot = false
        URL_SAFE_NO_PAD.encode(&buf)
    }

    #[test]
    fn decodes_pyrogram_v2_and_handles_failover() {
        let s1 = make_fake_pyrogram_v2(5, 123456, 777001);
        let s2 = make_fake_pyrogram_v2(2, 123456, 777002);

        let dec = decode_pyrogram_session(&s1).unwrap();
        assert_eq!(dec.dc_id, 5);
        assert_eq!(dec.api_id, 123456);
        assert_eq!(dec.user_id, 777001);
        assert!(!format!("{dec:?}").contains("171"));

        let mgr = AssistantManager::from_sessions(&[s1, s2]);
        // Decoded != connected: nothing is healthy until connect_all verifies.
        assert_eq!(mgr.healthy_count(), 0);
        assert!(mgr.assign_for_chat(-1001).is_none());
        mgr.mark_healthy(1);
        mgr.mark_healthy(2);
        assert_eq!(mgr.healthy_count(), 2);
        let a1 = mgr.assign_for_chat(-1001).unwrap();
        assert_eq!(a1.index, 1);

        // Simulate failure on assistant #1 -> automatic failover to #2
        mgr.mark_unhealthy(1);
        let a2 = mgr.assign_for_chat(-1001).unwrap();
        assert_eq!(a2.index, 2);
    }
}
