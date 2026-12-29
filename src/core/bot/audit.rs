//! Bounded command audit. Callers pass only the recognized command, never
//! message text, arguments, invite links, tokens, or media URLs.
use crate::core::AppState;
use crate::utils::premium_emoji::escape_html;
use std::sync::Arc;
use tokio::sync::mpsc;
use tokio::time::{sleep, Duration};
use tracing::warn;

#[derive(Clone)]
pub(super) struct AuditLog(mpsc::Sender<String>);

impl AuditLog {
    pub(super) fn start(state: Arc<AppState>) -> Self {
        let (tx, mut rx) = mpsc::channel::<String>(256);
        tokio::spawn(async move {
            while let Some(mut batch) = rx.recv().await {
                // Coalesce bursts to stay within group send limits.
                for _ in 1..12 {
                    let Ok(line) = rx.try_recv() else { break };
                    batch.push_str("\n\n");
                    batch.push_str(&line);
                }
                if !state.logger_enabled() {
                    continue;
                }
                if let Err(e) = state.send_log(&batch).await {
                    warn!("LOGGER_ID delivery failed: {e}");
                }
                sleep(Duration::from_secs(3)).await;
            }
        });
        Self(tx)
    }

    pub(super) fn command(&self, chat_id: i64, user_id: u64, command: &str) {
        let time = chrono::Utc::now().format("%H:%M:%S UTC");
        let line = format!(
            "📋 <b>/{}</b> · <i>{time}</i>\n💬 <code>{chat_id}</code>   👤 <code>{user_id}</code>",
            escape_html(command)
        );
        if self.0.try_send(line).is_err() {
            warn!("Telegram command log queue full or closed");
        }
    }
}
