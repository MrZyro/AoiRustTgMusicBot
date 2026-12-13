//! Telegram direct media helper (file size limits, message link builder, streamable URL check).

#[derive(Clone)]
pub struct TelegramPlatform {
    pub audio_limit_bytes: u64,
    pub video_limit_bytes: u64,
}

impl TelegramPlatform {
    pub fn new(audio_limit_bytes: u64, video_limit_bytes: u64) -> Self {
        Self {
            audio_limit_bytes,
            video_limit_bytes,
        }
    }

    pub fn check_size(&self, size: u64, is_video: bool) -> Result<(), String> {
        let limit = if is_video {
            self.video_limit_bytes
        } else {
            self.audio_limit_bytes
        };
        if size > limit {
            Err(format!("file size {size} exceeds limit of {limit} bytes"))
        } else {
            Ok(())
        }
    }

    pub fn build_message_link(chat_id: i64, username: Option<&str>, msg_id: i32) -> String {
        if let Some(u) = username {
            format!("https://t.me/{u}/{msg_id}")
        } else {
            let stripped = chat_id.to_string();
            let internal = stripped.strip_prefix("-100").unwrap_or(&stripped);
            format!("https://t.me/c/{internal}/{msg_id}")
        }
    }
}
