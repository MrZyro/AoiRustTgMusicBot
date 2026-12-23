//! Live Now Playing card, screenshot-style controls, 3-page menu, and
//! 18s progress ticker.
//!
//! Main panel layout (reference screenshot): NOW PLAYING header, quoted
//! title block, DURATION / PLAYED BY rows, a progress-bar button, then
//! REPLAY / PAUSE / SKIP and QUEUE / END QUEUE / AUTOPLAY rows. Button
//! labels are plain text with normal Unicode glyphs — never premium
//! custom emoji, which render blank without owner Premium.

use crate::core::database::Database;
use crate::core::music::{QueueManager, QueuedTrack, StreamKind};
use crate::utils::i18n::I18n;
use crate::utils::premium_emoji::escape_html;
use crate::utils::rich_msg::{format_lang, pbtn, pbtn_icon, BtnStyle, RichKeyboard, TgRichClient};
use dashmap::DashMap;
use std::sync::Arc;
use tokio::time::{interval, Duration};
use tracing::debug;

#[derive(Debug, Clone)]
pub struct ActivePanel {
    pub chat_id: i64,
    pub message_id: i32,
    pub vidid: String,
    pub menu_page: Option<u8>,
    pub is_rich: bool,
    pub queue_open: bool,
}

/// True when editing a panel can never succeed again (message deleted or
/// replaced, chat gone), so the live ticker should drop the stale panel
/// instead of retrying every tick.
fn is_permanent_edit_error(msg: &str) -> bool {
    let m = msg.to_ascii_lowercase();
    m.contains("message to edit not found")
        || m.contains("message can't be edited")
        || m.contains("message_id_invalid")
        || m.contains("chat not found")
}

#[derive(Clone, Default)]
pub struct PanelManager {
    pub active: Arc<DashMap<i64, ActivePanel>>,
    /// Wired from main (`with_i18n`); without it panels render the
    /// built-in English defaults below.
    i18n: Option<Arc<I18n>>,
    db: Option<Database>,
}

/// Localized panel strings for one chat. `get`/`fmt` look the key up in
/// `strings/langs/<lang>.yml` and fall back to the built-in English
/// default when the key is not translated yet, so panels never show a
/// raw key name.
#[derive(Clone, Default)]
pub struct PanelTexts {
    i18n: Option<Arc<I18n>>,
    lang: String,
}

impl PanelTexts {
    pub fn english() -> Self {
        Self {
            i18n: None,
            lang: "en".to_string(),
        }
    }

    fn get(&self, key: &str, default: &str) -> String {
        match &self.i18n {
            Some(i18n) => {
                let v = i18n.get(&self.lang, key);
                if v == key {
                    default.to_string()
                } else {
                    v
                }
            }
            None => default.to_string(),
        }
    }

    fn fmt(&self, key: &str, default: &str, args: &[&str]) -> String {
        format_lang(&self.get(key, default), args)
    }
}

/// Format seconds into `MM:SS` or `HH:MM:SS`.
pub fn fmt_secs(secs: u64) -> String {
    let h = secs / 3600;
    let m = (secs % 3600) / 60;
    let s = secs % 60;
    if h > 0 {
        format!("{h:02}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}

/// Screenshot-style progress bar: `──────●───────` (16 slots, dot moves
/// with playback percentage).
pub fn progress_bar(pct: f64) -> String {
    let slots = 16usize;
    let pos = ((pct.clamp(0.0, 100.0) / 100.0) * (slots - 1) as f64).round() as usize;
    (0..slots)
        .map(|i| if i == pos { '●' } else { '─' })
        .collect()
}

/// Duration like the reference panel: `2m 37s` (or `1h 2m 3s` / `37s`).
/// Falls back to the track's stored label for live/unknown durations.
pub fn fmt_duration_label(secs: u64, fallback: &str) -> String {
    if secs == 0 {
        return fallback.to_string();
    }
    let h = secs / 3600;
    let m = (secs % 3600) / 60;
    let sec = secs % 60;
    if h > 0 {
        format!("{h}h {m}m {sec}s")
    } else if m > 0 {
        format!("{m}m {sec}s")
    } else {
        format!("{sec}s")
    }
}

/// PLAYED BY value: autoplay tracks have no requester id and show
/// `AUTOPLAY`; user tracks show the requester's name as stored.
pub fn played_by_label(track: &QueuedTrack) -> String {
    if track.requested_by_id == 0 {
        "AUTOPLAY".to_string()
    } else {
        track.requested_by.clone()
    }
}

pub fn source_label(kind: StreamKind, texts: &PanelTexts) -> String {
    match kind {
        StreamKind::Audio => texts.get("panel_source_youtube_audio", "ʏᴏᴜᴛᴜʙᴇ ᴀᴜᴅɪᴏ"),
        StreamKind::Video => texts.get("panel_source_youtube_video", "ʏᴏᴜᴛᴜʙᴇ ᴠɪᴅᴇᴏ"),
        StreamKind::LiveRadio => texts.get("panel_source_live_stream", "ʟɪᴠᴇ sᴛʀᴇᴀᴍ"),
        StreamKind::TelegramAudio => texts.get("panel_source_telegram_audio", "ᴛᴇʟᴇɢʀᴀᴍ ᴀᴜᴅɪᴏ"),
        StreamKind::TelegramVideo => texts.get("panel_source_telegram_video", "ᴛᴇʟᴇɢʀᴀᴍ ᴠɪᴅᴇᴏ"),
    }
}

/// Build the Up Next block matching `rich_panels.py:_next_html`.
pub fn next_html(tracks: &[QueuedTrack], autoplay: bool, texts: &PanelTexts) -> String {
    if tracks.len() <= 1 {
        if autoplay {
            texts.fmt(
                "panel_up_next_autoplay",
                "{0} <i>ᴜᴘ ɴᴇxᴛ : ᴀᴜᴛᴏᴘʟᴀʏ ᴡɪʟʟ ᴀᴅᴅ ᴀ sɪᴍɪʟᴀʀ sᴏɴɢ</i>",
                &["🎵"],
            )
        } else {
            texts.fmt(
                "panel_up_next_empty",
                "{0} <i>ᴜᴘ ɴᴇxᴛ : ǫᴜᴇᴜᴇ ɪs ᴇᴍᴘᴛʏ — ᴜsᴇ /play ᴏʀ ᴛᴜʀɴ ᴏɴ ᴀᴜᴛᴏᴘʟᴀʏ</i>",
                &["🎵"],
            )
        }
    } else {
        let next = &tracks[1];
        let safe_title = escape_html(&next.title);
        let link = match next.source_url.as_deref() {
            Some(u) if !u.is_empty() => format!("<a href=\"{}\">{safe_title}</a>", escape_html(u)),
            _ => safe_title,
        };
        texts.fmt(
            "panel_up_next",
            "{0} <b>ᴜᴘ ɴᴇxᴛ :</b> {1}\n⏱ {2}  ·  👤 {3}",
            &[
                "⏭️",
                &link,
                &escape_html(&next.duration_label),
                &escape_html(&next.requested_by),
            ],
        )
    }
}

/// Plain HTML fallback for Bot API servers without rich messages.
pub fn now_playing_body(
    track: &QueuedTrack,
    tracks: &[QueuedTrack],
    autoplay: bool,
    texts: &PanelTexts,
) -> String {
    let safe_title = escape_html(&track.title);
    let title_link = match track.source_url.as_deref() {
        Some(u) if !u.is_empty() => format!("<a href=\"{}\">{safe_title}</a>", escape_html(u)),
        _ => safe_title,
    };
    let dur = escape_html(&fmt_duration_label(
        track.duration_secs,
        &track.duration_label,
    ));
    let user = escape_html(&played_by_label(track));
    let up_next = next_html(tracks, autoplay, texts);

    format!(
        "🎵 <b>{now_playing}</b>\n\n\
         <blockquote>❝ <i>{title_link}</i> ❞</blockquote>\n\n\
         ⏱ <b>{dur_lbl}</b>  |  {dur}\n\
         🎧 <b>{played_lbl}</b>  |  {user}\n\n\
         {up_next}",
        now_playing = texts.get("panel_np_now_playing", "NOW PLAYING"),
        dur_lbl = texts.get("panel_np_duration", "DURATION"),
        played_lbl = texts.get("panel_np_played_by", "PLAYED BY"),
    )
}

/// Render the controls inside the message bubble. All player buttons are callbacks.
fn rich_panel_html(track: &QueuedTrack, texts: &PanelTexts, rows: &RichKeyboard) -> String {
    let mut html = format!(
        r#"<h2>🎵 {}</h2><aside><b><i>{}</i></b></aside><table bordered striped><tr><td>⏱ <b>{}</b></td><td>{}</td></tr><tr><td>🎧 <b>{}</b></td><td><b>{}</b></td></tr></table>"#,
        escape_html(&texts.get("panel_np_now_playing", "NOW PLAYING")),
        escape_html(&track.title),
        escape_html(&texts.get("panel_np_duration", "DURATION")),
        escape_html(&fmt_duration_label(
            track.duration_secs,
            &track.duration_label
        )),
        escape_html(&texts.get("panel_np_played_by", "PLAYED BY")),
        escape_html(&played_by_label(track)),
    );
    for row in rows {
        html.push_str(r#"<tg-button-row align="center">"#);
        for button in row {
            let style = match button.style {
                Some(BtnStyle::Primary) => r#" style="primary""#,
                Some(BtnStyle::Success) => r#" style="success""#,
                Some(BtnStyle::Danger) => r#" style="danger""#,
                None => "",
            };
            if let Some(data) = &button.callback_data {
                html.push_str(&format!(
                    r#"<tg-button type="callback_data"{style} data="{}">{}</tg-button>"#,
                    escape_html(data),
                    escape_html(&button.text),
                ));
            }
        }
        html.push_str("</tg-button-row>");
    }
    html
}

fn player_rows(
    chat_id: i64,
    track: &QueuedTrack,
    paused: bool,
    autoplay: bool,
    queued: usize,
    page: Option<u8>,
    texts: &PanelTexts,
) -> RichKeyboard {
    // Telegram file IDs can exceed the 64-byte callback limit. Navigation
    // resolves the actual current track from the chat queue.
    let id = if track.id.len() <= 28 {
        track.id.as_str()
    } else {
        ""
    };
    if let Some(page) = page {
        return menu_pages_rows(chat_id, id, page, paused, texts);
    }
    let (duration, pct) = if track.duration_secs > 0 {
        (
            fmt_secs(track.duration_secs),
            track.position_secs as f64 * 100.0 / track.duration_secs as f64,
        )
    } else {
        (track.duration_label.clone(), 0.0)
    };
    main_rows(
        chat_id,
        id,
        &fmt_secs(track.position_secs),
        &duration,
        pct,
        paused,
        autoplay,
        queued,
        texts,
    )
}

/// Tap the time bar to access the extended player menu.
pub fn main_rows(
    chat_id: i64,
    vidid: &str,
    played: &str,
    dur: &str,
    pct: f64,
    paused: bool,
    autoplay: bool,
    queue_count: usize,
    texts: &PanelTexts,
) -> RichKeyboard {
    let timer = match dur {
        "" | "00:00" | "--:--" => played.to_owned(),
        "LIVE" => format!("🔴 {played}"),
        _ => format!("{played} {} {dur}", progress_bar(pct)),
    };
    let (pp_label, pp_style) = if paused {
        (
            format!("▶ {}", texts.get("panel_np_play", "PLAY")),
            BtnStyle::Success,
        )
    } else {
        (
            format!("❚❚ {}", texts.get("panel_np_pause", "PAUSE")),
            BtnStyle::Danger,
        )
    };
    let auto_label = if autoplay {
        format!("{}: {}", texts.get("panel_np_autoplay", "AUTOPLAY"), "ON")
    } else {
        format!("{}: {}", texts.get("panel_np_autoplay", "AUTOPLAY"), "OFF")
    };

    vec![
        // Row 1: live progress bar (tap opens controls)
        vec![pbtn(
            timer,
            format!("PanelMarkup {vidid}|{chat_id}"),
            Some(BtnStyle::Primary),
            None,
        )],
        // Row 2: REPLAY / PAUSE / SKIP
        vec![
            pbtn(
                format!("↻ {}", texts.get("panel_np_replay", "REPLAY")),
                format!("ADMIN Replay|{chat_id}"),
                Some(BtnStyle::Primary),
                None,
            ),
            pbtn(
                pp_label,
                format!("ADMIN Pp|{chat_id}"),
                Some(pp_style),
                None,
            ),
            pbtn(
                format!("» {}", texts.get("panel_np_skip", "SKIP")),
                format!("ADMIN Skip|{chat_id}"),
                Some(BtnStyle::Success),
                None,
            ),
        ],
        // Row 3: QUEUE · N / END QUEUE / AUTOPLAY: ON|OFF
        vec![
            pbtn(
                format!("☰ {} · {queue_count}", texts.get("panel_np_queue", "QUEUE")),
                format!("GetQueued g|{vidid}"),
                Some(BtnStyle::Primary),
                None,
            ),
            pbtn(
                format!("▢ {}", texts.get("panel_np_end_queue", "END QUEUE")),
                format!("ADMIN Stop|{chat_id}"),
                Some(BtnStyle::Success),
                None,
            ),
            pbtn(
                auto_label,
                format!("AutoplayToggle|{chat_id}"),
                if autoplay {
                    Some(BtnStyle::Danger)
                } else {
                    None
                },
                None,
            ),
        ],
    ]
}

/// Build the 3-page Controls Menu keyboard matching `rich_panels.py:menu_pages_rows`.
pub fn menu_pages_rows(
    chat_id: i64,
    vidid: &str,
    page: u8,
    paused: bool,
    texts: &PanelTexts,
) -> RichKeyboard {
    let p = page % 3;
    match p {
        0 => vec![
            vec![
                pbtn(
                    if paused { "▶ PLAY" } else { "❚❚ PAUSE" },
                    format!("ADMIN Pp|{chat_id}"),
                    Some(if paused {
                        BtnStyle::Success
                    } else {
                        BtnStyle::Danger
                    }),
                    None,
                ),
                pbtn(
                    "» SKIP",
                    format!("ADMIN Skip|{chat_id}"),
                    Some(BtnStyle::Success),
                    None,
                ),
                pbtn(
                    "▢ END QUEUE",
                    format!("ADMIN Stop|{chat_id}"),
                    Some(BtnStyle::Danger),
                    None,
                ),
            ],
            vec![
                pbtn(
                    texts.get("panel_btn_queue", "ǫᴜᴇᴜᴇ"),
                    format!("GetQueued g|{vidid}"),
                    Some(BtnStyle::Primary),
                    Some("QUEUE_LIST"),
                ),
                pbtn(
                    texts.get("panel_btn_loop", "ʟᴏᴏᴘ"),
                    format!("ADMIN Loop|{chat_id}"),
                    Some(BtnStyle::Primary),
                    Some("REPEAT"),
                ),
            ],
            vec![
                pbtn(
                    format!("➕ {}", texts.get("panel_btn_playlist", "ᴘʟᴀʏʟɪsᴛ")),
                    format!("add_playlist {vidid}"),
                    Some(BtnStyle::Success),
                    None,
                ),
                pbtn(
                    format!("✨ {}", texts.get("panel_btn_suggest", "sᴜɢɢᴇsᴛ")),
                    format!("GetSuggestions|{chat_id}"),
                    None,
                    None,
                ),
                pbtn("❌", "close", Some(BtnStyle::Danger), None),
            ],
            vec![
                pbtn_icon(
                    format!("Pages Back|0|{vidid}|{chat_id}"),
                    None,
                    "BACK_ARROW",
                ),
                pbtn_icon(
                    format!("MainMarkup {vidid}|{chat_id}"),
                    Some(BtnStyle::Primary),
                    "HOME",
                ),
                pbtn_icon(
                    format!("Pages Forw|0|{vidid}|{chat_id}"),
                    None,
                    "FORWARD_ARROW",
                ),
            ],
        ],
        1 => vec![
            vec![
                pbtn(
                    texts.get("panel_btn_mute", "ᴍᴜᴛᴇ"),
                    format!("ADMIN Mute|{chat_id}"),
                    Some(BtnStyle::Danger),
                    Some("VOLUME_MUTE"),
                ),
                pbtn(
                    texts.get("panel_btn_unmute", "ᴜɴᴍᴜᴛᴇ"),
                    format!("ADMIN Unmute|{chat_id}"),
                    Some(BtnStyle::Success),
                    Some("VOLUME_UP"),
                ),
            ],
            vec![
                pbtn(
                    texts.get("panel_btn_shuffle", "sʜᴜғғʟᴇ"),
                    format!("ADMIN Shuffle|{chat_id}"),
                    Some(BtnStyle::Primary),
                    Some("SHUFFLE"),
                ),
                pbtn(
                    texts.get("panel_btn_vote_skip", "ᴠᴏᴛᴇ-sᴋɪᴘ"),
                    format!("VSkip|{chat_id}"),
                    Some(BtnStyle::Primary),
                    Some("USERS_GROUP"),
                ),
            ],
            vec![
                pbtn_icon(
                    format!("Pages Back|1|{vidid}|{chat_id}"),
                    None,
                    "BACK_ARROW",
                ),
                pbtn_icon(
                    format!("MainMarkup {vidid}|{chat_id}"),
                    Some(BtnStyle::Primary),
                    "HOME",
                ),
                pbtn_icon(
                    format!("Pages Forw|1|{vidid}|{chat_id}"),
                    None,
                    "FORWARD_ARROW",
                ),
            ],
        ],
        _ => vec![
            vec![
                pbtn(
                    "-10s",
                    format!("ADMIN 1|{chat_id}"),
                    Some(BtnStyle::Primary),
                    Some("PREVIOUS_TRACK"),
                ),
                pbtn(
                    "+10s",
                    format!("ADMIN 2|{chat_id}"),
                    Some(BtnStyle::Primary),
                    Some("NEXT_TRACK"),
                ),
            ],
            vec![
                pbtn(
                    "-30s",
                    format!("ADMIN 3|{chat_id}"),
                    Some(BtnStyle::Primary),
                    Some("BACK_ARROW"),
                ),
                pbtn(
                    "+30s",
                    format!("ADMIN 4|{chat_id}"),
                    Some(BtnStyle::Primary),
                    Some("FORWARD_ARROW"),
                ),
            ],
            vec![
                pbtn_icon(
                    format!("Pages Back|2|{vidid}|{chat_id}"),
                    None,
                    "BACK_ARROW",
                ),
                pbtn_icon(
                    format!("MainMarkup {vidid}|{chat_id}"),
                    Some(BtnStyle::Primary),
                    "HOME",
                ),
                pbtn_icon(
                    format!("Pages Forw|2|{vidid}|{chat_id}"),
                    None,
                    "FORWARD_ARROW",
                ),
            ],
        ],
    }
}

impl PanelManager {
    pub fn new() -> Self {
        Self::default()
    }

    /// Wire localization (main): panel texts then follow each chat's
    /// `db.get_lang(chat_id)` language instead of English defaults.
    pub fn with_i18n(mut self, i18n: Arc<I18n>, db: Database) -> Self {
        self.i18n = Some(i18n);
        self.db = Some(db);
        self
    }

    async fn texts_for(&self, chat_id: i64) -> PanelTexts {
        let lang = match &self.db {
            Some(db) => db.get_lang(chat_id).await,
            None => "en".to_string(),
        };
        PanelTexts {
            i18n: self.i18n.clone(),
            lang,
        }
    }

    pub async fn spawn_now_playing(
        &self,
        tg: &TgRichClient,
        queue: &QueueManager,
        chat_id: i64,
        track: &QueuedTrack,
        autoplay: bool,
    ) -> anyhow::Result<i32> {
        let texts = self.texts_for(chat_id).await;
        let tracks = queue.list(chat_id);
        let rows = player_rows(
            chat_id,
            track,
            queue.is_paused(chat_id),
            autoplay,
            tracks.len().saturating_sub(1),
            None,
            &texts,
        );
        let html = rich_panel_html(track, &texts, &rows);
        let (message_id, is_rich) = match tg.send_rich_panel(chat_id, &html).await {
            Ok(id) => (id, true),
            Err(e) => {
                let reason = e.to_string();
                if !reason.contains("Bad Request") && !reason.contains("Not Found") {
                    return Err(e);
                }
                tracing::warn!("Using plain player in {chat_id}: {reason}");
                let body = now_playing_body(track, &tracks, autoplay, &texts);
                (
                    tg.send_message(chat_id, &body, Some(&rows), None, true)
                        .await?,
                    false,
                )
            }
        };
        let old = self.active.insert(
            chat_id,
            ActivePanel {
                chat_id,
                message_id,
                vidid: track.id.clone(),
                menu_page: None,
                is_rich,
                queue_open: false,
            },
        );
        if let Some(old) = old {
            let _ = tg.delete_message(chat_id, old.message_id).await;
        }
        Ok(message_id)
    }

    /// Embedded buttons must be edited with the rich body, including on timer ticks.
    async fn update_panel(
        &self,
        tg: &TgRichClient,
        queue: &QueueManager,
        panel: &ActivePanel,
        autoplay: bool,
    ) -> anyhow::Result<()> {
        let chat_id = panel.chat_id;
        let texts = self.texts_for(chat_id).await;
        let tracks = queue.list(chat_id);
        let Some(track) = tracks.first() else {
            return Ok(());
        };
        if track.id != panel.vidid
            || !self.active.get(&chat_id).is_some_and(|p| {
                !p.queue_open && p.message_id == panel.message_id && p.menu_page == panel.menu_page
            })
        {
            return Ok(());
        }
        let rows = player_rows(
            chat_id,
            track,
            queue.is_paused(chat_id),
            autoplay,
            tracks.len().saturating_sub(1),
            panel.menu_page,
            &texts,
        );
        if panel.is_rich {
            let html = rich_panel_html(track, &texts, &rows);
            tg.edit_rich_panel(chat_id, panel.message_id, &html).await
        } else {
            let body = now_playing_body(track, &tracks, autoplay, &texts);
            tg.edit_message(chat_id, panel.message_id, &body, Some(&rows), Some(false))
                .await
        }
    }

    pub async fn refresh_panel(
        &self,
        tg: &TgRichClient,
        queue: &QueueManager,
        chat_id: i64,
        autoplay: bool,
    ) {
        let Some(panel) = self.active.get(&chat_id).map(|p| p.clone()) else {
            return;
        };
        if let Err(e) = self.update_panel(tg, queue, &panel, autoplay).await {
            debug!("Player refresh skipped for {chat_id}: {e}");
        }
    }

    pub async fn set_page(
        &self,
        tg: &TgRichClient,
        queue: &QueueManager,
        chat_id: i64,
        message_id: i32,
        page: Option<u8>,
        autoplay: bool,
    ) {
        {
            let Some(mut panel) = self.active.get_mut(&chat_id) else {
                return;
            };
            if panel.message_id != message_id {
                return;
            }
            panel.queue_open = false;
            panel.menu_page = page.map(|p| p % 3);
        }
        self.refresh_panel(tg, queue, chat_id, autoplay).await;
    }

    /// Spawn background 18s live ticker that advances active tracks and refreshes progress bars.
    pub fn spawn_live_ticker(
        self,
        tg: TgRichClient,
        queue: QueueManager,
        autoplay_fn: Arc<dyn Fn(i64) -> bool + Send + Sync>,
    ) {
        tokio::spawn(async move {
            let mut tick = interval(Duration::from_secs(18));
            tick.tick().await; // skip immediate first tick
            loop {
                tick.tick().await;
                let panels: Vec<ActivePanel> =
                    self.active.iter().map(|e| e.value().clone()).collect();
                for panel in panels {
                    if panel.queue_open || panel.menu_page.is_some() {
                        continue;
                    }
                    if queue.is_paused(panel.chat_id) {
                        continue;
                    }
                    let Some(track) = queue.current(panel.chat_id) else {
                        self.active
                            .remove_if(&panel.chat_id, |_, p| p.message_id == panel.message_id);
                        continue;
                    };
                    if panel.vidid != track.id {
                        continue;
                    }
                    if let Err(e) = self
                        .update_panel(&tg, &queue, &panel, autoplay_fn(panel.chat_id))
                        .await
                    {
                        let msg = e.to_string();
                        if is_permanent_edit_error(&msg) {
                            // Panel message is gone (deleted/replaced): drop the
                            // stale panel so the ticker stops retrying a dead
                            // message every 18s. Only remove if it is still the
                            // same panel, not a newer one for this chat.
                            self.active
                                .remove_if(&panel.chat_id, |_, p| p.message_id == panel.message_id);
                            debug!(
                                "live ticker removed stale panel for {}: {msg}",
                                panel.chat_id
                            );
                        } else {
                            debug!("live ticker edit skipped for {}: {msg}", panel.chat_id);
                        }
                    }
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_screenshot_style_main_panel_and_3_page_menu() {
        let texts = PanelTexts::english();
        // 01:34 of 02:37 like the reference screenshot, queue empty.
        let rows = main_rows(
            -1001, "vid123", "01:34", "02:37", 59.9, false, true, 0, &texts,
        );
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].len(), 1);
        assert_eq!(
            rows[0][0].text,
            format!("01:34 {} 02:37", progress_bar(59.9))
        );
        assert!(rows[0][0].text.contains('●'));
        assert_eq!(
            rows[0][0].callback_data.as_deref(),
            Some("PanelMarkup vid123|-1001")
        );
        // Row 2: REPLAY / PAUSE / SKIP with existing callbacks.
        assert_eq!(rows[1].len(), 3);
        assert_eq!(rows[1][0].text, "↻ REPLAY");
        assert_eq!(
            rows[1][0].callback_data.as_deref(),
            Some("ADMIN Replay|-1001")
        );
        assert_eq!(rows[1][1].text, "❚❚ PAUSE");
        assert_eq!(rows[1][1].callback_data.as_deref(), Some("ADMIN Pp|-1001"));
        assert_eq!(rows[1][2].text, "» SKIP");
        assert_eq!(
            rows[1][2].callback_data.as_deref(),
            Some("ADMIN Skip|-1001")
        );
        // Row 3: QUEUE · 0 / END QUEUE / AUTOPLAY: ON.
        assert_eq!(rows[2].len(), 3);
        assert_eq!(rows[2][0].text, "☰ QUEUE · 0");
        assert_eq!(
            rows[2][0].callback_data.as_deref(),
            Some("GetQueued g|vid123")
        );
        assert_eq!(rows[2][1].text, "▢ END QUEUE");
        assert_eq!(
            rows[2][1].callback_data.as_deref(),
            Some("ADMIN Stop|-1001")
        );
        assert_eq!(rows[2][2].text, "AUTOPLAY: ON");
        assert_eq!(
            rows[2][2].callback_data.as_deref(),
            Some("AutoplayToggle|-1001")
        );
        // No premium custom-emoji icons anywhere (blank-button bug).
        assert!(rows
            .iter()
            .flatten()
            .all(|b| b.icon_custom_emoji_id.is_none()));
        assert!(rows.iter().flatten().all(|b| !b.text.trim().is_empty()));

        // Paused + autoplay off + queued tracks: PLAY, AUTOPLAY: OFF, count.
        let paused = main_rows(
            -1001, "vid123", "03:00", "--:--", 0.0, true, false, 3, &texts,
        );
        assert_eq!(paused[0][0].text, "03:00");
        assert_eq!(paused[1][1].text, "▶ PLAY");
        assert_eq!(paused[2][0].text, "☰ QUEUE · 3");
        assert_eq!(paused[2][2].text, "AUTOPLAY: OFF");
        for (on, off) in rows.iter().flatten().zip(paused.iter().flatten()) {
            assert_eq!(on.callback_data, off.callback_data);
        }

        let live = main_rows(
            -1001, "vid123", "03:00", "LIVE", 0.0, false, false, 0, &texts,
        );
        assert_eq!(live[0][0].text, "🔴 03:00");

        let p0 = menu_pages_rows(-1001, "vid123", 0, false, &texts);
        assert_eq!(p0.len(), 4);
        assert_eq!(p0[0][0].text, "❚❚ PAUSE");
        assert_eq!(
            p0[1][0].callback_data.as_deref(),
            Some("GetQueued g|vid123")
        );
        let p1 = menu_pages_rows(-1001, "vid123", 1, false, &texts);
        assert_eq!(p1[1][1].callback_data.as_deref(), Some("VSkip|-1001"));
        let p2 = menu_pages_rows(-1001, "vid123", 2, false, &texts);
        assert_eq!(p2[0][0].text, "⏮️ -10s");
        assert_eq!(p2[1][1].text, "➡️ +30s");
    }

    #[test]
    fn body_matches_screenshot_rows() {
        let texts = PanelTexts::english();
        let track = QueuedTrack {
            id: "vid123".into(),
            title: "Kuchu Puchu <Test>".into(),
            duration_secs: 157,
            duration_label: "02:37".into(),
            stream_url: String::new(),
            source_url: None,
            thumbnail: None,
            kind: StreamKind::Audio,
            requested_by: "Autoplay".into(),
            requested_by_id: 0,
            position_secs: 94,
        };
        let rows = player_rows(-1001, &track, false, true, 0, None, &texts);
        let html = rich_panel_html(&track, &texts, &rows);
        assert!(html.contains("<aside><b><i>Kuchu Puchu &lt;Test&gt;</i></b></aside>"));
        assert!(html.contains("<table bordered striped>"));
        assert!(html.contains("<td>2m 37s</td>"));
        assert!(html.contains("<td><b>AUTOPLAY</b></td>"));
        assert_eq!(html.matches("<tg-button-row ").count(), 3);
        assert_eq!(html.matches("<tg-button ").count(), 7);
        assert!(html.contains(r#"style="danger" data="ADMIN Pp|-1001">❚❚ PAUSE"#));
        assert!(html.contains(&format!("01:34 {} 02:37", progress_bar(59.9))));
        let mut long = track.clone();
        long.id = "x".repeat(150);
        long.requested_by_id = 1;
        long.requested_by = "A & <B>".into();
        for page in [None, Some(0), Some(1), Some(2)] {
            let rows = player_rows(i64::MIN, &long, true, false, 4, page, &texts);
            assert!(rows
                .iter()
                .flatten()
                .all(|b| b.callback_data.as_ref().unwrap().len() <= 64));
            assert!(rich_panel_html(&long, &texts, &rows).contains("A &amp; &lt;B&gt;"));
        }
        let body = now_playing_body(&track, std::slice::from_ref(&track), true, &texts);
        assert!(body.contains("🎵 <b>NOW PLAYING</b>"), "{body}");
        assert!(
            body.contains("<blockquote>❝ <i>Kuchu Puchu &lt;Test&gt;</i> ❞</blockquote>"),
            "{body}"
        );
        assert!(body.contains("⏱ <b>DURATION</b>  |  2m 37s"), "{body}");
        assert!(body.contains("🎧 <b>PLAYED BY</b>  |  AUTOPLAY"), "{body}");
        assert!(!body.contains("tg-emoji"), "{body}");

        let mut user_track = track.clone();
        user_track.requested_by = "Harsh".into();
        user_track.requested_by_id = 42;
        let body = now_playing_body(&user_track, &[user_track.clone()], false, &texts);
        assert!(body.contains("🎧 <b>PLAYED BY</b>  |  Harsh"), "{body}");
        assert_eq!(fmt_duration_label(3723, "x"), "1h 2m 3s");
        assert_eq!(fmt_duration_label(37, "x"), "37s");
        assert_eq!(fmt_duration_label(0, "LIVE"), "LIVE");
    }

    #[test]
    fn next_html_respects_autoplay_state() {
        // Autoplay ON + empty queue must not say "turn on autoplay".
        let texts = PanelTexts::english();
        let on = next_html(&[], true, &texts);
        assert!(on.contains("ᴀᴜᴛᴏᴘʟᴀʏ ᴡɪʟʟ ᴀᴅᴅ"), "{on}");
        let off = next_html(&[], false, &texts);
        assert!(off.contains("ᴛᴜʀɴ ᴏɴ ᴀᴜᴛᴏᴘʟᴀʏ"), "{off}");
    }
    #[test]
    fn permanent_edit_errors_drop_stale_panel() {
        assert!(is_permanent_edit_error(
            "Telegram API editMessageReplyMarkup failed: Bad Request: message to edit not found"
        ));
        assert!(is_permanent_edit_error("Bad Request: MESSAGE_ID_INVALID"));
        assert!(!is_permanent_edit_error(
            "Telegram API editMessageReplyMarkup failed: Bad Request: message is not modified"
        ));
        assert!(!is_permanent_edit_error("network timeout"));
    }
}
