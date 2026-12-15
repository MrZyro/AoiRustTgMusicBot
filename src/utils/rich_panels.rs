//! Live Now Playing card, 5-row controls, 3-page menu, and 18s progress ticker.
//!
//! 1:1 port of `AoiMusic/utils/rich_panels.py`.

use crate::core::music::{QueueManager, QueuedTrack, StreamKind};
use crate::utils::premium_emoji::{escape_html, pe};
use crate::utils::rich_msg::{pbtn, pbtn_icon, BtnStyle, RichKeyboard, TgRichClient};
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

#[derive(Clone, Default)]
pub struct PanelManager {
    pub active: Arc<DashMap<i64, ActivePanel>>,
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

pub fn source_label(kind: StreamKind) -> &'static str {
    match kind {
        StreamKind::Audio => "ʏᴏᴜᴛᴜʙᴇ ᴀᴜᴅɪᴏ",
        StreamKind::Video => "ʏᴏᴜᴛᴜʙᴇ ᴠɪᴅᴇᴏ",
        StreamKind::LiveRadio => "ʟɪᴠᴇ sᴛʀᴇᴀᴍ",
        StreamKind::TelegramAudio => "ᴛᴇʟᴇɢʀᴀᴍ ᴀᴜᴅɪᴏ",
        StreamKind::TelegramVideo => "ᴛᴇʟᴇɢʀᴀᴍ ᴠɪᴅᴇᴏ",
    }
}

/// Build the Up Next block matching `rich_panels.py:_next_html`.
pub fn next_html(tracks: &[QueuedTrack], autoplay: bool) -> String {
    if tracks.len() <= 1 {
        if autoplay {
            format!(
                "{} <i>ᴜᴘ ɴᴇxᴛ : ᴀᴜᴛᴏᴘʟᴀʏ ᴡɪʟʟ ᴀᴅᴅ ᴀ sɪᴍɪʟᴀʀ sᴏɴɢ</i>",
                pe("MUSIC_SINGLE")
            )
        } else {
            format!(
                "{} <i>ᴜᴘ ɴᴇxᴛ : ǫᴜᴇᴜᴇ ɪs ᴇᴍᴘᴛʏ — ᴜsᴇ /play ᴏʀ ᴛᴜʀɴ ᴏɴ ᴀᴜᴛᴏᴘʟᴀʏ</i>",
                pe("MUSIC_SINGLE")
            )
        }
    } else {
        let next = &tracks[1];
        let safe_title = escape_html(&next.title);
        let link = match next.source_url.as_deref() {
            Some(u) if !u.is_empty() => format!("<a href=\"{}\">{safe_title}</a>", escape_html(u)),
            _ => safe_title,
        };
        format!(
            "{} <b>ᴜᴘ ɴᴇxᴛ :</b> {link}\n⏱ {}  ·  👤 {}",
            pe("NEXT_TRACK"),
            escape_html(&next.duration_label),
            escape_html(&next.requested_by)
        )
    }
}

/// Build the exact Now Playing HTML caption matching `rich_panels.py:_body`.
pub fn now_playing_body(track: &QueuedTrack, tracks: &[QueuedTrack], autoplay: bool) -> String {
    let safe_title = escape_html(&track.title);
    let title_link = match track.source_url.as_deref() {
        Some(u) if !u.is_empty() => format!("<a href=\"{}\">{safe_title}</a>", escape_html(u)),
        _ => safe_title,
    };
    let dur = escape_html(&track.duration_label);
    let user = escape_html(&track.requested_by);
    let src = source_label(track.kind);
    let up_next = next_html(tracks, autoplay);

    format!(
        "<blockquote>{eq} <b>sᴛᴀʀᴛᴇᴅ sᴛʀᴇᴀᴍɪɴɢ</b> {notes}\n\n\
         {note} <b>ᴛɪᴛʟᴇ :</b> {title_link}\n\
         {clk} <b>ᴅᴜʀᴀᴛɪᴏɴ :</b> {dur} ᴍɪɴᴜᴛᴇs\n\
         {usr} <b>ʀᴇǫᴜᴇsᴛᴇᴅ ʙʏ :</b> {user}\n\
         {bolt} <b>sᴏᴜʀᴄᴇ :</b> {src}</blockquote>\n\n\
         {up_next}",
        eq = pe("EQUALIZER"),
        notes = pe("DOUBLE_MUSIC_NOTES"),
        note = pe("MUSIC_NOTE"),
        clk = pe("CLOCK_DURATION"),
        usr = pe("USER"),
        bolt = pe("BOLT_FAST"),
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
) -> RichKeyboard {
    let bar = xeno_bar(pct);
    let pp_style = if paused { BtnStyle::Success } else { BtnStyle::Primary };
    let pp_emoji = if paused { "PLAY" } else { "PAUSE" };

    let auto_label = if autoplay { "ᴀᴜᴛᴏ : ᴏɴ" } else { "ᴀᴜᴛᴏ : ᴏғғ" };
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
        // Row 2: 4 icon-only controls (BLANK_BTN_TEXT + custom emoji)
        vec![
            pbtn_icon(format!("ADMIN Pp|{chat_id}"), Some(pp_style), pp_emoji),
            pbtn_icon(format!("ADMIN Replay|{chat_id}"), Some(BtnStyle::Primary), "REPEAT"),
            pbtn_icon(format!("ADMIN Skip|{chat_id}"), Some(BtnStyle::Primary), "NEXT_TRACK"),
            pbtn_icon(format!("ADMIN Stop|{chat_id}"), Some(BtnStyle::Danger), "STOP"),
        ],
        // Row 3: Playlist + Autoplay toggle
        vec![
            pbtn(
                "ᴘʟᴀʏʟɪsᴛ",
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
                "sᴜɢɢᴇsᴛ",
                format!("GetSuggestions|{chat_id}"),
                None,
                Some("SPARKLES_AI"),
            ),
            pbtn(
                "ᴍᴇɴᴜ",
                format!("PanelMarkup {vidid}|{chat_id}"),
                Some(BtnStyle::Primary),
                Some("SLIDERS_EQ"),
            ),
        ],
        // Row 5: Close
        vec![pbtn("ᴄʟᴏsᴇ", "close", Some(BtnStyle::Danger), Some("CLOSE"))],
    ]
}

/// Build the 3-page Controls Menu keyboard matching `rich_panels.py:menu_pages_rows`.
pub fn menu_pages_rows(chat_id: i64, vidid: &str, page: u8, paused: bool) -> RichKeyboard {
    let p = page % 3;
    match p {
        0 => vec![
            vec![
                pbtn(
                    if paused { "ʀᴇsᴜᴍᴇ" } else { "ᴘᴀᴜsᴇ" },
                    format!("ADMIN Pp|{chat_id}"),
                    Some(if paused { BtnStyle::Success } else { BtnStyle::Primary }),
                    Some(if paused { "PLAY" } else { "PAUSE" }),
                ),
                pbtn(
                    "sᴋɪᴘ",
                    format!("ADMIN Skip|{chat_id}"),
                    Some(BtnStyle::Primary),
                    Some("NEXT_TRACK"),
                ),
                pbtn(
                    "sᴛᴏᴘ",
                    format!("ADMIN Stop|{chat_id}"),
                    Some(BtnStyle::Danger),
                    Some("STOP"),
                ),
            ],
            vec![
                pbtn(
                    "ǫᴜᴇᴜᴇ",
                    format!("GetQueued g|{vidid}"),
                    Some(BtnStyle::Primary),
                    Some("QUEUE_LIST"),
                ),
                pbtn(
                    "ʟᴏᴏᴘ",
                    format!("ADMIN Loop|{chat_id}"),
                    Some(BtnStyle::Primary),
                    Some("REPEAT"),
                ),
            ],
            vec![
                pbtn(
                    "ᴘʀᴇᴠ",
                    format!("Pages Back|0|{vidid}|{chat_id}"),
                    None,
                    Some("BACK_ARROW"),
                ),
                pbtn(
                    "ʙᴀᴄᴋ",
                    format!("MainMarkup {vidid}|{chat_id}"),
                    Some(BtnStyle::Primary),
                    Some("HOME"),
                ),
                pbtn(
                    "ɴᴇxᴛ",
                    format!("Pages Forw|0|{vidid}|{chat_id}"),
                    None,
                    Some("FORWARD_ARROW"),
                ),
            ],
        ],
        1 => vec![
            vec![
                pbtn(
                    "ᴍᴜᴛᴇ",
                    format!("ADMIN Mute|{chat_id}"),
                    Some(BtnStyle::Danger),
                    Some("VOLUME_MUTE"),
                ),
                pbtn(
                    "ᴜɴᴍᴜᴛᴇ",
                    format!("ADMIN Unmute|{chat_id}"),
                    Some(BtnStyle::Success),
                    Some("VOLUME_UP"),
                ),
            ],
            vec![
                pbtn(
                    "sʜᴜғғʟᴇ",
                    format!("ADMIN Shuffle|{chat_id}"),
                    Some(BtnStyle::Primary),
                    Some("SHUFFLE"),
                ),
                pbtn(
                    "ᴠᴏᴛᴇ-sᴋɪᴘ",
                    format!("VSkip|{chat_id}"),
                    Some(BtnStyle::Primary),
                    Some("USERS_GROUP"),
                ),
            ],
            vec![
                pbtn(
                    "ᴘʀᴇᴠ",
                    format!("Pages Back|1|{vidid}|{chat_id}"),
                    None,
                    Some("BACK_ARROW"),
                ),
                pbtn(
                    "ʙᴀᴄᴋ",
                    format!("MainMarkup {vidid}|{chat_id}"),
                    Some(BtnStyle::Primary),
                    Some("HOME"),
                ),
                pbtn(
                    "ɴᴇxᴛ",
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
                    "ᴘʀᴇᴠ",
                    format!("Pages Back|2|{vidid}|{chat_id}"),
                    None,
                    Some("BACK_ARROW"),
                ),
                pbtn(
                    "ʙᴀᴄᴋ",
                    format!("MainMarkup {vidid}|{chat_id}"),
                    Some(BtnStyle::Primary),
                    Some("HOME"),
                ),
                pbtn(
                    "ɴᴇxᴛ",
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

        let tracks = queue.list(chat_id);
        let caption = now_playing_body(track, &tracks, autoplay);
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
        let tracks = queue.list(chat_id);
        let paused = queue.is_paused(chat_id);
        let kb = match panel.menu_page {
            Some(page) => menu_pages_rows(chat_id, &track.id, page, paused),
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
                )
            }
        };
        let caption = now_playing_body(&track, &tracks, autoplay);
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
        let kb = menu_pages_rows(chat_id, vidid, p, paused);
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
        let kb = main_rows(chat_id, vidid, &played, &dur, pct, paused, autoplay);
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
                    let kb = main_rows(
                        panel.chat_id,
                        &track.id,
                        &played,
                        &track.duration_label,
                        pct,
                        false,
                        autoplay_fn(panel.chat_id),
                    );
                    if let Err(e) = tg.edit_reply_markup(panel.chat_id, panel.message_id, &kb).await {
                        debug!("live ticker edit skipped for {}: {e}", panel.chat_id);
                    }
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::premium_emoji::BLANK_BTN_TEXT;

    #[test]
    fn builds_exact_5_row_main_panel_and_3_page_menu() {
        let rows = main_rows(-1001, "vid123", "01:10", "04:28", 26.0, false, true);
        assert_eq!(rows.len(), 5);
        assert_eq!(rows[0][0].text, "01:10 ——◉——————— 04:28");
        assert_eq!(rows[0][0].callback_data.as_deref(), Some("GetTimer"));
        assert_eq!(rows[1].len(), 4);
        assert_eq!(rows[1][0].text, BLANK_BTN_TEXT);
        assert_eq!(rows[1][0].callback_data.as_deref(), Some("ADMIN Pp|-1001"));
        assert_eq!(rows[2][0].text, "ᴘʟᴀʏʟɪsᴛ");
        assert_eq!(rows[2][1].text, "ᴀᴜᴛᴏ : ᴏɴ");
        assert_eq!(rows[3][0].text, "sᴜɢɢᴇsᴛ");
        assert_eq!(rows[3][1].text, "ᴍᴇɴᴜ");
        assert_eq!(rows[4][0].text, "ᴄʟᴏsᴇ");

        let p0 = menu_pages_rows(-1001, "vid123", 0, false);
        assert_eq!(p0.len(), 3);
        assert_eq!(p0[0][0].text, "ᴘᴀᴜsᴇ");
        assert_eq!(p0[1][0].callback_data.as_deref(), Some("GetQueued g|vid123"));
        let p1 = menu_pages_rows(-1001, "vid123", 1, false);
        assert_eq!(p1[1][1].callback_data.as_deref(), Some("VSkip|-1001"));
        let p2 = menu_pages_rows(-1001, "vid123", 2, false);
        assert_eq!(p2[0][0].text, "-10s");
        assert_eq!(p2[1][1].text, "+30s");
    }

    #[test]
    fn next_html_respects_autoplay_state() {
        // Autoplay ON + empty queue must not say "turn on autoplay".
        let on = next_html(&[], true);
        assert!(on.contains("ᴀᴜᴛᴏᴘʟᴀʏ ᴡɪʟʟ ᴀᴅᴅ"), "{on}");
        let off = next_html(&[], false);
        assert!(off.contains("ᴛᴜʀɴ ᴏɴ ᴀᴜᴛᴏᴘʟᴀʏ"), "{off}");
    }
}
