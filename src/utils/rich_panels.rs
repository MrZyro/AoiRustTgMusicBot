//! Live Now Playing card, 5-row controls, 3-page menu, and 18s progress ticker.
//!
//! 1:1 port of `AoiMusic/utils/rich_panels.py`.

use crate::core::database::Database;
use crate::core::music::{QueueManager, QueuedTrack, StreamKind};
use crate::utils::i18n::I18n;
use crate::utils::premium_emoji::{escape_html, pe};
use crate::utils::rich_msg::{format_lang, pbtn, pbtn_icon, BtnStyle, RichKeyboard, TgRichClient};
use crate::utils::thumbnails::build_now_playing_card;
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
    pub is_photo: bool,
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

/// Exact 10-slot Xeno progress bar from `AoiMusic/utils/rich_panels.py:_xeno_bar`.
pub fn xeno_bar(pct: f64) -> &'static str {
    if pct <= 10.0 {
        "◉—————————"
    } else if pct <= 20.0 {
        "—◉————————"
    } else if pct <= 30.0 {
        "——◉———————"
    } else if pct <= 40.0 {
        "———◉——————"
    } else if pct <= 50.0 {
        "————◉—————"
    } else if pct <= 60.0 {
        "—————◉————"
    } else if pct <= 70.0 {
        "——————◉———"
    } else if pct <= 80.0 {
        "———————◉——"
    } else if pct <= 95.0 {
        "————————◉—"
    } else {
        "—————————◉"
    }
}

pub fn source_label(kind: StreamKind, texts: &PanelTexts) -> String {
    match kind {
        StreamKind::Audio => texts.get("panel_source_youtube_audio", "ʏᴏᴜᴛᴜʙᴇ ᴀᴜᴅɪᴏ"),
        StreamKind::Video => texts.get("panel_source_youtube_video", "ʏᴏᴜᴛᴜʙᴇ ᴠɪᴅᴇᴏ"),
        StreamKind::LiveRadio => texts.get("panel_source_live_stream", "ʟɪᴠᴇ sᴛʀᴇᴀᴍ"),
        StreamKind::TelegramAudio => {
            texts.get("panel_source_telegram_audio", "ᴛᴇʟᴇɢʀᴀᴍ ᴀᴜᴅɪᴏ")
        }
        StreamKind::TelegramVideo => {
            texts.get("panel_source_telegram_video", "ᴛᴇʟᴇɢʀᴀᴍ ᴠɪᴅᴇᴏ")
        }
    }
}

/// Build the Up Next block matching `rich_panels.py:_next_html`.
pub fn next_html(tracks: &[QueuedTrack], autoplay: bool, texts: &PanelTexts) -> String {
    if tracks.len() <= 1 {
        if autoplay {
            texts.fmt(
                "panel_up_next_autoplay",
                "{0} <i>ᴜᴘ ɴᴇxᴛ : ᴀᴜᴛᴏᴘʟᴀʏ ᴡɪʟʟ ᴀᴅᴅ ᴀ sɪᴍɪʟᴀʀ sᴏɴɢ</i>",
                &[&pe("MUSIC_SINGLE")],
            )
        } else {
            texts.fmt(
                "panel_up_next_empty",
                "{0} <i>ᴜᴘ ɴᴇxᴛ : ǫᴜᴇᴜᴇ ɪs ᴇᴍᴘᴛʏ — ᴜsᴇ /play ᴏʀ ᴛᴜʀɴ ᴏɴ ᴀᴜᴛᴏᴘʟᴀʏ</i>",
                &[&pe("MUSIC_SINGLE")],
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
                &pe("NEXT_TRACK"),
                &link,
                &escape_html(&next.duration_label),
                &escape_html(&next.requested_by),
            ],
        )
    }
}

/// Build the exact Now Playing HTML caption matching `rich_panels.py:_body`.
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
    let dur = escape_html(&track.duration_label);
    let user = escape_html(&track.requested_by);
    let src = source_label(track.kind, texts);
    let up_next = next_html(tracks, autoplay, texts);

    format!(
        "<blockquote>{eq} <b>{started}</b> {notes}\n\n\
         {note} <b>{title_lbl}</b> {title_link}\n\
         {clk} <b>{dur_lbl}</b> {dur} {minutes}\n\
         {usr} <b>{req_lbl}</b> {user}\n\
         {bolt} <b>{src_lbl}</b> {src}</blockquote>\n\n\
         {up_next}",
        eq = pe("EQUALIZER"),
        started = texts.get("panel_started_streaming", "sᴛᴀʀᴛᴇᴅ sᴛʀᴇᴀᴍɪɴɢ"),
        notes = pe("DOUBLE_MUSIC_NOTES"),
        note = pe("MUSIC_NOTE"),
        title_lbl = texts.get("panel_title_label", "ᴛɪᴛʟᴇ :"),
        clk = pe("CLOCK_DURATION"),
        dur_lbl = texts.get("panel_duration_label", "ᴅᴜʀᴀᴛɪᴏɴ :"),
        minutes = texts.get("panel_minutes", "ᴍɪɴᴜᴛᴇs"),
        usr = pe("USER"),
        req_lbl = texts.get("panel_requested_by_label", "ʀᴇǫᴜᴇsᴛᴇᴅ ʙʏ :"),
        bolt = pe("BOLT_FAST"),
        src_lbl = texts.get("panel_source_label", "sᴏᴜʀᴄᴇ :"),
    )
}

/// Build the exact 5-row Now Playing inline keyboard matching `rich_panels.py:_rows`.
pub fn main_rows(
    chat_id: i64,
    vidid: &str,
    played: &str,
    dur: &str,
    pct: f64,
    paused: bool,
    autoplay: bool,
    texts: &PanelTexts,
) -> RichKeyboard {
    let bar = xeno_bar(pct);
    let pp_style = if paused { BtnStyle::Success } else { BtnStyle::Primary };
    let pp_emoji = if paused { "PLAY" } else { "PAUSE" };

    let auto_label = if autoplay {
        texts.get("panel_btn_auto_on", "ᴀᴜᴛᴏ : ᴏɴ")
    } else {
        texts.get("panel_btn_auto_off", "ᴀᴜᴛᴏ : ᴏғғ")
    };
    let auto_style = if autoplay { Some(BtnStyle::Success) } else { None };
    let auto_emoji = if autoplay { "SPARKLES_AI" } else { "BAN_BLOCK" };

    vec![
        // Row 1: live progress bar
        vec![pbtn(
            format!("{played} {bar} {dur}"),
            "GetTimer",
            Some(BtnStyle::Success),
            Some("TIMER"),
        )],
        // Row 2: 4 controls, normal emoji + label (never blank)
        vec![
            pbtn_icon(format!("ADMIN Pp|{chat_id}"), Some(pp_style), pp_emoji),
            pbtn_icon(format!("ADMIN Replay|{chat_id}"), Some(BtnStyle::Primary), "REPEAT"),
            pbtn_icon(format!("ADMIN Skip|{chat_id}"), Some(BtnStyle::Primary), "NEXT_TRACK"),
            pbtn_icon(format!("ADMIN Stop|{chat_id}"), Some(BtnStyle::Danger), "STOP"),
        ],
        // Row 3: Playlist + Autoplay toggle
        vec![
            pbtn(
                texts.get("panel_btn_playlist", "ᴘʟᴀʏʟɪsᴛ"),
                format!("add_playlist {vidid}"),
                Some(BtnStyle::Success),
                Some("PLUS"),
            ),
            pbtn(
                auto_label,
                format!("AutoplayToggle|{chat_id}"),
                auto_style,
                Some(auto_emoji),
            ),
        ],
        // Row 4: Suggest + Menu
        vec![
            pbtn(
                texts.get("panel_btn_suggest", "sᴜɢɢᴇsᴛ"),
                format!("GetSuggestions|{chat_id}"),
                None,
                Some("SPARKLES_AI"),
            ),
            pbtn(
                texts.get("panel_btn_menu", "ᴍᴇɴᴜ"),
                format!("PanelMarkup {vidid}|{chat_id}"),
                Some(BtnStyle::Primary),
                Some("SLIDERS_EQ"),
            ),
        ],
        // Row 5: Close
        vec![pbtn(texts.get("CLOSE_BUTTON", "ᴄʟᴏsᴇ"), "close", Some(BtnStyle::Danger), Some("CLOSE"))],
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
                    if paused {
                        texts.get("panel_btn_resume", "ʀᴇsᴜᴍᴇ")
                    } else {
                        texts.get("panel_btn_pause", "ᴘᴀᴜsᴇ")
                    },
                    format!("ADMIN Pp|{chat_id}"),
                    Some(if paused { BtnStyle::Success } else { BtnStyle::Primary }),
                    Some(if paused { "PLAY" } else { "PAUSE" }),
                ),
                pbtn(
                    texts.get("panel_btn_skip", "sᴋɪᴘ"),
                    format!("ADMIN Skip|{chat_id}"),
                    Some(BtnStyle::Primary),
                    Some("NEXT_TRACK"),
                ),
                pbtn(
                    texts.get("panel_btn_stop", "sᴛᴏᴘ"),
                    format!("ADMIN Stop|{chat_id}"),
                    Some(BtnStyle::Danger),
                    Some("STOP"),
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
                    texts.get("panel_btn_prev", "ᴘʀᴇᴠ"),
                    format!("Pages Back|0|{vidid}|{chat_id}"),
                    None,
                    Some("BACK_ARROW"),
                ),
                pbtn(
                    texts.get("BACK_BUTTON", "ʙᴀᴄᴋ"),
                    format!("MainMarkup {vidid}|{chat_id}"),
                    Some(BtnStyle::Primary),
                    Some("HOME"),
                ),
                pbtn(
                    texts.get("panel_btn_next", "ɴᴇxᴛ"),
                    format!("Pages Forw|0|{vidid}|{chat_id}"),
                    None,
                    Some("FORWARD_ARROW"),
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
                pbtn(
                    texts.get("panel_btn_prev", "ᴘʀᴇᴠ"),
                    format!("Pages Back|1|{vidid}|{chat_id}"),
                    None,
                    Some("BACK_ARROW"),
                ),
                pbtn(
                    texts.get("BACK_BUTTON", "ʙᴀᴄᴋ"),
                    format!("MainMarkup {vidid}|{chat_id}"),
                    Some(BtnStyle::Primary),
                    Some("HOME"),
                ),
                pbtn(
                    texts.get("panel_btn_next", "ɴᴇxᴛ"),
                    format!("Pages Forw|1|{vidid}|{chat_id}"),
                    None,
                    Some("FORWARD_ARROW"),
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
                pbtn(
                    texts.get("panel_btn_prev", "ᴘʀᴇᴠ"),
                    format!("Pages Back|2|{vidid}|{chat_id}"),
                    None,
                    Some("BACK_ARROW"),
                ),
                pbtn(
                    texts.get("BACK_BUTTON", "ʙᴀᴄᴋ"),
                    format!("MainMarkup {vidid}|{chat_id}"),
                    Some(BtnStyle::Primary),
                    Some("HOME"),
                ),
                pbtn(
                    texts.get("panel_btn_next", "ɴᴇxᴛ"),
                    format!("Pages Forw|2|{vidid}|{chat_id}"),
                    None,
                    Some("FORWARD_ARROW"),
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

    /// Generate thumbnail, send Now Playing photo card, replace any old panel, and track it.
    pub async fn spawn_now_playing(
        &self,
        tg: &TgRichClient,
        queue: &QueueManager,
        chat_id: i64,
        track: &QueuedTrack,
        autoplay: bool,
    ) -> anyhow::Result<i32> {
        // Delete previous Now Playing panel for this chat if present
        if let Some((_, old)) = self.active.remove(&chat_id) {
            let _ = tg.delete_message(chat_id, old.message_id).await;
        }

        let texts = self.texts_for(chat_id).await;
        let tracks = queue.list(chat_id);
        let caption = now_playing_body(track, &tracks, autoplay, &texts);
        let played = fmt_secs(track.position_secs);
        let pct = if track.duration_secs > 0 {
            (track.position_secs as f64 / track.duration_secs as f64) * 100.0
        } else {
            0.0
        };
        let kb = main_rows(
            chat_id,
            &track.id,
            &played,
            &track.duration_label,
            pct,
            queue.is_paused(chat_id),
            autoplay,
            &texts,
        );

        let card_path = build_now_playing_card(
            &track.title,
            "AoiMusic",
            &track.duration_label,
            &track.requested_by,
            &played,
            track.thumbnail.as_deref(),
        )
        .await
        .ok();

        let (msg_id, is_photo) = if let Some(path) = card_path {
            match tg
                .send_photo_file(chat_id, &path, &caption, Some(&kb), None)
                .await
            {
                Ok(id) => (id, true),
                Err(_) => {
                    let id = tg
                        .send_message(chat_id, &caption, Some(&kb), None, true)
                        .await?;
                    (id, false)
                }
            }
        } else {
            let id = tg
                .send_message(chat_id, &caption, Some(&kb), None, true)
                .await?;
            (id, false)
        };

        self.active.insert(
            chat_id,
            ActivePanel {
                chat_id,
                message_id: msg_id,
                vidid: track.id.clone(),
                menu_page: None,
                is_photo,
            },
        );
        Ok(msg_id)
    }

    /// Refresh the active panel's caption & keyboard (respecting whether main or menu view is open).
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
        let Some(track) = queue.current(chat_id) else {
            return;
        };
        let texts = self.texts_for(chat_id).await;
        let tracks = queue.list(chat_id);
        let paused = queue.is_paused(chat_id);
        let kb = match panel.menu_page {
            Some(page) => menu_pages_rows(chat_id, &track.id, page, paused, &texts),
            None => {
                let played = fmt_secs(track.position_secs);
                let pct = if track.duration_secs > 0 {
                    (track.position_secs as f64 / track.duration_secs as f64) * 100.0
                } else {
                    0.0
                };
                main_rows(
                    chat_id,
                    &track.id,
                    &played,
                    &track.duration_label,
                    pct,
                    paused,
                    autoplay,
                    &texts,
                )
            }
        };
        let caption = now_playing_body(&track, &tracks, autoplay, &texts);
        let _ = tg
            .edit_message(
                chat_id,
                panel.message_id,
                &caption,
                Some(&kb),
                Some(panel.is_photo),
            )
            .await;
    }

    /// Switch the Now Playing panel to a specific 3-page controls menu page.
    pub async fn show_menu(
        &self,
        tg: &TgRichClient,
        queue: &QueueManager,
        chat_id: i64,
        message_id: i32,
        vidid: &str,
        page: u8,
    ) {
        let p = page % 3;
        if let Some(mut entry) = self.active.get_mut(&chat_id) {
            entry.menu_page = Some(p);
        }
        let paused = queue.is_paused(chat_id);
        let texts = self.texts_for(chat_id).await;
        let kb = menu_pages_rows(chat_id, vidid, p, paused, &texts);
        let _ = tg.edit_reply_markup(chat_id, message_id, &kb).await;
    }

    /// Return the Now Playing panel from the 3-page controls menu back to the 5-row main buttons.
    pub async fn show_main(
        &self,
        tg: &TgRichClient,
        queue: &QueueManager,
        chat_id: i64,
        message_id: i32,
        vidid: &str,
        autoplay: bool,
    ) {
        if let Some(mut entry) = self.active.get_mut(&chat_id) {
            entry.menu_page = None;
        }
        let paused = queue.is_paused(chat_id);
        let (played, dur, pct) = if let Some(track) = queue.current(chat_id) {
            let pct = if track.duration_secs > 0 {
                (track.position_secs as f64 / track.duration_secs as f64) * 100.0
            } else {
                0.0
            };
            (fmt_secs(track.position_secs), track.duration_label, pct)
        } else {
            ("00:00".to_string(), "00:00".to_string(), 0.0)
        };
        let texts = self.texts_for(chat_id).await;
        let kb = main_rows(chat_id, vidid, &played, &dur, pct, paused, autoplay, &texts);
        let _ = tg.edit_reply_markup(chat_id, message_id, &kb).await;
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
                    if panel.menu_page.is_some() {
                        continue;
                    }
                    if queue.is_paused(panel.chat_id) {
                        continue;
                    }
                    let Some(track) = queue.tick_position(panel.chat_id, 18) else {
                        self.active.remove(&panel.chat_id);
                        continue;
                    };
                    let played = fmt_secs(track.position_secs);
                    let pct = if track.duration_secs > 0 {
                        (track.position_secs as f64 / track.duration_secs as f64) * 100.0
                    } else {
                        0.0
                    };
                    let texts = self.texts_for(panel.chat_id).await;
                    let kb = main_rows(
                        panel.chat_id,
                        &track.id,
                        &played,
                        &track.duration_label,
                        pct,
                        false,
                        autoplay_fn(panel.chat_id),
                        &texts,
                    );
                    if let Err(e) = tg.edit_reply_markup(panel.chat_id, panel.message_id, &kb).await {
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
    fn builds_exact_5_row_main_panel_and_3_page_menu() {
        let texts = PanelTexts::english();
        let rows = main_rows(-1001, "vid123", "01:10", "04:28", 26.0, false, true, &texts);
        assert_eq!(rows.len(), 5);
        assert_eq!(rows[0][0].text, "⏱️ 01:10 ——◉——————— 04:28");
        assert_eq!(rows[0][0].callback_data.as_deref(), Some("GetTimer"));
        assert_eq!(rows[1].len(), 4);
        assert_eq!(rows[1][0].text, "⏸️ Pause");
        assert_eq!(rows[1][1].text, "🔁 Replay");
        assert_eq!(rows[1][2].text, "⏭️ Skip");
        assert_eq!(rows[1][3].text, "⏹️ Stop");
        assert!(rows.iter().flatten().all(|b| b.icon_custom_emoji_id.is_none()));
        assert_eq!(rows[1][0].callback_data.as_deref(), Some("ADMIN Pp|-1001"));
        assert_eq!(rows[2][0].text, "➕ ᴘʟᴀʏʟɪsᴛ");
        assert_eq!(rows[2][1].text, "✨ ᴀᴜᴛᴏ : ᴏɴ");
        assert_eq!(rows[3][0].text, "✨ sᴜɢɢᴇsᴛ");
        assert_eq!(rows[3][1].text, "🎚️ ᴍᴇɴᴜ");
        assert_eq!(rows[4][0].text, "❌ ᴄʟᴏsᴇ");

        let p0 = menu_pages_rows(-1001, "vid123", 0, false, &texts);
        assert_eq!(p0.len(), 3);
        assert_eq!(p0[0][0].text, "⏸️ ᴘᴀᴜsᴇ");
        assert_eq!(p0[1][0].callback_data.as_deref(), Some("GetQueued g|vid123"));
        let p1 = menu_pages_rows(-1001, "vid123", 1, false, &texts);
        assert_eq!(p1[1][1].callback_data.as_deref(), Some("VSkip|-1001"));
        let p2 = menu_pages_rows(-1001, "vid123", 2, false, &texts);
        assert_eq!(p2[0][0].text, "⏮️ -10s");
        assert_eq!(p2[1][1].text, "➡️ +30s");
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
