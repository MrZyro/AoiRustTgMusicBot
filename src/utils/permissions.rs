//! Structured logging and permission checking helpers.

use tracing_subscriber::{fmt, EnvFilter};

pub fn init_logging() {
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("info,aoitgmusicbot=debug,teloxide=warn"));
    let _ = fmt().with_env_filter(filter).with_target(true).try_init();
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccessLevel {
    Owner,
    Sudo,
    ChatAdmin,
    AuthUser,
    RegularUser,
}

pub fn check_access(
    user_id: u64,
    owner_ids: &[u64],
    sudo_ids: &[u64],
    is_chat_admin: bool,
    is_auth_user: bool,
) -> AccessLevel {
    if owner_ids.contains(&user_id) {
        AccessLevel::Owner
    } else if sudo_ids.contains(&user_id) {
        AccessLevel::Sudo
    } else if is_chat_admin {
        AccessLevel::ChatAdmin
    } else if is_auth_user {
        AccessLevel::AuthUser
    } else {
        AccessLevel::RegularUser
    }
}

pub fn can_control_playback(level: AccessLevel) -> bool {
    matches!(
        level,
        AccessLevel::Owner | AccessLevel::Sudo | AccessLevel::ChatAdmin | AccessLevel::AuthUser
    )
}

pub fn can_moderate(level: AccessLevel) -> bool {
    matches!(
        level,
        AccessLevel::Owner | AccessLevel::Sudo | AccessLevel::ChatAdmin
    )
}
