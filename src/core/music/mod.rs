//! Multi-group bounded music queue manager, loop modes, shuffle, seek state,
//! vote-skip quorum tracker, and autoplay orchestration.

use dashmap::DashMap;
use rand::seq::SliceRandom;
use serde::{Deserialize, Serialize};
use std::collections::{HashSet, VecDeque};
use std::sync::Arc;

pub const MAX_QUEUE_PER_CHAT: usize = 250;
/// How many recently finished/skipped track ids to remember per chat so
/// autoplay/suggestions do not immediately repeat them.
pub const MAX_RECENT_PER_CHAT: usize = 40;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum StreamKind {
    Audio,
    Video,
    LiveRadio,
    TelegramAudio,
    TelegramVideo,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LoopMode {
    Off,
    Single(u32),
    Queue,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QueuedTrack {
    pub id: String,
    pub title: String,
    pub duration_secs: u64,
    pub duration_label: String,
    pub stream_url: String,
    pub source_url: Option<String>,
    pub thumbnail: Option<String>,
    pub kind: StreamKind,
    pub requested_by: String,
    pub requested_by_id: u64,
    pub position_secs: u64,
}

impl QueuedTrack {
    fn add_elapsed(&mut self, seconds: u64) {
        self.position_secs = self.position_secs.saturating_add(seconds);
        if self.duration_secs > 0 {
            self.position_secs = self.position_secs.min(self.duration_secs);
        }
    }

    pub fn seek_target(&self, delta: i64) -> u64 {
        let next = self.position_secs.saturating_add_signed(delta);
        if self.duration_secs > 0 { next.min(self.duration_secs - 1) } else { next }
    }
}

#[derive(Debug, Clone)]
pub struct ChatQueue {
    pub tracks: VecDeque<QueuedTrack>,
    pub loop_mode: LoopMode,
    pub paused: bool,
    pub muted: bool,
    pub autoplay: bool,
    pub vote_skips: HashSet<u64>,
    /// Ids of tracks that already finished/were skipped in this chat
    /// (oldest first, capped at `MAX_RECENT_PER_CHAT`).
    pub recent_ids: VecDeque<String>,
    /// Titles of the same tracks. Title history catches same-song
    /// variants (lyrics/re-upload, different id) in autoplay and
    /// suggestions, like the Python bot's title signatures.
    pub recent_titles: VecDeque<String>,
}

impl Default for ChatQueue {
    fn default() -> Self {
        Self {
            tracks: VecDeque::new(),
            loop_mode: LoopMode::Off,
            paused: false,
            muted: false,
            autoplay: false,
            vote_skips: HashSet::new(),
            recent_ids: VecDeque::new(),
            recent_titles: VecDeque::new(),
        }
    }
}

impl ChatQueue {
    fn record_recent(&mut self, track_id: &str) {
        if track_id.is_empty() {
            return;
        }
        self.recent_ids.retain(|id| id != track_id);
        self.recent_ids.push_back(track_id.to_string());
        while self.recent_ids.len() > MAX_RECENT_PER_CHAT {
            self.recent_ids.pop_front();
        }
    }

    fn record_recent_track(&mut self, track: &QueuedTrack) {
        self.record_recent(&track.id);
        let title = track.title.trim();
        if !title.is_empty() && !title.starts_with("http") {
            self.recent_titles.retain(|t| t != title);
            self.recent_titles.push_back(title.to_string());
            while self.recent_titles.len() > MAX_RECENT_PER_CHAT {
                self.recent_titles.pop_front();
            }
        }
    }
}

#[derive(Clone, Default)]
pub struct QueueManager {
    chats: Arc<DashMap<i64, ChatQueue>>,
}

impl QueueManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn enqueue(&self, chat_id: i64, track: QueuedTrack, force_front: bool) -> Result<usize, &'static str> {
        let mut entry = self.chats.entry(chat_id).or_default();
        if force_front {
            // Force-play REPLACES the current track. Previously the old
            // track stayed at position 1 and replayed right after.
            if let Some(replaced) = entry.tracks.pop_front() {
                entry.record_recent_track(&replaced.clone());
            }
            entry.tracks.push_front(track);
            entry.vote_skips.clear();
            entry.paused = false;
            Ok(0)
        } else {
            if entry.tracks.len() >= MAX_QUEUE_PER_CHAT {
                return Err("queue limit reached for this chat");
            }
            entry.tracks.push_back(track);
            Ok(entry.tracks.len() - 1)
        }
    }

    /// Remove the first track with this id (rollback after a failed join,
    /// so a dead track does not poison the queue head forever).
    pub fn remove_track(&self, chat_id: i64, track_id: &str) -> bool {
        if let Some(mut entry) = self.chats.get_mut(&chat_id) {
            if let Some(pos) = entry.tracks.iter().position(|t| t.id == track_id) {
                entry.tracks.remove(pos);
                return true;
            }
        }
        false
    }

    pub fn current(&self, chat_id: i64) -> Option<QueuedTrack> {
        self.chats
            .get(&chat_id)
            .and_then(|q| q.tracks.front().cloned())
    }

    pub fn list(&self, chat_id: i64) -> Vec<QueuedTrack> {
        self.chats
            .get(&chat_id)
            .map(|q| q.tracks.iter().cloned().collect())
            .unwrap_or_default()
    }

    /// Advance to the next track respecting `LoopMode`. Returns the new current track (if any).
    pub fn advance(&self, chat_id: i64) -> Option<QueuedTrack> {
        let mut entry = self.chats.get_mut(&chat_id)?;
        entry.vote_skips.clear();
        entry.paused = false;

        match entry.loop_mode {
            LoopMode::Single(rem) if rem > 0 => {
                if rem == 1 {
                    entry.loop_mode = LoopMode::Off;
                } else {
                    entry.loop_mode = LoopMode::Single(rem - 1);
                }
                if let Some(front) = entry.tracks.front_mut() {
                    front.position_secs = 0;
                }
                entry.tracks.front().cloned()
            }
            LoopMode::Queue => {
                if let Some(mut finished) = entry.tracks.pop_front() {
                    entry.record_recent_track(&finished.clone());
                    finished.position_secs = 0;
                    entry.tracks.push_back(finished);
                }
                entry.tracks.front().cloned()
            }
            _ => {
                if let Some(finished) = entry.tracks.pop_front() {
                    entry.record_recent_track(&finished.clone());
                }
                entry.tracks.front().cloned()
            }
        }
    }

    pub fn skip_n(&self, chat_id: i64, count: usize) -> Option<QueuedTrack> {
        let mut entry = self.chats.get_mut(&chat_id)?;
        entry.vote_skips.clear();
        entry.paused = false;
        for _ in 0..count.max(1).min(entry.tracks.len()) {
            if let Some(skipped) = entry.tracks.pop_front() {
                entry.record_recent_track(&skipped.clone());
            }
        }
        entry.tracks.front().cloned()
    }

    /// Recently finished/skipped track ids for this chat (oldest first).
    pub fn recent_ids(&self, chat_id: i64) -> Vec<String> {
        self.chats
            .get(&chat_id)
            .map(|q| q.recent_ids.iter().cloned().collect())
            .unwrap_or_default()
    }

    /// Remember a track as recently played (e.g. force-play replaced it).
    pub fn record_recent(&self, chat_id: i64, track_id: &str) {
        self.chats
            .entry(chat_id)
            .or_default()
            .record_recent(track_id);
    }

    /// Recently finished/skipped track titles for this chat.
    pub fn recent_titles(&self, chat_id: i64) -> Vec<String> {
        self.chats
            .get(&chat_id)
            .map(|q| q.recent_titles.iter().cloned().collect())
            .unwrap_or_default()
    }

    /// Remember a track (id + title) as recently played.
    pub fn record_recent_track(&self, chat_id: i64, track: &QueuedTrack) {
        self.chats
            .entry(chat_id)
            .or_default()
            .record_recent_track(track);
    }

    pub fn replay_current(&self, chat_id: i64) -> Option<QueuedTrack> {
        let mut entry = self.chats.get_mut(&chat_id)?;
        entry.paused = false;
        if let Some(front) = entry.tracks.front_mut() {
            front.position_secs = 0;
            return Some(front.clone());
        }
        None
    }

    pub fn remove_at(&self, chat_id: i64, index: usize) -> Option<QueuedTrack> {
        let mut entry = self.chats.get_mut(&chat_id)?;
        if index == 0 || index >= entry.tracks.len() {
            return None;
        }
        entry.tracks.remove(index)
    }

    pub fn shuffle(&self, chat_id: i64) -> usize {
        let Some(mut entry) = self.chats.get_mut(&chat_id) else {
            return 0;
        };
        if entry.tracks.len() <= 2 {
            return entry.tracks.len().saturating_sub(1);
        }
        let current = entry.tracks.pop_front();
        let mut rest: Vec<QueuedTrack> = entry.tracks.drain(..).collect();
        let mut rng = rand::thread_rng();
        rest.shuffle(&mut rng);
        let count = rest.len();
        if let Some(c) = current {
            entry.tracks.push_back(c);
        }
        for t in rest {
            entry.tracks.push_back(t);
        }
        count
    }

    pub fn loop_mode(&self, chat_id: i64) -> LoopMode {
        self.chats
            .get(&chat_id)
            .map(|q| q.loop_mode)
            .unwrap_or(LoopMode::Off)
    }

    pub fn set_loop(&self, chat_id: i64, mode: LoopMode) {
        self.chats.entry(chat_id).or_default().loop_mode = mode;
    }

    pub fn is_paused(&self, chat_id: i64) -> bool {
        self.chats.get(&chat_id).map(|q| q.paused).unwrap_or(false)
    }

    pub fn set_paused(&self, chat_id: i64, paused: bool) {
        if let Some(mut q) = self.chats.get_mut(&chat_id) {
            q.paused = paused;
        }
    }

    pub fn is_muted(&self, chat_id: i64) -> bool {
        self.chats.get(&chat_id).map(|q| q.muted).unwrap_or(false)
    }

    pub fn set_muted(&self, chat_id: i64, muted: bool) {
        if let Some(mut q) = self.chats.get_mut(&chat_id) {
            q.muted = muted;
        }
    }

    /// Only count time for the stream that is actually playing, including
    /// while its Telegram menu is open or the message has been closed.
    pub fn tick_playing(&self, chat_id: i64, id: &str) {
        let Some(mut q) = self.chats.get_mut(&chat_id) else { return };
        if q.paused {
            return;
        }
        if let Some(track) = q.tracks.front_mut().filter(|t| t.id == id) {
            track.add_elapsed(1);
        }
    }

    pub fn tick_position(&self, chat_id: i64, delta_secs: u64) -> Option<QueuedTrack> {
        let mut q = self.chats.get_mut(&chat_id)?;
        if !q.paused {
            q.tracks.front_mut()?.add_elapsed(delta_secs);
        }
        q.tracks.front().cloned()
    }

    pub fn seek(&self, chat_id: i64, delta_secs: i64) -> Option<u64> {
        let mut q = self.chats.get_mut(&chat_id)?;
        let track = q.tracks.front_mut()?;
        track.position_secs = track.seek_target(delta_secs);
        Some(track.position_secs)
    }

    /// A slow voice operation must not reset a different track that just started.
    pub fn commit_position(&self, chat_id: i64, id: &str, pos: u64, resume: bool) -> bool {
        let Some(mut q) = self.chats.get_mut(&chat_id) else { return false };
        let Some(track) = q.tracks.front_mut().filter(|t| t.id == id) else { return false };
        track.position_secs = pos;
        if resume {
            q.paused = false;
        }
        true
    }

    pub fn vote_skip(&self, chat_id: i64, user_id: u64, required: usize) -> (usize, bool) {
        let Some(mut entry) = self.chats.get_mut(&chat_id) else {
            return (0, false);
        };
        if entry.tracks.is_empty() {
            return (0, false);
        }
        entry.vote_skips.insert(user_id);
        let count = entry.vote_skips.len();
        (count, count >= required.max(1))
    }

    pub fn clear(&self, chat_id: i64) {
        // Stop/end clears the queue but keeps recent-play history, so
        // autoplay in the next session does not immediately repeat the
        // songs from the last one (Python keeps history per chat too).
        if let Some(mut entry) = self.chats.get_mut(&chat_id) {
            if let Some(current) = entry.tracks.front().cloned() {
                entry.record_recent_track(&current);
            }
            entry.tracks.clear();
            entry.vote_skips.clear();
            entry.paused = false;
            entry.muted = false;
            entry.loop_mode = LoopMode::Off;
        }
    }

    pub fn active_chats(&self) -> Vec<(i64, StreamKind)> {
        self.chats
            .iter()
            .filter_map(|e| e.value().tracks.front().map(|t| (*e.key(), t.kind)))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_track(id: &str) -> QueuedTrack {
        QueuedTrack {
            id: id.to_string(),
            title: format!("Track {id}"),
            duration_secs: 200,
            duration_label: "03:20".into(),
            stream_url: format!("https://example.com/{id}.mp3"),
            source_url: None,
            thumbnail: None,
            kind: StreamKind::Audio,
            requested_by: "Ram".into(),
            requested_by_id: 1,
            position_secs: 0,
        }
    }

    #[test]
    fn playback_clock_ignores_pauses_and_outdated_streams() {
        let qm = QueueManager::new();
        qm.enqueue(1, sample_track("song"), false).unwrap();
        qm.tick_playing(1, "song");
        qm.tick_playing(1, "previous");
        qm.set_paused(1, true);
        qm.tick_playing(1, "song");
        assert_eq!(qm.current(1).unwrap().position_secs, 1);
        qm.commit_position(1, "song", 199, true);
        qm.tick_playing(1, "song");
        qm.tick_playing(1, "song");
        assert_eq!(qm.current(1).unwrap().position_secs, 200);
    }

    #[test]
    fn manual_skip_bypasses_repeat_and_ignores_late_seek() {
        let qm = QueueManager::new();
        qm.enqueue(1, sample_track("a"), false).unwrap();
        qm.enqueue(1, sample_track("b"), false).unwrap();
        qm.set_loop(1, LoopMode::Single(1));
        assert_eq!(qm.skip_n(1, 1).unwrap().id, "b");
        assert!(!qm.commit_position(1, "a", 90, false));
        let current = qm.current(1).unwrap();
        assert_eq!(current.position_secs, 0);
        assert_eq!(current.seek_target(i64::MAX), 199);
        assert_eq!(current.seek_target(i64::MIN), 0);
        assert!(qm.skip_n(1, usize::MAX).is_none());
    }

    #[test]
    fn queue_loop_shuffle_seek_and_voteskip() {
        let qm = QueueManager::new();
        qm.enqueue(-1001, sample_track("1"), false).unwrap();
        qm.enqueue(-1001, sample_track("2"), false).unwrap();
        qm.enqueue(-1001, sample_track("3"), false).unwrap();

        assert_eq!(qm.current(-1001).unwrap().id, "1");
        assert_eq!(qm.seek(-1001, 30), Some(30));
        assert_eq!(qm.seek(-1001, -10), Some(20));

        qm.set_loop(-1001, LoopMode::Single(1));
        assert_eq!(qm.advance(-1001).unwrap().id, "1");
        assert_eq!(qm.loop_mode(-1001), LoopMode::Off);

        let (cnt, quorum) = qm.vote_skip(-1001, 100, 2);
        assert_eq!((cnt, quorum), (1, false));
        let (cnt, quorum) = qm.vote_skip(-1001, 200, 2);
        assert_eq!((cnt, quorum), (2, true));
    }

    #[test]
    fn recent_history_tracks_finished_and_skipped() {
        let qm = QueueManager::new();
        for id in ["1", "2", "3", "4"] {
            qm.enqueue(-1002, sample_track(id), false).unwrap();
        }
        // Track 1 finishes, track 2 is skipped: both land in history.
        assert_eq!(qm.advance(-1002).unwrap().id, "2");
        assert_eq!(qm.skip_n(-1002, 1).unwrap().id, "3");
        assert_eq!(qm.recent_ids(-1002), vec!["1".to_string(), "2".to_string()]);

        // Re-recording moves the id to the back instead of duplicating it,
        // and the history is capped.
        qm.record_recent(-1002, "1");
        assert_eq!(qm.recent_ids(-1002), vec!["2".to_string(), "1".to_string()]);
        for i in 0..50 {
            qm.record_recent(-1002, &format!("x{i}"));
        }
        assert_eq!(qm.recent_ids(-1002).len(), MAX_RECENT_PER_CHAT);
        assert_eq!(qm.recent_ids(-1002).last().map(String::as_str), Some("x49"));
    }

    #[test]
    fn recent_titles_recorded_and_survive_clear() {
        let qm = QueueManager::new();
        let mut a = sample_track("a1");
        a.title = "Tu Hai Kahan by AUR".into();
        let mut b = sample_track("b2");
        b.title = "Shikayat by AUR".into();
        qm.enqueue(-1003, a, false).unwrap();
        qm.enqueue(-1003, b, false).unwrap();
        // Skipping records id + title; stop/clear keeps the history and
        // records the track that was playing.
        assert_eq!(qm.skip_n(-1003, 1).unwrap().id, "b2");
        assert_eq!(qm.recent_titles(-1003), vec!["Tu Hai Kahan by AUR".to_string()]);
        qm.clear(-1003);
        assert!(qm.current(-1003).is_none());
        assert_eq!(
            qm.recent_titles(-1003),
            vec![
                "Tu Hai Kahan by AUR".to_string(),
                "Shikayat by AUR".to_string()
            ]
        );
        assert_eq!(qm.recent_ids(-1003), vec!["a1".to_string(), "b2".to_string()]);
    }
}
