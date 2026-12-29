//! Telegram Voice Chat & FFmpeg Streaming Engine.
//!
//! Reimplements `AoiMusic/core/call.py` with:
//! - Concurrent multi-group call state tracking
//! - Local-first media caching + FFmpeg audio/video streaming & seeking
//! - Pause, resume, mute, unmute, seek, stop, stream replacement
//! - Automatic queue advance & cleanup on `tgcalls::GroupEvent::StreamEnded`
//! - Native Telegram WebRTC transport via `tgcalls::Calls` + `ferogram` (`--features voice-native`)

use crate::core::database::Database;
use crate::core::media_api::AoiMusicApi;
use crate::core::music::{QueueManager, QueuedTrack, StreamKind};
use crate::core::userbot::AssistantManager;
use crate::platforms::Platforms;
use crate::utils::i18n::I18n;
use crate::utils::premium_emoji::{pe, to_small_caps};
use crate::utils::rich_msg::{format_lang, TgRichClient};
use crate::utils::rich_panels::PanelManager;
use anyhow::{anyhow, Result};
use dashmap::DashMap;
use std::path::Path;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
#[allow(unused_imports)]
use std::time::{Duration, Instant};
use teloxide::prelude::*;
use teloxide::types::ParseMode;
use tokio::process::Command;
use tokio::sync::{Mutex, OwnedMutexGuard};
use tokio_util::sync::CancellationToken;
use tracing::{info, warn};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallStatus {
    Playing,
    Paused,
    Stopped,
    Reconnecting,
}

/// Keep a normal end of queue distinct from a failed source, a stopped
/// session and a concurrent stream change. Only Started confirms a skip.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum SkipOutcome {
    Started(String),
    Empty,
    Cancelled,
    Changed,
    Failed,
    TimedOut,
}

enum Control {
    Pause,
    Resume,
    Mute(bool),
}

#[derive(Debug, Clone)]
pub struct ActiveCall {
    pub chat_id: i64,
    pub assistant_index: usize,
    pub status: CallStatus,
    pub muted: bool,
    pub is_video: bool,
    pub current_track: QueuedTrack,
    // Shared by all tracks in one join, never reused after a stop.
    session: Arc<CancellationToken>,
}

type AutoplaySetting = Arc<dyn Fn(i64) -> bool + Send + Sync>;

#[derive(Clone, Default)]
pub struct VoiceEngine {
    active_calls: Arc<DashMap<i64, ActiveCall>>,
    last_started: Arc<DashMap<i64, Instant>>,
    assistants: Arc<OnceLock<AssistantManager>>,
    media_api: Arc<OnceLock<AoiMusicApi>>,
    queue: Arc<OnceLock<QueueManager>>,
    bot: Arc<OnceLock<Bot>>,
    player: Arc<OnceLock<(PanelManager, TgRichClient)>>,
    platforms: Arc<OnceLock<Platforms>>,
    autoplay_fn: Arc<OnceLock<AutoplaySetting>>,
    /// Wired from main (`attach_i18n`) so stream-ended notices follow
    /// each chat's language; unset = built-in English defaults.
    i18n: Arc<OnceLock<Arc<I18n>>>,
    db: Arc<OnceLock<Database>>,
    /// Global /autoend toggle. `autoend_fn` (wired from main with the DB
    /// setting, so it survives restarts) wins when attached; the atomic is
    /// what the /autoend command flips for immediate effect.
    autoend_fn: Arc<OnceLock<Arc<dyn Fn() -> bool + Send + Sync>>>,
    autoend_flag: Arc<AtomicBool>,
    autoending: Arc<DashMap<i64, ()>>,
    transitions: Arc<DashMap<i64, std::sync::Weak<Mutex<()>>>>,
    sessions: Arc<DashMap<i64, std::sync::Weak<CancellationToken>>>,
    #[cfg(feature = "voice-native")]
    tgcalls_by_assistant: Arc<DashMap<usize, Arc<tgcalls::Calls>>>,
}

#[cfg(feature = "voice-native")]
fn voice_unavailable(error: &anyhow::Error) -> bool {
    if matches!(
        error.downcast_ref::<tgcalls::TgCallsError>(),
        Some(
            tgcalls::TgCallsError::NotJoined
                | tgcalls::TgCallsError::WorkerGone
                | tgcalls::TgCallsError::NoActiveGroupCall
        )
    ) {
        return true;
    }
    let message = error.to_string();
    [
        "GROUPCALL_FORBIDDEN",
        "GROUPCALL_INVALID",
        "GROUPCALL_JOIN_MISSING",
        "GROUPCALL_DISCARDED",
    ]
    .iter()
    .any(|code| message.contains(code))
}

#[cfg(feature = "voice-native")]
enum Presence {
    Joined(usize),
    Missing,
    Gone,
    Unknown,
}

#[cfg(feature = "voice-native")]
async fn presence(calls: &tgcalls::Calls, chat_id: i64) -> Presence {
    match tokio::time::timeout(Duration::from_secs(5), calls.get_participants(chat_id)).await {
        Ok(Ok(users)) if !users.is_empty() => {
            if users.iter().any(|p| p.is_self && !p.left) {
                Presence::Joined(users.iter().filter(|p| !p.left).count())
            } else {
                Presence::Missing
            }
        }
        Ok(Err(e)) => {
            if voice_unavailable(&e.into()) {
                Presence::Gone
            } else {
                Presence::Unknown
            }
        }
        _ => Presence::Unknown,
    }
}

#[cfg(feature = "voice-native")]
fn source(url: &str, video: bool) -> tgcalls::Source {
    if video {
        tgcalls::Source::from(url).video(tgcalls::VideoQuality::HD_720)
    } else {
        tgcalls::Source::from(url).audio_only()
    }
}

impl VoiceEngine {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn attach_assistants(&self, assistants: AssistantManager) {
        let _ = self.assistants.set(assistants);
    }

    pub fn attach_runtime(
        &self,
        assistants: AssistantManager,
        media_api: AoiMusicApi,
        queue: QueueManager,
        platforms: Platforms,
        autoplay_fn: Arc<dyn Fn(i64) -> bool + Send + Sync>,
    ) {
        let _ = self.assistants.set(assistants);
        let _ = self.media_api.set(media_api);
        let _ = self.queue.set(queue);
        let _ = self.platforms.set(platforms);
        let _ = self.autoplay_fn.set(autoplay_fn);
    }

    /// Serialize queue head changes and native teardown per chat. No DashMap
    /// guard is held across an await. Unrelated chats keep playing independently.
    pub(crate) async fn transition(&self, chat_id: i64) -> OwnedMutexGuard<()> {
        if self.transitions.len() > 1024 {
            self.transitions.retain(|_, lock| lock.strong_count() > 0);
        }
        let lock = {
            let mut slot = self.transitions.entry(chat_id).or_default();
            slot.upgrade().unwrap_or_else(|| {
                let lock = Arc::new(Mutex::new(()));
                *slot = Arc::downgrade(&lock);
                lock
            })
        };
        lock.lock_owned().await
    }

    fn current_session(&self, chat_id: i64, session: &Arc<CancellationToken>) -> bool {
        self.active_calls
            .get(&chat_id)
            .is_some_and(|c| Arc::ptr_eq(&c.session, session))
    }

    /// Is a stream actually live in this chat right now?
    pub fn active_count(&self) -> usize {
        self.active_calls.len()
    }

    pub fn is_active(&self, chat_id: i64) -> bool {
        self.active_calls.contains_key(&chat_id)
    }

    /// Start tracking a request before the first lookup, so a VC end can
    /// invalidate pending work even when no native stream has joined yet.
    /// Failed lookups leave no strong references behind.
    pub(crate) fn session_token(&self, chat_id: i64) -> Arc<CancellationToken> {
        if self.sessions.len() > 1024 {
            self.sessions.retain(|_, token| token.strong_count() > 0);
        }
        let mut slot = self.sessions.entry(chat_id).or_default();
        slot.upgrade().unwrap_or_else(|| {
            let session = Arc::new(CancellationToken::new());
            *slot = Arc::downgrade(&session);
            session
        })
    }

    fn cleanup_local_file(track: &QueuedTrack) {
        let path = Path::new(&track.stream_url);
        if path.starts_with("downloads")
            && !path
                .components()
                .any(|part| part == std::path::Component::ParentDir)
            && path.is_file()
        {
            let _ = std::fs::remove_file(path);
        }
    }

    pub fn attach_player(&self, panels: PanelManager, tg: TgRichClient) {
        if self.player.set((panels, tg)).is_err() {
            return;
        }
        let calls = self.active_calls.clone();
        let queue = self.queue.clone();
        tokio::spawn(async move {
            let mut clock = tokio::time::interval(Duration::from_secs(1));
            clock.tick().await;
            loop {
                clock.tick().await;
                if let Some(queue) = queue.get() {
                    for call in calls.iter() {
                        if call.status == CallStatus::Playing && !call.session.is_cancelled() {
                            queue.tick_playing(call.chat_id, &call.current_track.id);
                        }
                    }
                }
            }
        });
    }

    pub fn attach_bot(&self, bot: Bot) {
        let _ = self.bot.set(bot);
    }

    /// Wire localization (main): notices use `db.get_lang(chat_id)`.
    pub fn attach_i18n(&self, i18n: Arc<I18n>, db: Database) {
        let _ = self.i18n.set(i18n);
        let _ = self.db.set(db);
    }

    async fn tr(&self, chat_id: i64, key: &str, default: &str) -> String {
        match (self.i18n.get(), self.db.get()) {
            (Some(i18n), Some(db)) => {
                let v = i18n.get(&db.get_lang(chat_id).await, key);
                if v == key {
                    default.to_string()
                } else {
                    v
                }
            }
            _ => default.to_string(),
        }
    }

    async fn trf(&self, chat_id: i64, key: &str, default: &str, args: &[&str]) -> String {
        format_lang(&self.tr(chat_id, key, default).await, args)
    }

    /// Wire the persisted global autoend setting (DB `autoend`, chat 0).
    /// Coordinator/main: `voice.attach_autoend_fn(Arc::new(move || db.setting_bool(0, "autoend", false)))`
    /// with a cloned Database handle. Without this, /autoend still works
    /// for the running process via `set_autoend`, just not across restarts.
    pub fn attach_autoend_fn(&self, f: Arc<dyn Fn() -> bool + Send + Sync>) {
        let _ = self.autoend_fn.set(f);
    }

    pub fn set_autoend(&self, on: bool) {
        self.autoend_flag.store(on, Ordering::Relaxed);
    }

    pub fn is_autoend(&self) -> bool {
        match self.autoend_fn.get() {
            Some(f) => f(),
            None => self.autoend_flag.load(Ordering::Relaxed),
        }
    }

    /// Only a confirmed participant list including our own account can
    /// establish that we're alone. Empty pages and timeouts are inconclusive.
    pub async fn participant_count(&self, chat_id: i64) -> Option<usize> {
        #[cfg(feature = "voice-native")]
        {
            let call = self.get_call(chat_id)?;
            let calls = self.get_or_init_calls(call.assistant_index).ok()?;
            if let Presence::Joined(n) = presence(&calls, chat_id).await {
                return Some(n);
            }
        }
        let _ = chat_id;
        None
    }

    pub async fn maybe_autoend(&self, chat_id: i64) -> bool {
        let Some(call) = self.get_call(chat_id) else {
            return false;
        };
        if !self.is_autoend() || self.autoending.insert(chat_id, ()).is_some() {
            return false;
        }
        let alone = self.participant_count(chat_id).await == Some(1);
        self.autoending.remove(&chat_id);
        if alone && self.is_autoend() && self.end_session(&call).await {
            self.ended_notice(chat_id, true).await;
            return true;
        }
        false
    }

    async fn ended_notice(&self, chat_id: i64, alone: bool) {
        let Some(bot) = self.bot.get() else { return };
        let title = self
            .tr(
                chat_id,
                "stream_ended_title",
                &to_small_caps("STREAM ENDED"),
            )
            .await;
        let (key, fallback) = if alone {
            (
                "autoend_left",
                "{0} <b>{1}</b>\n<blockquote>No listeners left in the voice chat.</blockquote>",
            )
        } else {
            (
                "queue_finished_left",
                "{0} <b>{1}</b>\n<blockquote>Queue finished. Left the voice chat.</blockquote>",
            )
        };
        let text = self
            .trf(chat_id, key, fallback, &[&pe("STOP"), &title])
            .await;
        let _ = bot
            .send_message(ChatId(chat_id), text)
            .parse_mode(ParseMode::Html)
            .await;
    }

    async fn resolve_playable_source(
        &self,
        chat_id: i64,
        track: &mut QueuedTrack,
    ) -> Result<String> {
        let raw = track.stream_url.trim().to_string();
        if raw.is_empty() {
            return Err(anyhow!("Empty stream URL for track `{}`", track.title));
        }
        if track.kind == StreamKind::LiveRadio {
            return Ok(raw);
        }
        if Path::new(&raw).exists() {
            return Ok(raw);
        }
        if raw.contains("youtube.com/watch") || raw.contains("youtu.be/") {
            return Err(anyhow!(
                "Cannot stream webpage URL directly; media API did not return a direct audio/video stream"
            ));
        }
        if raw.starts_with("http://") || raw.starts_with("https://") {
            if let Some(api) = self.media_api.get() {
                let is_video = matches!(track.kind, StreamKind::Video | StreamKind::TelegramVideo);
                let stem = format!("{chat_id}_{is_video}_{}", track.id);
                let local_path = tokio::time::timeout(
                    Duration::from_secs(90),
                    api.download_stream_to(&raw, Path::new("downloads"), &stem, is_video),
                )
                .await
                .map_err(|_| anyhow!("playback timed out"))?
                .map_err(|e| anyhow!("Media download failed: {e}"))?;
                let local_str = local_path.to_string_lossy().into_owned();
                track.stream_url = local_str.clone();
                return Ok(local_str);
            }
        }
        Ok(raw)
    }

    #[cfg(feature = "voice-native")]
    fn get_or_init_calls(&self, assistant_index: usize) -> Result<Arc<tgcalls::Calls>> {
        use dashmap::mapref::entry::Entry;
        match self.tgcalls_by_assistant.entry(assistant_index) {
            Entry::Occupied(slot) => Ok(slot.get().clone()),
            Entry::Vacant(slot) => {
                let calls = self
                    .assistants
                    .get()
                    .and_then(|mgr| mgr.calls.get(&assistant_index).map(|c| c.clone()))
                    .ok_or_else(|| anyhow!("Assistant #{assistant_index} is not connected"))?;
                self.spawn_event_listener(assistant_index, &calls);
                slot.insert(calls.clone());
                Ok(calls)
            }
        }
    }

    #[cfg(feature = "voice-native")]
    fn spawn_event_listener(&self, assistant_index: usize, calls: &Arc<tgcalls::Calls>) {
        let mut events = calls.events();
        let engine = self.clone();
        tokio::spawn(async move {
            while let Some((chat, event)) = events.next().await {
                if let tgcalls::Event::Group(group) = event {
                    engine.on_group_event(assistant_index, chat.get(), group);
                }
            }
        });
    }

    #[cfg(feature = "voice-native")]
    fn on_group_event(&self, assistant_index: usize, chat_id: i64, event: tgcalls::GroupEvent) {
        use tgcalls::{GroupEvent, ParticipantAction, StreamType};
        let Some(call) = self.get_call(chat_id) else {
            return;
        };
        if call.assistant_index != assistant_index {
            return;
        }
        let engine = self.clone();
        match event {
            GroupEvent::Ended
            | GroupEvent::Left
            | GroupEvent::ParticipantUpdate {
                action: ParticipantAction::Left,
                is_self: true,
                ..
            } => {
                // Cancel before waiting for an in-flight download/skip.
                call.session.cancel();
                tokio::spawn(async move {
                    engine.end_session(&call).await;
                });
            }
            GroupEvent::StreamEnded(kind, _) => {
                let primary = if call.is_video {
                    StreamType::Video
                } else {
                    StreamType::Audio
                };
                let started = engine.last_started.get(&chat_id).map(|t| *t);
                if kind != primary || started.is_some_and(|t| t.elapsed() < Duration::from_secs(2))
                {
                    return;
                }
                // Never block this assistant's event receiver on network I/O.
                tokio::spawn(async move {
                    if !engine.maybe_autoend(chat_id).await {
                        engine.advance(&call, None, started).await;
                    }
                });
            }
            GroupEvent::ParticipantUpdate {
                action: ParticipantAction::Left,
                ..
            } => {
                tokio::spawn(async move {
                    engine.maybe_autoend(chat_id).await;
                });
            }
            _ => {}
        }
    }

    /// Cover missed updates (e.g. an assistant reconnect). An RPC timeout
    /// must never be interpreted as an ended VC.
    #[cfg(feature = "voice-native")]
    fn watch_session(&self, call: ActiveCall, calls: Arc<tgcalls::Calls>) {
        let engine = self.clone();
        tokio::spawn(async move {
            let mut missing = false;
            loop {
                tokio::select! {
                    _ = call.session.cancelled() => return,
                    _ = tokio::time::sleep(Duration::from_secs(30)) => {}
                }
                let connected = engine
                    .assistants
                    .get()
                    .and_then(|m| m.get_instance(call.assistant_index))
                    .is_some_and(|a| a.healthy.load(Ordering::Relaxed));
                if connected {
                    match presence(&calls, call.chat_id).await {
                        Presence::Gone => {}
                        Presence::Missing if missing => {}
                        other => {
                            missing = matches!(other, Presence::Missing);
                            continue;
                        }
                    }
                }
                engine.end_session(&call).await;
                return;
            }
        });
    }

    pub(crate) async fn skip(&self, chat_id: i64, count: usize) -> SkipOutcome {
        let Some(call) = self.get_call(chat_id) else {
            return SkipOutcome::Cancelled;
        };
        let started = self.last_started.get(&chat_id).map(|t| *t);
        self.advance(&call, Some(count), started).await
    }

    // A manual skip bypasses repeat. EOF and skip use the same cancellation,
    // retry and teardown logic, and can never create another voice chat.
    async fn advance(
        &self,
        call: &ActiveCall,
        skip: Option<usize>,
        started: Option<Instant>,
    ) -> SkipOutcome {
        let chat_id = call.chat_id;
        let _transition = self.transition(chat_id).await;
        if call.session.is_cancelled() || !self.current_session(chat_id, &call.session) {
            return SkipOutcome::Cancelled;
        }
        if self.last_started.get(&chat_id).map(|t| *t) != started {
            return SkipOutcome::Changed; // A concurrent skip/seek already replaced this stream.
        }
        let Some(queue) = self.queue.get() else {
            return SkipOutcome::Cancelled;
        };
        let mut next = match skip {
            Some(count) => queue.skip_n(chat_id, count),
            None => queue.advance(chat_id),
        };
        let mut seed = call.current_track.clone();
        let mut outcome = SkipOutcome::Empty;
        // A bad sequence of autoplay candidates must not hold the queue
        // for ten full media API timeouts. Leave the worker on expiry.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(90);
        for _ in 0..10 {
            if call.session.is_cancelled() {
                return SkipOutcome::Cancelled;
            }
            let autoplay = self.autoplay_fn.get().is_some_and(|f| f(chat_id));
            if next.is_none() && autoplay {
                outcome = SkipOutcome::Failed;
                if let Some(platforms) = self.platforms.get() {
                    next = tokio::select! {
                        biased;
                        _ = call.session.cancelled() => return SkipOutcome::Cancelled,
                        _ = tokio::time::sleep_until(deadline) => {
                            outcome = SkipOutcome::TimedOut;
                            break;
                        }
                        track = platforms.autoplay_next(queue, chat_id, &seed) => track,
                    };
                }
            }
            let Some(track) = next.take() else { break };
            let Ok(result) =
                tokio::time::timeout_at(deadline, self.change_stream(chat_id, track.clone())).await
            else {
                outcome = SkipOutcome::TimedOut;
                break;
            };
            match result {
                Ok(()) => {
                    if call.session.is_cancelled() {
                        return SkipOutcome::Cancelled;
                    }
                    if let Some(db) = self.db.get() {
                        db.record_play(chat_id, track.requested_by_id, &track.id, &track.title);
                    }
                    if let Some((panels, tg)) = self.player.get() {
                        if let Err(e) = panels
                            .spawn_now_playing(tg, queue, chat_id, &track, autoplay)
                            .await
                        {
                            warn!("Could not send player in {chat_id}: {e}");
                        }
                    }
                    return if call.session.is_cancelled() {
                        SkipOutcome::Cancelled
                    } else {
                        SkipOutcome::Started(track.title)
                    };
                }
                Err(e) => {
                    if call.session.is_cancelled() {
                        return SkipOutcome::Cancelled;
                    }
                    outcome = SkipOutcome::Failed;
                    warn!("Track failed in {chat_id}, trying next: {e}");
                    // Broken tracks must not loop/re-enter the queue.
                    next = queue.skip_n(chat_id, 1);
                    seed = track;
                }
            }
        }
        self.teardown(chat_id).await;
        if skip.is_none() {
            self.ended_notice(chat_id, false).await;
        }
        outcome
    }

    /// Build FFmpeg arguments for streaming audio or video to Telegram group calls.
    pub fn build_ffmpeg_args(
        input_source: &str,
        kind: StreamKind,
        seek_secs: u64,
        proxy_url: Option<&str>,
    ) -> Vec<String> {
        let mut args = vec![
            "-nostdin".to_string(),
            "-hide_banner".to_string(),
            "-loglevel".to_string(),
            "error".to_string(),
        ];

        if input_source.starts_with("http://") || input_source.starts_with("https://") {
            args.extend([
                "-reconnect".to_string(),
                "1".to_string(),
                "-reconnect_streamed".to_string(),
                "1".to_string(),
                "-reconnect_delay_max".to_string(),
                "5".to_string(),
            ]);
            if let Some(proxy) = proxy_url {
                args.extend(["-http_proxy".to_string(), proxy.to_string()]);
            }
        }

        if seek_secs > 0 {
            args.extend(["-ss".to_string(), seek_secs.to_string()]);
        }

        args.extend(["-i".to_string(), input_source.to_string()]);

        match kind {
            StreamKind::Video | StreamKind::TelegramVideo => {
                args.extend([
                    "-vf".to_string(),
                    "scale=1280:720:force_original_aspect_ratio=decrease".to_string(),
                    "-c:v".to_string(),
                    "libx264".to_string(),
                    "-preset".to_string(),
                    "veryfast".to_string(),
                    "-f".to_string(),
                    "matroska".to_string(),
                ]);
            }
            _ => {
                args.extend([
                    "-vn".to_string(),
                    "-acodec".to_string(),
                    "pcm_s16le".to_string(),
                    "-ar".to_string(),
                    "48000".to_string(),
                    "-ac".to_string(),
                    "2".to_string(),
                    "-f".to_string(),
                    "s16le".to_string(),
                ]);
            }
        }
        args.push("pipe:1".to_string());
        args
    }

    /// Verify FFmpeg is installed and executable on the host.
    pub async fn verify_ffmpeg() -> Result<String> {
        let out = Command::new("ffmpeg")
            .arg("-version")
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .output()
            .await?;
        if !out.status.success() {
            return Err(anyhow!("ffmpeg exited with non-zero status"));
        }
        let first_line = String::from_utf8_lossy(&out.stdout)
            .lines()
            .next()
            .unwrap_or("ffmpeg")
            .to_string();
        Ok(first_line)
    }

    pub async fn join_call(
        &self,
        chat_id: i64,
        assistant_index: usize,
        mut track: QueuedTrack,
    ) -> Result<()> {
        // assistant_index 0 / invalid used to be passed by /play and failed
        // every single time (assistants are numbered from 1). Resolve a
        // real, healthy assistant here so no caller can repeat that bug.
        let assistant_index = if assistant_index == 0
            || self
                .assistants
                .get()
                .and_then(|m| m.get_instance(assistant_index))
                .is_none()
        {
            self.assistants
                .get()
                .and_then(|m| m.assign_for_chat(chat_id))
                .map(|a| a.index)
                .ok_or_else(|| {
                    anyhow!(
                        "no healthy assistant available — check STRING_SESSIONS (session may be revoked) and bot logs"
                    )
                })?
        } else {
            assistant_index
        };
        #[cfg(feature = "voice-native")]
        {
            let calls = self.get_or_init_calls(assistant_index)?;
            let is_video = matches!(track.kind, StreamKind::Video | StreamKind::TelegramVideo);
            let session = self.session_token(chat_id);
            let stream_src = tokio::select! {
                biased;
                _ = session.cancelled() => return Err(anyhow!("voice chat ended before join")),
                src = self.resolve_playable_source(chat_id, &mut track) => src?,
            };
            info!("Joining chat {chat_id} via assistant #{assistant_index} (video={is_video})");
            let joined = tokio::select! {
                biased;
                _ = session.cancelled() => Err(anyhow!("voice chat ended during join")),
                result = tokio::time::timeout(Duration::from_secs(45),
                    calls.play(chat_id, source(&stream_src, is_video))) => match result {
                    Ok(result) => result.map_err(|e| anyhow!("assistant could not start the voice chat: {e}")),
                    Err(_) => Err(anyhow!("playback timed out")),
                }
            };
            if let Err(e) = joined {
                let _ = calls.leave(chat_id).await;
                Self::cleanup_local_file(&track);
                return Err(e);
            }
            let call = ActiveCall {
                chat_id,
                assistant_index,
                status: CallStatus::Playing,
                muted: false,
                is_video,
                current_track: track,
                session,
            };
            self.last_started.insert(chat_id, Instant::now());
            self.active_calls.insert(chat_id, call.clone());
            // A discard can arrive between the join RPC and publishing the session.
            if !calls.is_joined(chat_id).await || call.session.is_cancelled() {
                self.teardown(chat_id).await;
                return Err(anyhow!("voice chat ended during join"));
            }
            self.watch_session(call, calls);
            Ok(())
        }
        #[cfg(not(feature = "voice-native"))]
        {
            let _ = (assistant_index, &mut track);
            Err(anyhow!(
                "built without voice support (--features voice-native)"
            ))
        }
    }

    /// Replace only an existing stream. Calls::play and Calls::seek both
    /// create a new group call if the original worker has left.
    pub(crate) async fn change_stream(&self, chat_id: i64, mut track: QueuedTrack) -> Result<()> {
        let call = self
            .get_call(chat_id)
            .ok_or_else(|| anyhow!("no active voice chat"))?;
        let is_video = matches!(track.kind, StreamKind::Video | StreamKind::TelegramVideo);
        let stream_src = tokio::select! {
            biased;
            _ = call.session.cancelled() => return Err(anyhow!("voice chat ended")),
            src = self.resolve_playable_source(chat_id, &mut track) => src?,
        };
        #[cfg(feature = "voice-native")]
        {
            let calls = self.get_or_init_calls(call.assistant_index)?;
            let media = source(&stream_src, is_video).build().await;
            if call.session.is_cancelled() || !self.current_session(chat_id, &call.session) {
                Self::cleanup_local_file(&track);
                return Err(anyhow!("voice chat ended"));
            }
            if let Err(e) = calls
                .set_sources(chat_id, tgcalls::StreamMode::Capture, &media)
                .await
            {
                if track.stream_url != call.current_track.stream_url {
                    Self::cleanup_local_file(&track);
                }
                let error = anyhow::Error::new(e);
                if voice_unavailable(&error) {
                    self.teardown(chat_id).await;
                }
                return Err(error);
            }
            if let Some(mut current) = self
                .active_calls
                .get_mut(&chat_id)
                .filter(|c| Arc::ptr_eq(&c.session, &call.session))
            {
                current.is_video = is_video;
                current.current_track = track;
                current.status = CallStatus::Playing;
                self.last_started.insert(chat_id, Instant::now());
            }
            if stream_src != call.current_track.stream_url
                && !self.queue.get().is_some_and(|q| {
                    q.list(chat_id)
                        .iter()
                        .any(|t| t.stream_url == call.current_track.stream_url)
                })
            {
                Self::cleanup_local_file(&call.current_track);
            }
            Ok(())
        }
        #[cfg(not(feature = "voice-native"))]
        {
            let _ = (stream_src, is_video);
            Err(anyhow!(
                "built without voice support (--features voice-native)"
            ))
        }
    }

    pub async fn pause_stream(&self, chat_id: i64) -> Result<()> {
        self.control(chat_id, Control::Pause).await
    }

    pub async fn resume_stream(&self, chat_id: i64) -> Result<()> {
        self.control(chat_id, Control::Resume).await
    }

    pub async fn mute_stream(&self, chat_id: i64, muted: bool) -> Result<()> {
        self.control(chat_id, Control::Mute(muted)).await
    }

    async fn control(&self, chat_id: i64, action: Control) -> Result<()> {
        let _transition = self.transition(chat_id).await;
        let call = self
            .get_call(chat_id)
            .filter(|c| !c.session.is_cancelled())
            .ok_or_else(|| anyhow!("no active voice chat in {chat_id}"))?;
        #[cfg(feature = "voice-native")]
        {
            let calls = self.get_or_init_calls(call.assistant_index)?;
            let result = match action {
                Control::Pause => calls.pause(chat_id).await,
                Control::Resume => calls.resume(chat_id).await,
                Control::Mute(true) => calls.mute(chat_id).await,
                Control::Mute(false) => calls.unmute(chat_id).await,
            };
            if let Err(e) = result {
                let error = anyhow::Error::new(e);
                if voice_unavailable(&error) {
                    self.teardown(chat_id).await;
                }
                return Err(error);
            }
            if let Some(mut current) = self.active_calls.get_mut(&chat_id) {
                match action {
                    Control::Pause => current.status = CallStatus::Paused,
                    Control::Resume => current.status = CallStatus::Playing,
                    Control::Mute(muted) => current.muted = muted,
                }
            }
            if let Some(queue) = self.queue.get() {
                match action {
                    Control::Pause => queue.set_paused(chat_id, true),
                    Control::Resume => queue.set_paused(chat_id, false),
                    Control::Mute(muted) => queue.set_muted(chat_id, muted),
                }
            }
            Ok(())
        }
        #[cfg(not(feature = "voice-native"))]
        {
            let _ = (call, matches!(action, Control::Mute(true)));
            Err(anyhow!(
                "built without voice support (--features voice-native)"
            ))
        }
    }

    /// Caller holds the transition lock across the queue read, seek and commit.
    pub(crate) async fn seek_stream(&self, chat_id: i64, target_secs: u64) -> Result<()> {
        let call = self
            .get_call(chat_id)
            .ok_or_else(|| anyhow!("no active voice chat"))?;
        #[cfg(feature = "voice-native")]
        {
            let calls = self.get_or_init_calls(call.assistant_index)?;
            let media = source(&call.current_track.stream_url, call.is_video)
                .seek(Duration::from_secs(target_secs))
                .build()
                .await;
            if call.session.is_cancelled() {
                return Err(anyhow!("voice chat ended"));
            }
            if let Err(e) = calls
                .set_sources(chat_id, tgcalls::StreamMode::Capture, &media)
                .await
            {
                let error = anyhow::Error::new(e);
                if voice_unavailable(&error) {
                    self.teardown(chat_id).await;
                }
                return Err(error);
            }
            self.last_started.insert(chat_id, Instant::now());
            if let Some(mut current) = self.active_calls.get_mut(&chat_id) {
                current.current_track.position_secs = target_secs;
            }
            Ok(())
        }
        #[cfg(not(feature = "voice-native"))]
        {
            let _ = (call, target_secs);
            Err(anyhow!(
                "built without voice support (--features voice-native)"
            ))
        }
    }

    async fn end_session(&self, call: &ActiveCall) -> bool {
        call.session.cancel();
        let _transition = self.transition(call.chat_id).await;
        if !self.current_session(call.chat_id, &call.session) {
            return false;
        }
        self.teardown(call.chat_id).await;
        true
    }

    pub async fn stop_stream(&self, chat_id: i64) -> Result<()> {
        if let Some(call) = self.get_call(chat_id) {
            self.end_session(&call).await;
        } else {
            // The first download may already hold the transition lock.
            if let Some(token) = self.sessions.get(&chat_id).and_then(|t| t.upgrade()) {
                token.cancel();
            }
            let _transition = self.transition(chat_id).await;
            self.teardown(chat_id).await;
        }
        Ok(())
    }

    /// Caller holds the chat transition lock. Clear local state before any
    /// RPC and tear down the native worker even when Telegram already left.
    async fn teardown(&self, chat_id: i64) {
        let call = self.active_calls.remove(&chat_id).map(|(_, c)| c);
        if let Some(token) = self
            .sessions
            .remove(&chat_id)
            .and_then(|(_, t)| t.upgrade())
        {
            token.cancel();
        }
        self.last_started.remove(&chat_id);
        if let Some(queue) = self.queue.get() {
            for track in queue.list(chat_id) {
                Self::cleanup_local_file(&track);
            }
            queue.clear(chat_id);
        }
        let panel = self.player.get().and_then(|(panels, tg)| {
            panels
                .active
                .remove(&chat_id)
                .map(|(_, old)| (tg, old.message_id))
        });
        if let Some(call) = call {
            call.session.cancel();
            Self::cleanup_local_file(&call.current_track);
            #[cfg(feature = "voice-native")]
            if let Ok(calls) = self.get_or_init_calls(call.assistant_index) {
                if let Err(e) = calls.leave(chat_id).await {
                    if !matches!(e, tgcalls::TgCallsError::NotJoined) {
                        warn!("leave voice chat {chat_id} failed: {e}");
                    }
                }
            }
            info!("Ended playback in {chat_id}");
        }
        if let Some((tg, id)) = panel {
            if let Err(e) = tg.delete_message(chat_id, id).await {
                warn!("Could not remove player {id} in {chat_id}: {e}");
            }
        }
    }

    pub fn active_voice_chats(&self) -> Vec<ActiveCall> {
        self.active_calls
            .iter()
            .map(|e| e.value().clone())
            .collect()
    }

    pub fn active_video_chats(&self) -> Vec<ActiveCall> {
        self.active_calls
            .iter()
            .filter(|e| e.value().is_video)
            .map(|e| e.value().clone())
            .collect()
    }

    pub fn get_call(&self, chat_id: i64) -> Option<ActiveCall> {
        self.active_calls.get(&chat_id).map(|e| e.value().clone())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    use crate::core::music::LoopMode;
    use crate::utils::rich_panels::ActivePanel;
    use wiremock::{
        matchers::{body_json, path},
        Mock, MockServer, ResponseTemplate,
    };

    pub(crate) fn fake_call(engine: &VoiceEngine, chat_id: i64) -> ActiveCall {
        let track = QueuedTrack {
            id: "current".into(),
            title: "Current".into(),
            stream_url: "https://example.com/audio".into(),
            duration_secs: 60,
            duration_label: "1:00".into(),
            source_url: None,
            thumbnail: None,
            kind: StreamKind::Audio,
            requested_by: "Test".into(),
            requested_by_id: 1,
            position_secs: 0,
        };
        let call = ActiveCall {
            chat_id,
            assistant_index: 1,
            status: CallStatus::Playing,
            is_video: false,
            muted: false,
            current_track: track.clone(),
            session: engine.session_token(chat_id),
        };
        engine.active_calls.insert(chat_id, call.clone());
        engine
            .last_started
            .insert(chat_id, Instant::now() - Duration::from_secs(10));
        engine
            .queue
            .get_or_init(QueueManager::new)
            .enqueue(chat_id, track, false)
            .unwrap();
        call
    }

    #[tokio::test]
    async fn stop_clears_queue_timer_panel_and_files_but_only_in_this_chat() {
        let engine = VoiceEngine::new();
        let call = fake_call(&engine, -123);
        fake_call(&engine, -456);
        let queue = engine.queue.get().unwrap();
        let panels = PanelManager::new();
        let server = MockServer::start().await;
        Mock::given(path("/deleteMessage"))
            .and(body_json(serde_json::json!({
                "chat_id": -123, "message_id": 82
            })))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"ok":true,"result":true})),
            )
            .expect(1)
            .mount(&server)
            .await;
        panels.active.insert(
            -123,
            ActivePanel {
                chat_id: -123,
                message_id: 82,
                vidid: "current".into(),
                menu_page: None,
                queue_open: true,
                is_rich: true,
            },
        );
        engine.attach_player(panels.clone(), TgRichClient::mock(&server));
        std::fs::create_dir_all("downloads").unwrap();
        let dir = tempfile::tempdir_in("downloads").unwrap();
        let mut queued = call.current_track.clone();
        queued.stream_url = format!(
            "downloads/{}/test.mp3",
            dir.path().file_name().unwrap().to_str().unwrap()
        );
        std::fs::write(&queued.stream_url, b"test").unwrap();
        queue.enqueue(-123, queued.clone(), false).unwrap();
        queue.set_loop(-123, LoopMode::Queue);
        queue.set_paused(-123, true);
        queue.set_muted(-123, true);
        engine.stop_stream(-123).await.unwrap();
        engine.stop_stream(-123).await.unwrap();
        assert!(call.session.is_cancelled());
        assert!(!engine.is_active(-123));
        assert!(!engine.last_started.contains_key(&-123));
        assert!(!panels.active.contains_key(&-123));
        assert!(!Path::new(&queued.stream_url).exists());
        assert!(queue.list(-123).is_empty());
        assert!(!queue.is_muted(-123) && !queue.is_paused(-123));
        assert_eq!(queue.loop_mode(-123), LoopMode::Off);
        assert!(engine.is_active(-456) && queue.current(-456).is_some());
        assert!(engine.change_stream(-123, queued).await.is_err());
        assert_eq!(engine.skip(-123, 1).await, SkipOutcome::Cancelled);
    }

    #[tokio::test]
    async fn skip_distinguishes_empty_queue_bad_media_and_changed_stream() {
        let engine = VoiceEngine::new();
        let call = fake_call(&engine, -7);
        assert_eq!(
            engine.advance(&call, Some(1), None).await,
            SkipOutcome::Changed
        );
        assert_eq!(engine.skip(-7, 1).await, SkipOutcome::Empty);
        let mut bad = fake_call(&engine, -7).current_track;
        bad.stream_url.clear();
        engine.queue.get().unwrap().enqueue(-7, bad, false).unwrap();
        assert_eq!(engine.skip(-7, 1).await, SkipOutcome::Failed);
        assert!(!engine.is_active(-7));
    }

    #[tokio::test]
    async fn stop_before_first_join_invalidates_pending_requests_only_in_that_chat() {
        let engine = VoiceEngine::new();
        let search = engine.session_token(-7);
        let playlist = engine.session_token(-7);
        let other_chat = engine.session_token(-8);
        let lock = engine.transition(-7).await;
        let worker = engine.clone();
        let stop = tokio::spawn(async move { worker.stop_stream(-7).await });
        tokio::time::timeout(Duration::from_secs(2), search.cancelled())
            .await
            .unwrap();
        assert!(playlist.is_cancelled());
        assert!(!other_chat.is_cancelled());
        drop(lock);
        stop.await.unwrap().unwrap();
        assert!(!engine.session_token(-7).is_cancelled());
    }

    #[tokio::test]
    async fn late_eof_and_end_cannot_affect_a_new_session() {
        let engine = VoiceEngine::new();
        let old = fake_call(&engine, -7);
        let playlist = engine.session_token(-7);
        engine.stop_stream(-7).await.unwrap();
        let new = fake_call(&engine, -7);
        assert!(playlist.is_cancelled());
        assert!(!engine.session_token(-7).is_cancelled());
        assert!(!engine.end_session(&old).await);
        assert_eq!(
            engine.advance(&old, None, None).await,
            SkipOutcome::Cancelled
        );
        assert!(engine.current_session(-7, &new.session));
        assert!(engine.queue.get().unwrap().current(-7).is_some());
    }

    #[tokio::test]
    async fn end_interrupts_a_skip_during_media_download() {
        let engine = VoiceEngine::new();
        let call = fake_call(&engine, -7);
        let server = MockServer::start().await;
        Mock::given(path("/next"))
            .respond_with(ResponseTemplate::new(200).set_delay(Duration::from_secs(30)))
            .expect(1)
            .mount(&server)
            .await;
        engine
            .media_api
            .set(AoiMusicApi::new(server.uri(), None))
            .ok()
            .unwrap();
        let mut next = call.current_track.clone();
        next.id = "second".into();
        next.stream_url = format!("{}/next", server.uri());
        engine
            .queue
            .get()
            .unwrap()
            .enqueue(-7, next, false)
            .unwrap();
        let other = engine.clone();
        let skip = tokio::spawn(async move { other.skip(-7, 1).await });
        tokio::time::timeout(Duration::from_secs(3), async {
            while server.received_requests().await.unwrap().is_empty() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            engine.stop_stream(-7).await.unwrap();
            assert_eq!(skip.await.unwrap(), SkipOutcome::Cancelled);
        })
        .await
        .expect("stop must interrupt a stalled download");
        assert!(engine.queue.get().unwrap().list(-7).is_empty());
        assert!(!engine.is_active(-7));
    }

    #[cfg(feature = "voice-native")]
    #[tokio::test]
    async fn native_end_and_self_leave_stop_even_with_autoend_off() {
        use tgcalls::{GroupEvent, ParticipantAction};
        let engine = VoiceEngine::new();
        for event in [
            GroupEvent::Ended,
            GroupEvent::Left,
            GroupEvent::ParticipantUpdate {
                action: ParticipantAction::Left,
                user_id: 5,
                is_self: true,
            },
        ] {
            let call = fake_call(&engine, -9);
            engine.on_group_event(2, -9, GroupEvent::Left);
            engine.on_group_event(
                1,
                -9,
                GroupEvent::ParticipantUpdate {
                    action: ParticipantAction::Left,
                    user_id: 6,
                    is_self: false,
                },
            );
            tokio::task::yield_now().await;
            assert!(!call.session.is_cancelled());
            engine.on_group_event(1, -9, event);
            assert!(call.session.is_cancelled());
            tokio::time::timeout(Duration::from_secs(1), async {
                while engine.is_active(-9) {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            assert!(engine.queue.get().unwrap().list(-9).is_empty());
        }
    }

    #[tokio::test]
    async fn ffmpeg_real_pcm_streaming_pipeline() {
        let ver = VoiceEngine::verify_ffmpeg()
            .await
            .expect("ffmpeg installed");
        assert!(ver.to_lowercase().contains("ffmpeg"));

        let out = Command::new("ffmpeg")
            .args([
                "-nostdin",
                "-hide_banner",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:duration=0.2",
                "-acodec",
                "pcm_s16le",
                "-ar",
                "48000",
                "-ac",
                "2",
                "-f",
                "s16le",
                "pipe:1",
            ])
            .output()
            .await
            .expect("spawn ffmpeg");
        assert!(out.status.success());
        assert!(
            out.stdout.len() >= 30_000,
            "got {} PCM bytes",
            out.stdout.len()
        );
    }
}
