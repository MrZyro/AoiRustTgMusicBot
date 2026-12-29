//! Acknowledge music commands in the update handler, then run them in
//! arrival order per destination VC. A slow lookup must not block the
//! chat's update receiver, buttons, or the next command's acknowledgement.
use super::*;
use crate::utils::rich_msg::{rich_md, RichKeyboard};
use futures::FutureExt;
use std::panic::AssertUnwindSafe;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use tracing::warn;

#[derive(Clone, Default)]
pub(super) struct PlaybackCommands(Arc<DashMap<i64, mpsc::Sender<PlaybackRequest>>>);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Action {
    Play,
    Playlist,
    Radio,
    Control,
    Stop,
}

pub(super) fn action(cmd: &str, args: &str, msg: &Message) -> Option<Action> {
    match cmd {
        "play" | "vplay" | "playforce" | "vplayforce" | "cplay" | "cvplay" | "cplayforce"
        | "cvplayforce" | "stream" | "cstream" | "streamforce" | "cstreamforce" => {
            Some(Action::Play)
        }
        "playplaylist" | "vplayplaylist" => Some(Action::Playlist),
        "radio" | "cradio" | "streamstation" | "radioplayforce" => Some(Action::Radio),
        "stop" | "end" | "cstop" | "cend" => Some(Action::Stop),
        "mute" | "unmute"
            if !args.trim().is_empty()
                || msg.reply_to_message().is_some_and(|r| r.from.is_some()) =>
        {
            None
        }
        "pause" | "cpause" | "resume" | "cresume" | "skip" | "cskip" | "shuffle" | "cshuffle"
        | "loop" | "cloop" | "seek" | "cseek" | "seekback" | "cseekback" | "mute" | "unmute"
        | "vcmute" | "cmute" | "vcunmute" | "cunmute" | "voteskip" => Some(Action::Control),
        _ => None,
    }
}

pub(crate) enum Answer {
    Text(String),
    Card {
        html: String,
        text: String,
        keyboard: RichKeyboard,
    },
}

impl From<String> for Answer {
    fn from(text: String) -> Self {
        Self::Text(text)
    }
}

pub(crate) struct PlaybackRequest {
    pub bot: Bot,
    pub msg: Message,
    pub state: Arc<AppState>,
    pub cmd: String,
    pub args: String,
    pub lang: String,
    pub target: i64,
    pub session: Arc<CancellationToken>,
    action: Action,
    status: Option<i32>,
    waiting: bool,
    received: Instant,
}

impl PlaybackCommands {
    #[cfg(test)]
    pub(super) fn idle(&self) -> bool {
        self.0.is_empty()
    }
    pub(super) async fn submit(
        &self,
        bot: &Bot,
        msg: &Message,
        state: &Arc<AppState>,
        cmd: &str,
        args: &str,
        action: Action,
    ) {
        let chat = msg.chat.id.0;
        let target = if cmd.starts_with('c') {
            let Some(channel) = state.db.get_cmode(chat) else {
                let lang = state.db.get_lang(chat).await;
                let text = rich_md(&state.i18n.get(&lang, "cplay_4"));
                state.tg_rich.command_reply(chat, msg.id.0, &text).await;
                return;
            };
            channel
        } else {
            chat
        };
        let session = state.voice.session_token(target);
        let lang = state.db.get_lang(chat).await;
        let mut job = PlaybackRequest {
            bot: bot.clone(),
            msg: msg.clone(),
            state: state.clone(),
            cmd: cmd.to_owned(),
            args: args.to_owned(),
            lang,
            target,
            session,
            action,
            status: None,
            waiting: action != Action::Stop && self.0.contains_key(&target),
            received: Instant::now(),
        };
        let initial = if job.waiting {
            job.formatted("music_waiting")
        } else {
            job.processing()
        };
        // A stalled Bot API acknowledgement should not block /stop or
        // prevent the action itself. A fresh final reply is still attempted.
        job.status = match tokio::time::timeout(
            Duration::from_secs(6),
            state.tg_rich.command_reply(chat, msg.id.0, &initial),
        )
        .await
        {
            Ok(status) => status,
            Err(_) => {
                warn!("Timed out sending /{cmd} acknowledgement in {chat}");
                None
            }
        };
        if action == Action::Stop {
            // Permission checks still run. An authorized stop cancels the running
            // request as well as queued requests that belong to the old VC.
            job.run().await;
            return;
        }

        let rejected = {
            let sender = self.0.entry(target).or_insert_with(|| {
                let (tx, mut rx) = mpsc::channel::<PlaybackRequest>(8);
                let jobs = self.clone();
                tokio::spawn(async move {
                    while let Some(job) = rx.recv().await {
                        job.run().await;
                        // Removal and submission take the same map entry lock.
                        if jobs.0.remove_if(&target, |_, _| rx.is_empty()).is_some() {
                            break;
                        }
                    }
                });
                tx
            });
            sender.try_send(job).err()
        };
        if let Some(err) = rejected {
            let job = err.into_inner();
            job.finish(job.formatted("music_busy").into()).await;
        }
    }
}

impl PlaybackRequest {
    pub(crate) fn tr(&self, key: &str) -> String {
        self.state.i18n.get(&self.lang, key)
    }

    fn formatted(&self, key: &str) -> String {
        format_lang(&self.tr(key), &[&escape_html(&self.cmd)])
    }

    fn processing(&self) -> String {
        if self.action == Action::Play && !self.cmd.contains("stream") {
            format!("🔎 {}", rich_md(&self.tr("play_1")))
        } else if matches!(self.cmd.as_str(), "skip" | "cskip") {
            self.tr("music_skipping")
        } else {
            self.formatted("music_processing")
        }
    }

    pub(crate) async fn update(&self, text: &str) {
        if let Some(id) = self.status {
            if let Err(e) = self
                .state
                .tg_rich
                .edit_message(self.msg.chat.id.0, id, text, None, Some(false))
                .await
            {
                warn!(
                    "Could not update /{} progress in {}: {e}",
                    self.cmd, self.msg.chat.id.0
                );
            }
        }
    }

    async fn run(&self) {
        let answer = AssertUnwindSafe(self.execute())
            .catch_unwind()
            .await
            .unwrap_or_else(|_| {
                warn!(
                    "Playback handler failed for /{} in {}",
                    self.cmd, self.target
                );
                self.formatted("music_failed").into()
            });
        self.finish(answer).await;
    }

    async fn execute(&self) -> Answer {
        if self.session.is_cancelled() {
            return self.tr("music_cancelled").into();
        }
        if self.received.elapsed() > Duration::from_secs(60) {
            return self.formatted("music_busy").into();
        }
        if self.waiting {
            self.update(&self.processing()).await;
        }
        match self.action {
            Action::Play => play::handle_play_command(self).await,
            Action::Radio => play::handle_radio_command(self).await,
            Action::Playlist => play::play_own_playlist(self).await.into(),
            Action::Control | Action::Stop => admins::handle_control(self).await.into(),
        }
    }

    async fn finish(&self, answer: Answer) {
        let tg = &self.state.tg_rich;
        let chat = self.msg.chat.id.0;
        let reply = self.msg.id.0;
        let text = match &answer {
            Answer::Text(text) | Answer::Card { text, .. } => text,
        };
        if let Some(id) = self.status {
            let edit = match &answer {
                Answer::Text(_) => tg.edit_message(chat, id, text, None, Some(false)).await,
                Answer::Card { html, keyboard, .. } => {
                    tg.edit_card(
                        chat,
                        id,
                        html,
                        text,
                        (!keyboard.is_empty()).then_some(keyboard),
                    )
                    .await
                }
            };
            match edit {
                Ok(()) => return,
                Err(e) => warn!(
                    "Could not finish /{} in {chat} by editing {id}: {e}",
                    self.cmd
                ),
            }
        } else if let Answer::Card { html, keyboard, .. } = &answer {
            match tg
                .send_card(
                    chat,
                    html,
                    text,
                    (!keyboard.is_empty()).then_some(keyboard),
                    Some(reply),
                )
                .await
            {
                Ok(_) => return,
                Err(e) => warn!("Could not post /{} result in {chat}: {e}", self.cmd),
            }
        }
        // A moderator might have deleted the progress reply. Send the result
        // directly, never re-run the action to recover a Telegram error.
        tg.command_reply(chat, reply, text).await;
    }
}

pub(super) fn button_action(data: &str) -> Option<(&'static str, String, Action)> {
    if data.starts_with("ADMIN Skip|") {
        Some(("skip", String::new(), Action::Control))
    } else if data.starts_with("VSkip|") {
        Some(("voteskip", String::new(), Action::Control))
    } else if let Some(mode @ ("a" | "v")) = data.strip_prefix("plplay ") {
        let cmd = if mode == "v" {
            "vplayplaylist"
        } else {
            "playplaylist"
        };
        Some((cmd, String::new(), Action::Playlist))
    } else {
        let id = data.strip_prefix("play_")?;
        if id.is_empty()
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        {
            return None;
        }
        Some((
            "play",
            format!("https://www.youtube.com/watch?v={id}"),
            Action::Play,
        ))
    }
}
