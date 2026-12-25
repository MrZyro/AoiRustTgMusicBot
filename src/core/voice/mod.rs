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
use crate::utils::premium_emoji::{format_now_playing_card_labels, pe, to_small_caps};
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
use teloxide::types::{LinkPreviewOptions, ParseMode};
use tokio::process::Command;
use tracing::{info, warn};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallStatus {
    Playing,
    Paused,
    Stopped,
    Reconnecting,
}

#[derive(Debug, Clone)]
pub struct ActiveCall {
    pub chat_id: i64,
    pub assistant_index: usize,
    pub status: CallStatus,
    pub muted: bool,
    pub is_video: bool,
    pub current_track: QueuedTrack,
}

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
    autoplay_fn: Arc<OnceLock<Arc<dyn Fn(i64) -> bool + Send + Sync>>>,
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
    advancing: Arc<DashMap<i64, ()>>,
    #[cfg(feature = "voice-native")]
    tgcalls_by_assistant: Arc<DashMap<usize, Arc<tgcalls::Calls>>>,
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

    /// Is a stream actually live in this chat right now?
    pub fn active_count(&self) -> usize {
        self.active_calls.len()
    }

    pub fn is_active(&self, chat_id: i64) -> bool {
        self.active_calls.contains_key(&chat_id)
    }

    fn cleanup_local_file(track: &QueuedTrack) {
        let path = Path::new(&track.stream_url);
        if path.starts_with("downloads") && path.exists() {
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
                        if call.status == CallStatus::Playing {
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

    /// VC participant count via tgcalls, `None` when unknown (no voice
    /// build, assistant not connected, query failed/timed out, or an
    /// empty list — the assistant itself should always be in it, so 0
    /// means "not loaded yet", not "alone"). Callers must fail open on
    /// `None`: never kill a stream on unknown listener state.
    pub async fn participant_count(&self, chat_id: i64) -> Option<usize> {
        #[cfg(feature = "voice-native")]
        {
            let assistant_index = self.active_calls.get(&chat_id)?.assistant_index;
            let calls = self.get_or_init_calls(assistant_index).ok()?;
            let participants = tokio::time::timeout(
                Duration::from_secs(5),
                calls.get_participants(chat_id),
            )
            .await
            .ok()?
            .ok()?;
            if participants.is_empty() {
                None
            } else {
                Some(participants.len())
            }
        }
        #[cfg(not(feature = "voice-native"))]
        {
            let _ = chat_id;
            None
        }
    }

    /// Autoend enforcement: if /autoend is ON and the assistant is the
    /// only participant left in the VC, clear the queue and leave —
    /// even if more tracks are queued. Returns true when it ended the
    /// session. Called on track finish and on participant-left events.
    pub async fn maybe_autoend(&self, chat_id: i64) -> bool {
        if !self.is_autoend() || !self.active_calls.contains_key(&chat_id) {
            return false;
        }
        // Dedupe: track-finish + participant-left can race here.
        if self.autoending.insert(chat_id, ()).is_some() {
            return false;
        }
        let alone = matches!(self.participant_count(chat_id).await, Some(1));
        if !alone {
            self.autoending.remove(&chat_id);
            return false;
        }
        info!("Autoend: assistant alone in VC {chat_id}, leaving");
        if let Some(q) = self.queue.get() {
            q.clear(chat_id);
        }
        let _ = self.stop_stream(chat_id).await;
        if let Some(bot) = self.bot.get() {
            let title = self
                .tr(chat_id, "stream_ended_title", &to_small_caps("STREAM ENDED"))
                .await;
            let text = self
                .trf(
                    chat_id,
                    "autoend_left",
                    "{0} <b>{1}</b>\n<blockquote>◈ Auto-end: no listeners left in the voice chat, so I left.</blockquote>",
                    &[&pe("STOP"), &title],
                )
                .await;
            let _ = bot
                .send_message(ChatId(chat_id), text)
                .parse_mode(ParseMode::Html)
                .await;
        }
        self.autoending.remove(&chat_id);
        true
    }

    async fn resolve_playable_source(&self, chat_id: i64, track: &mut QueuedTrack) -> Result<String> {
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
                let stem = format!("{chat_id}_{}", track.id);
                let local_path = api
                    .download_stream_to(&raw, Path::new("downloads"), &stem, is_video)
                    .await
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
        if let Some(existing) = self.tgcalls_by_assistant.get(&assistant_index) {
            return Ok(existing.value().clone());
        }
        let mgr = self
            .assistants
            .get()
            .ok_or_else(|| anyhow!("AssistantManager not attached to VoiceEngine"))?;
        let client = mgr.get_client(assistant_index).ok_or_else(|| {
            anyhow!(
                "Assistant #{assistant_index} is not connected to Telegram MTProto (check STRING_SESSIONS / API_ID / API_HASH)"
            )
        })?;
        let calls = Arc::new(
            tgcalls::Calls::builder(client)
                .ffmpeg("ffmpeg")
                .ffprobe("ffprobe")
                .build(),
        );
        self.tgcalls_by_assistant.insert(assistant_index, calls.clone());
        self.spawn_event_listener(assistant_index, &calls);
        Ok(calls)
    }

    #[cfg(feature = "voice-native")]
    fn spawn_event_listener(&self, assistant_index: usize, calls: &Arc<tgcalls::Calls>) {
        let mut events = calls.events();
        let engine = self.clone();
        tokio::spawn(async move {
            while let Some((chat, event)) = events.next().await {
                let chat_id = chat.get();
                match event {
                    tgcalls::Event::Group(tgcalls::GroupEvent::StreamEnded(stream_type, _device)) => {
                        // Video calls emit Audio AND Video end events; only
                        // the primary stream should advance the queue, else
                        // every video track skips the next song too.
                        let is_video = engine
                            .active_calls
                            .get(&chat_id)
                            .map(|c| c.is_video)
                            .unwrap_or(false);
                        let primary = if is_video {
                            tgcalls::StreamType::Video
                        } else {
                            tgcalls::StreamType::Audio
                        };
                        if stream_type != primary {
                            continue;
                        }
                        if let Some(ts) = engine.last_started.get(&chat_id) {
                            if ts.elapsed() < Duration::from_secs(2) {
                                continue;
                            }
                        }
                        if !engine.active_calls.contains_key(&chat_id) {
                            continue;
                        }
                        info!("StreamEnded in chat {chat_id} (assistant #{assistant_index})");
                        engine.handle_track_finished(chat_id).await;
                    }
                    tgcalls::Event::Group(tgcalls::GroupEvent::ParticipantUpdate {
                        action: tgcalls::ParticipantAction::Left,
                        is_self: false,
                        ..
                    }) => {
                        // Autoend: last listener may have just left.
                        // Spawned so a slow participant query never blocks
                        // this assistant's other voice events.
                        let engine = engine.clone();
                        tokio::spawn(async move {
                            engine.maybe_autoend(chat_id).await;
                        });
                    }
                    tgcalls::Event::Group(
                        tgcalls::GroupEvent::Left | tgcalls::GroupEvent::Ended,
                    ) => {
                        info!("Voice chat {chat_id} left/ended (assistant #{assistant_index})");
                        engine.active_calls.remove(&chat_id);
                        if let Some(q) = engine.queue.get() {
                            q.clear(chat_id);
                        }
                    }
                    _ => {}
                }
            }
        });
    }

    async fn handle_track_finished(&self, chat_id: i64) {
        // Dedupe: duplicate StreamEnded events must not double-advance.
        if self.advancing.insert(chat_id, ()).is_some() {
            return;
        }
        let finished = self
            .active_calls
            .get(&chat_id)
            .map(|c| c.current_track.clone());
        // Autoend: queue may still have tracks, but if nobody is
        // listening anymore the assistant leaves instead of advancing.
        // (Queue-empty already leaves below regardless of autoend.)
        if self.maybe_autoend(chat_id).await {
            if let Some(prev) = &finished {
                Self::cleanup_local_file(prev);
            }
            self.advancing.remove(&chat_id);
            return;
        }
        let mut next = self.queue.get().and_then(|q| q.advance(chat_id));

        // Autoplay: queue a similar track when the queue runs dry.
        if next.is_none() {
            let autoplay_on = self
                .autoplay_fn
                .get()
                .map(|f| f(chat_id))
                .unwrap_or(false);
            if autoplay_on {
                if let (Some(prev), Some(platforms), Some(queue)) =
                    (finished.clone(), self.platforms.get(), self.queue.get())
                {
                    // Related-song pick that excludes the finished track
                    // and recent history — never replays the same song.
                    next = platforms.autoplay_next(queue, chat_id, &prev).await;
                }
            }
        }

        // Try next tracks until one actually streams; one broken track
        // must not kill the whole queue/session.
        let mut attempts = 0;
        while let Some(next_track) = next.take() {
            attempts += 1;
            if attempts > 10 {
                break;
            }
            match self.change_stream(chat_id, next_track.clone()).await {
                Ok(()) => {
                    if let Some(prev) = &finished {
                        if prev.stream_url != next_track.stream_url {
                            Self::cleanup_local_file(prev);
                        }
                    }
                    if let (Some((panels, tg)), Some(queue)) = (self.player.get(), self.queue.get()) {
                        let autoplay = self.autoplay_fn.get().is_some_and(|f| f(chat_id));
                        if panels.spawn_now_playing(tg, queue, chat_id, &next_track, autoplay).await.is_ok() {
                            self.advancing.remove(&chat_id);
                            return;
                        }
                    }
                    // Fall back to text if the rich panel could not be sent.
                    if let Some(bot) = self.bot.get() {
                        let stream_type = match next_track.kind {
                            StreamKind::Video | StreamKind::TelegramVideo => {
                                self.tr(chat_id, "stream_type_video", "Video").await
                            }
                            StreamKind::LiveRadio => {
                                self.tr(chat_id, "stream_type_radio", "Radio").await
                            }
                            _ => self.tr(chat_id, "stream_type_audio", "Audio").await,
                        };
                        let hdr = self
                            .tr(chat_id, "panel_started_streaming", "sᴛᴀʀᴛᴇᴅ sᴛʀᴇᴀᴍɪɴɢ")
                            .await;
                        let t_lbl = self.tr(chat_id, "panel_title_label", "ᴛɪᴛʟᴇ :").await;
                        let d_lbl = self
                            .tr(chat_id, "panel_duration_label", "ᴅᴜʀᴀᴛɪᴏɴ :")
                            .await;
                        let r_lbl = self
                            .tr(chat_id, "panel_requested_by_label", "ʀᴇǫᴜᴇsᴛᴇᴅ ʙʏ :")
                            .await;
                        let card = format_now_playing_card_labels(
                            &next_track.title,
                            &next_track.duration_label,
                            &next_track.requested_by,
                            &stream_type,
                            next_track.source_url.as_deref(),
                            &[&hdr, &t_lbl, &d_lbl, &r_lbl],
                        );
                        let _ = bot
                            .send_message(ChatId(chat_id), card)
                            .parse_mode(ParseMode::Html)
                            .link_preview_options(LinkPreviewOptions {
                                is_disabled: true,
                                url: None,
                                prefer_small_media: false,
                                prefer_large_media: false,
                                show_above_text: false,
                            })
                            .reply_markup(crate::plugins::play::playback_controls_markup(chat_id))
                            .await;
                    }
                    self.advancing.remove(&chat_id);
                    return;
                }
                Err(e) => {
                    // Voice chat ended / assistant no longer in the call:
                    // no other track can stream either, so stop instead
                    // of burning the whole retry budget (and downloads)
                    // on autoplay picks that will all fail the same way.
                    let msg = e.to_string();
                    if msg.contains("GROUPCALL_FORBIDDEN")
                        || msg.contains("GROUPCALL_INVALID")
                    {
                        warn!(
                            "Auto-advance stopped in chat {chat_id}: voice chat unavailable ({e})"
                        );
                        break;
                    }
                    warn!("Auto-advance track failed in chat {chat_id}: {e}; trying next");
                    next = self.queue.get().and_then(|q| q.advance(chat_id));
                    // Queue dry (the failed track was the autoplay pick):
                    // fetch a fresh autoplay track instead of leaving —
                    // one upstream download failure (e.g. media API
                    // 502/403) must not kill the whole session. The
                    // failed track is the seed, so it is excluded from
                    // the next pick; the attempts cap bounds retries.
                    if next.is_none() {
                        let autoplay_on = self
                            .autoplay_fn
                            .get()
                            .map(|f| f(chat_id))
                            .unwrap_or(false);
                        if autoplay_on {
                            if let (Some(platforms), Some(queue)) =
                                (self.platforms.get(), self.queue.get())
                            {
                                next = platforms
                                    .autoplay_next(queue, chat_id, &next_track)
                                    .await;
                            }
                        }
                    }
                }
            }
        }
        if let Some(prev) = &finished {
            Self::cleanup_local_file(prev);
        }
        let _ = self.stop_stream(chat_id).await;
        if let Some(bot) = self.bot.get() {
            let title = self
                .tr(chat_id, "stream_ended_title", &to_small_caps("STREAM ENDED"))
                .await;
            let text = self
                .trf(
                    chat_id,
                    "queue_finished_left",
                    "{0} <b>{1}</b>\n<blockquote>◈ Queue finished. Left the voice chat.</blockquote>",
                    &[&pe("STOP"), &title],
                )
                .await;
            let _ = bot
                .send_message(ChatId(chat_id), text)
                .parse_mode(ParseMode::Html)
                .await;
        }
        self.advancing.remove(&chat_id);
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
        let is_video = matches!(track.kind, StreamKind::Video | StreamKind::TelegramVideo);
        let stream_src = self.resolve_playable_source(chat_id, &mut track).await?;
        info!(
            "VoiceEngine joining chat {chat_id} via assistant #{assistant_index} (video={is_video}, src={stream_src}): {}",
            track.title
        );

        self.last_started.insert(chat_id, Instant::now());

        #[cfg(feature = "voice-native")]
        {
            let calls = self.get_or_init_calls(assistant_index)?;
            let source = if is_video {
                tgcalls::Source::from(stream_src.as_str()).video(tgcalls::VideoQuality::HD_720)
            } else {
                tgcalls::Source::from(stream_src.as_str()).audio_only()
            };
            calls
                .play(chat_id, source)
                .await
                .map_err(|e| {
                    anyhow!(
                        "assistant could not join/start the voice chat: {e}.                          Make sure a voice chat is started in the group and the assistant is a member"
                    )
                })?;
            info!("TgCalls streaming live in chat {chat_id} via assistant #{assistant_index}");
        }
        #[cfg(not(feature = "voice-native"))]
        {
            // NEVER fake success: a no-voice build used to insert an
            // "active call" and report Playing while nothing happened.
            return Err(anyhow!(
                "this binary was built WITHOUT voice support — rebuild with: cargo build --release --features voice-native"
            ));
        }

        self.active_calls.insert(
            chat_id,
            ActiveCall {
                chat_id,
                assistant_index,
                status: CallStatus::Playing,
                muted: false,
                is_video,
                current_track: track,
            },
        );
        Ok(())
    }

    pub async fn change_stream(&self, chat_id: i64, mut track: QueuedTrack) -> Result<()> {
        if let Some(existing) = self.active_calls.get(&chat_id) {
            let assistant_index = existing.assistant_index;
            drop(existing);
            let is_video = matches!(track.kind, StreamKind::Video | StreamKind::TelegramVideo);
            let stream_src = self.resolve_playable_source(chat_id, &mut track).await?;
            self.last_started.insert(chat_id, Instant::now());

            #[cfg(feature = "voice-native")]
            {
                let calls = self.get_or_init_calls(assistant_index)?;
                let source = if is_video {
                    tgcalls::Source::from(stream_src.as_str()).video(tgcalls::VideoQuality::HD_720)
                } else {
                    tgcalls::Source::from(stream_src.as_str()).audio_only()
                };
                calls
                    .play(chat_id, source)
                    .await
                    .map_err(|e| anyhow!("tgcalls switch failed: {e}"))?;
            }
            #[cfg(not(feature = "voice-native"))]
            {
                return Err(anyhow!(
                    "built without voice support (--features voice-native)"
                ));
            }
            let _ = (&assistant_index, &stream_src);

            if let Some(mut call) = self.active_calls.get_mut(&chat_id) {
                call.is_video = is_video;
                call.current_track = track;
                call.status = CallStatus::Playing;
            }
            Ok(())
        } else {
            let assistant_index = self
                .assistants
                .get()
                .and_then(|m| m.assign_for_chat(chat_id))
                .map(|a| a.index)
                .unwrap_or(0);
            self.join_call(chat_id, assistant_index, track).await
        }
    }

    pub async fn pause_stream(&self, chat_id: i64) -> Result<()> {
        let assistant_index = self
            .active_calls
            .get(&chat_id)
            .map(|c| c.assistant_index)
            .ok_or_else(|| anyhow!("no active voice chat in {chat_id}"))?;
        #[cfg(feature = "voice-native")]
        {
            let calls = self.get_or_init_calls(assistant_index)?;
            calls
                .pause(chat_id)
                .await
                .map_err(|e| anyhow!("pause failed: {e}"))?;
        }
        #[cfg(not(feature = "voice-native"))]
        {
            let _ = assistant_index;
            return Err(anyhow!("built without voice support (--features voice-native)"));
        }
        if let Some(mut call) = self.active_calls.get_mut(&chat_id) {
            call.status = CallStatus::Paused;
        }
        Ok(())
    }

    pub async fn resume_stream(&self, chat_id: i64) -> Result<()> {
        let assistant_index = self
            .active_calls
            .get(&chat_id)
            .map(|c| c.assistant_index)
            .ok_or_else(|| anyhow!("no active voice chat in {chat_id}"))?;
        #[cfg(feature = "voice-native")]
        {
            let calls = self.get_or_init_calls(assistant_index)?;
            calls
                .resume(chat_id)
                .await
                .map_err(|e| anyhow!("resume failed: {e}"))?;
        }
        #[cfg(not(feature = "voice-native"))]
        {
            let _ = assistant_index;
            return Err(anyhow!("built without voice support (--features voice-native)"));
        }
        if let Some(mut call) = self.active_calls.get_mut(&chat_id) {
            call.status = CallStatus::Playing;
        }
        Ok(())
    }

    pub async fn mute_stream(&self, chat_id: i64, muted: bool) -> Result<()> {
        let assistant_index = self
            .active_calls
            .get(&chat_id)
            .map(|c| c.assistant_index)
            .ok_or_else(|| anyhow!("no active voice chat in {chat_id}"))?;
        #[cfg(feature = "voice-native")]
        {
            let calls = self.get_or_init_calls(assistant_index)?;
            if muted {
                calls.mute(chat_id).await.map_err(|e| anyhow!("mute failed: {e}"))?;
            } else {
                calls.unmute(chat_id).await.map_err(|e| anyhow!("unmute failed: {e}"))?;
            }
        }
        #[cfg(not(feature = "voice-native"))]
        {
            let _ = assistant_index;
            return Err(anyhow!("built without voice support (--features voice-native)"));
        }
        if let Some(mut call) = self.active_calls.get_mut(&chat_id) {
            call.muted = muted;
        }
        Ok(())
    }

    pub async fn seek_stream(&self, chat_id: i64, target_secs: u64) -> Result<()> {
        let (assistant_index, stream_url, is_video) = {
            let call = self
                .active_calls
                .get(&chat_id)
                .ok_or_else(|| anyhow!("no active voice chat in {chat_id}"))?;
            (
                call.assistant_index,
                call.current_track.stream_url.clone(),
                call.is_video,
            )
        };
        #[cfg(feature = "voice-native")]
        {
            let calls = self.get_or_init_calls(assistant_index)?;
            let offset = Duration::from_secs(target_secs);
            let source = if is_video {
                tgcalls::Source::from(stream_url.as_str()).video(tgcalls::VideoQuality::HD_720)
            } else {
                tgcalls::Source::from(stream_url.as_str()).audio_only()
            };
            calls
                .seek(chat_id, source, offset)
                .await
                .map_err(|e| anyhow!("seek failed: {e}"))?;
            self.last_started.insert(chat_id, Instant::now());
        }
        #[cfg(not(feature = "voice-native"))]
        {
            let _ = (assistant_index, stream_url, is_video);
            return Err(anyhow!("built without voice support (--features voice-native)"));
        }
        if let Some(mut call) = self.active_calls.get_mut(&chat_id) {
            call.current_track.position_secs = target_secs;
        }
        Ok(())
    }

    pub async fn stop_stream(&self, chat_id: i64) -> Result<()> {
        if let Some((_, call)) = self.active_calls.remove(&chat_id) {
            self.last_started.remove(&chat_id);
            #[cfg(feature = "voice-native")]
            if let Ok(calls) = self.get_or_init_calls(call.assistant_index) {
                if let Err(e) = calls.leave(chat_id).await {
                    warn!("leave voice chat {chat_id} failed: {e}");
                }
            }
            Self::cleanup_local_file(&call.current_track);
            info!("VoiceEngine left voice chat {chat_id}");
        }
        if let Some((panels, tg)) = self.player.get() {
            if let Some((_, old)) = panels.active.remove(&chat_id) {
                let _ = tg.delete_message(chat_id, old.message_id).await;
            }
        }
        Ok(())
    }

    pub fn active_voice_chats(&self) -> Vec<ActiveCall> {
        self.active_calls.iter().map(|e| e.value().clone()).collect()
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
mod tests {
    use super::*;

    #[tokio::test]
    async fn ffmpeg_real_pcm_streaming_pipeline() {
        let ver = VoiceEngine::verify_ffmpeg().await.expect("ffmpeg installed");
        assert!(ver.to_lowercase().contains("ffmpeg"));

        let out = Command::new("ffmpeg")
            .args([
                "-nostdin", "-hide_banner", "-loglevel", "error",
                "-f", "lavfi", "-i", "sine=frequency=440:duration=0.2",
                "-acodec", "pcm_s16le", "-ar", "48000", "-ac", "2", "-f", "s16le", "pipe:1",
            ])
            .output()
            .await
            .expect("spawn ffmpeg");
        assert!(out.status.success());
        assert!(out.stdout.len() >= 30_000, "got {} PCM bytes", out.stdout.len());
    }
}
