//! All inline keyboard builders — 1:1 port of `AoiMusic/utils/inline/*.py`.
//!
//! Uses Bot API 9.4+ `style` (`primary` / `success` / `danger`) and Musiciconis
//! `icon_custom_emoji_id` via `rich_msg::{pbtn, pbtn_url, pbtn_user}`.

use crate::config::AppConfig;
use crate::utils::i18n::I18n;
use crate::utils::rich_msg::{pbtn, pbtn_url, pbtn_user, BtnStyle, RichBtn, RichKeyboard};

/// Exact 5-row `/start` private panel matching `AoiMusic/utils/inline/start.py:private_panel`.
pub fn private_panel(i18n: &I18n, lang: &str, cfg: &AppConfig, bot_username: &str) -> RichKeyboard {
    let owner_id = cfg.owner_ids.first().copied().unwrap_or(0);
    let mut rows: RichKeyboard = vec![
        vec![pbtn_url(
            i18n.get(lang, "S_B_5"),
            format!("https://t.me/{bot_username}?startgroup=true"),
            Some(BtnStyle::Primary),
            Some("BOT"),
        )],
        vec![
            pbtn_url(
                i18n.get(lang, "S_B_4"),
                &cfg.support_channel,
                Some(BtnStyle::Success),
                Some("MEGAPHONE"),
            ),
            pbtn_url(
                i18n.get(lang, "S_B_3"),
                &cfg.support_group,
                Some(BtnStyle::Success),
                Some("CHAT_BUBBLE"),
            ),
        ],
        vec![pbtn(
            i18n.get(lang, "ST_B_6"),
            "LG",
            None,
            Some("GLOBE_LANG"),
        )],
    ];

    let mut row4: Vec<RichBtn> = Vec::new();
    if owner_id > 0 {
        row4.push(pbtn_user(
            i18n.get(lang, "S_B_7"),
            owner_id,
            None,
            Some("CROWN_OWNER"),
        ));
    }
    row4.push(pbtn_url(
        i18n.get(lang, "S_B_6"),
        &cfg.github_repo,
        None,
        Some("LINK"),
    ));
    rows.push(row4);

    rows.push(vec![pbtn(
        i18n.get(lang, "S_B_8"),
        "settings_back_helper",
        Some(BtnStyle::Primary),
        Some("GRID"),
    )]);

    rows
}

/// Group `/start` panel matching `AoiMusic/utils/inline/start.py:start_pannel`:
/// Summon-me (S_B_5/BOT) + Settings (S_B_2/SETTINGS), then support row.
pub fn start_pannel(i18n: &I18n, lang: &str, cfg: &AppConfig, bot_username: &str) -> RichKeyboard {
    let mut rows: RichKeyboard = vec![vec![
        pbtn_url(
            i18n.get(lang, "S_B_5"),
            format!("https://t.me/{bot_username}?startgroup=true"),
            Some(BtnStyle::Primary),
            Some("BOT"),
        ),
        pbtn(
            i18n.get(lang, "S_B_2"),
            "settings_helper",
            Some(BtnStyle::Primary),
            Some("SETTINGS"),
        ),
    ]];
    let mut support: Vec<RichBtn> = Vec::new();
    if cfg.support_channel.starts_with("http") {
        support.push(pbtn_url(
            i18n.get(lang, "S_B_4"),
            &cfg.support_channel,
            Some(BtnStyle::Success),
            Some("MEGAPHONE"),
        ));
    }
    if cfg.support_group.starts_with("http") {
        support.push(pbtn_url(
            i18n.get(lang, "S_B_3"),
            &cfg.support_group,
            Some(BtnStyle::Success),
            Some("CHAT_BUBBLE"),
        ));
    }
    if !support.is_empty() {
        rows.push(support);
    }
    rows
}

/// Support group button used on `/ping` matching `support_group_markup`.
pub fn support_group_markup(i18n: &I18n, lang: &str, cfg: &AppConfig) -> RichKeyboard {
    vec![vec![pbtn_url(
        i18n.get(lang, "S_B_3"),
        &cfg.support_group,
        Some(BtnStyle::Success),
        Some("CHAT_BUBBLE"),
    )]]
}

/// Group `/help` button linking to private help menu (`private_help_panel`).
pub fn private_help_panel(i18n: &I18n, lang: &str, bot_username: &str) -> RichKeyboard {
    vec![vec![pbtn_url(
        i18n.get(lang, "S_B_1"),
        format!("https://t.me/{bot_username}?start=help"),
        Some(BtnStyle::Primary),
        Some("GRID"),
    )]]
}

/// Main `/settings` 5-row keyboard matching `AoiMusic/utils/inline/settings.py:setting_markup`.
pub fn setting_markup(i18n: &I18n, lang: &str) -> RichKeyboard {
    vec![
        vec![
            pbtn(i18n.get(lang, "ST_B_1"), "AQ", Some(BtnStyle::Primary), Some("VOLUME_UP")),
            pbtn(i18n.get(lang, "ST_B_2"), "VQ", Some(BtnStyle::Primary), Some("VIDEO_STREAM")),
        ],
        vec![
            pbtn(i18n.get(lang, "ST_B_3"), "AU", Some(BtnStyle::Primary), Some("SHIELD_ADMIN")),
            pbtn(i18n.get(lang, "ST_B_6"), "LG", Some(BtnStyle::Primary), Some("GLOBE_LANG")),
        ],
        vec![
            pbtn(i18n.get(lang, "ST_B_5"), "PM", Some(BtnStyle::Primary), Some("SLIDERS_EQ")),
            pbtn(i18n.get(lang, "ST_B_7"), "CM", Some(BtnStyle::Primary), Some("TRASH_DELETE")),
        ],
        vec![pbtn(
            i18n.get(lang, "ST_B_32"),
            "IP",
            Some(BtnStyle::Success),
            Some("BOLT_FAST"),
        )],
        vec![pbtn(
            i18n.get(lang, "CLOSE_BUTTON"),
            "close",
            Some(BtnStyle::Danger),
            Some("CLOSE"),
        )],
    ]
}

fn quality_btn(label: impl Into<String>, cb: &str, selected: bool) -> RichBtn {
    // Labels carry a "{0}" marker slot (strings ST_B_8..17); strip it —
    // pbtn adds a normal-emoji icon (✅ selected / 🎚️ otherwise) to the text.
    let label = label.into().replace("{0}", "").trim().to_string();
    if selected {
        pbtn(label, cb, Some(BtnStyle::Success), Some("CHECK_CIRCLE"))
    } else {
        pbtn(label, cb, None, Some("SLIDERS_EQ"))
    }
}

/// Audio Quality submenu matching `audio_quality_markup`.
pub fn audio_quality_markup(i18n: &I18n, lang: &str, current: &str) -> RichKeyboard {
    vec![
        vec![
            quality_btn(i18n.get(lang, "ST_B_8"), "LOW", current == "LOW"),
            quality_btn(i18n.get(lang, "ST_B_9"), "MEDIUM", current == "MEDIUM"),
        ],
        vec![
            quality_btn(i18n.get(lang, "ST_B_10"), "HIGH", current == "HIGH"),
            quality_btn(i18n.get(lang, "ST_B_11"), "STUDIO", current == "STUDIO"),
        ],
        vec![
            pbtn(i18n.get(lang, "BACK_BUTTON"), "settingsback_helper", None, Some("BACK_ARROW")),
            pbtn(i18n.get(lang, "CLOSE_BUTTON"), "close", Some(BtnStyle::Danger), Some("CLOSE")),
        ],
    ]
}

/// Video Quality submenu matching `video_quality_markup`.
pub fn video_quality_markup(i18n: &I18n, lang: &str, current: &str) -> RichKeyboard {
    vec![
        vec![
            quality_btn(i18n.get(lang, "ST_B_12"), "SD_360p", current == "SD_360p"),
            quality_btn(i18n.get(lang, "ST_B_13"), "SD_480p", current == "SD_480p"),
        ],
        vec![
            quality_btn(i18n.get(lang, "ST_B_14"), "HD_720p", current == "HD_720p"),
            quality_btn(i18n.get(lang, "ST_B_15"), "FHD_1080p", current == "FHD_1080p"),
        ],
        vec![
            quality_btn(i18n.get(lang, "ST_B_16"), "QHD_2K", current == "QHD_2K"),
            quality_btn(i18n.get(lang, "ST_B_17"), "UHD_4K", current == "UHD_4K"),
        ],
        vec![
            pbtn(i18n.get(lang, "BACK_BUTTON"), "settingsback_helper", None, Some("BACK_ARROW")),
            pbtn(i18n.get(lang, "CLOSE_BUTTON"), "close", Some(BtnStyle::Danger), Some("CLOSE")),
        ],
    ]
}

/// Auth Users submenu matching `auth_users_markup`.
pub fn auth_users_markup(i18n: &I18n, lang: &str, everyone_mode: bool) -> RichKeyboard {
    vec![
        vec![pbtn(
            if everyone_mode {
                i18n.get(lang, "ST_B_21")
            } else {
                i18n.get(lang, "ST_B_20")
            },
            "AUTH",
            Some(BtnStyle::Primary),
            Some("SHIELD_ADMIN"),
        )],
        vec![pbtn(
            i18n.get(lang, "ST_B_22"),
            "AUTHLIST",
            None,
            Some("USERS_GROUP"),
        )],
        vec![
            pbtn(i18n.get(lang, "BACK_BUTTON"), "settingsback_helper", None, Some("BACK_ARROW")),
            pbtn(i18n.get(lang, "CLOSE_BUTTON"), "close", Some(BtnStyle::Danger), Some("CLOSE")),
        ],
    ]
}

/// Playmode submenu matching `playmode_users_markup`.
pub fn playmode_users_markup(
    i18n: &I18n,
    lang: &str,
    direct: bool,
    group_auth: bool,
    playtype_everyone: bool,
) -> RichKeyboard {
    vec![
        vec![
            pbtn(i18n.get(lang, "ST_B_23"), "SEARCHANSWER", None, Some("SEARCH")),
            pbtn(
                if direct {
                    i18n.get(lang, "ST_B_24")
                } else {
                    i18n.get(lang, "ST_B_25")
                },
                "MODECHANGE",
                Some(BtnStyle::Primary),
                Some("SLIDERS_EQ"),
            ),
        ],
        vec![
            pbtn(i18n.get(lang, "ST_B_26"), "AUTHANSWER", None, Some("SHIELD_ADMIN")),
            pbtn(
                if group_auth {
                    i18n.get(lang, "ST_B_21")
                } else {
                    i18n.get(lang, "ST_B_20")
                },
                "CHANNELMODECHANGE",
                Some(BtnStyle::Primary),
                Some("USERS_GROUP"),
            ),
        ],
        vec![
            pbtn(i18n.get(lang, "ST_B_29"), "PLAYTYPEANSWER", None, Some("PLAY")),
            pbtn(
                if playtype_everyone {
                    i18n.get(lang, "ST_B_21")
                } else {
                    i18n.get(lang, "ST_B_20")
                },
                "PLAYTYPECHANGE",
                Some(BtnStyle::Primary),
                Some("BOLT_FAST"),
            ),
        ],
        vec![
            pbtn(i18n.get(lang, "BACK_BUTTON"), "settingsback_helper", None, Some("BACK_ARROW")),
            pbtn(i18n.get(lang, "CLOSE_BUTTON"), "close", Some(BtnStyle::Danger), Some("CLOSE")),
        ],
    ]
}

/// Cleanmode submenu matching `cleanmode_settings_markup`.
pub fn cleanmode_settings_markup(
    i18n: &I18n,
    lang: &str,
    cleanmode: bool,
    commanddelete: bool,
) -> RichKeyboard {
    vec![
        vec![
            pbtn(i18n.get(lang, "ST_B_7"), "CMANSWER", None, Some("TRASH_DELETE")),
            pbtn(
                if cleanmode {
                    i18n.get(lang, "ST_B_18")
                } else {
                    i18n.get(lang, "ST_B_19")
                },
                "CLEANMODE",
                Some(if cleanmode { BtnStyle::Success } else { BtnStyle::Danger }),
                Some(if cleanmode { "CHECK_CIRCLE" } else { "CLOSE" }),
            ),
        ],
        vec![
            pbtn(i18n.get(lang, "ST_B_30"), "COMMANDANSWER", None, Some("TERMINAL_DEV")),
            pbtn(
                if commanddelete {
                    i18n.get(lang, "ST_B_18")
                } else {
                    i18n.get(lang, "ST_B_19")
                },
                "COMMANDELMODE",
                Some(if commanddelete { BtnStyle::Success } else { BtnStyle::Danger }),
                Some(if commanddelete { "CHECK_CIRCLE" } else { "CLOSE" }),
            ),
        ],
        vec![
            pbtn(i18n.get(lang, "BACK_BUTTON"), "settingsback_helper", None, Some("BACK_ARROW")),
            pbtn(i18n.get(lang, "CLOSE_BUTTON"), "close", Some(BtnStyle::Danger), Some("CLOSE")),
        ],
    ]
}

/// Instant Play submenu matching `instantplay_markup`.
pub fn instantplay_markup(i18n: &I18n, lang: &str, enabled: bool) -> RichKeyboard {
    vec![
        vec![
            pbtn(i18n.get(lang, "ST_B_33"), "INSTANTPLAYANSWER", None, Some("BOLT_FAST")),
            pbtn(
                if enabled {
                    i18n.get(lang, "ST_B_18")
                } else {
                    i18n.get(lang, "ST_B_19")
                },
                "INSTANTPLAYCHANGE",
                Some(if enabled { BtnStyle::Success } else { BtnStyle::Danger }),
                Some(if enabled { "CHECK_CIRCLE" } else { "CLOSE" }),
            ),
        ],
        vec![
            pbtn(i18n.get(lang, "BACK_BUTTON"), "settingsback_helper", None, Some("BACK_ARROW")),
            pbtn(i18n.get(lang, "CLOSE_BUTTON"), "close", Some(BtnStyle::Danger), Some("CLOSE")),
        ],
    ]
}

/// 2-column language selector keyboard matching `languages.py:lanuages_keyboard`.
pub fn languages_keyboard(i18n: &I18n, lang: &str) -> RichKeyboard {
    let mut rows: RichKeyboard = Vec::new();
    let codes = i18n.available_languages();
    let mut current_row: Vec<RichBtn> = Vec::with_capacity(2);
    for code in codes {
        let display_name = i18n
            .langs
            .get(&code)
            .and_then(|m| m.get("name"))
            .cloned()
            .unwrap_or_else(|| code.to_uppercase());
        let style = if code == lang {
            Some(BtnStyle::Success)
        } else {
            None
        };
        current_row.push(pbtn(
            display_name,
            format!("languages:{code}"),
            style,
            None,
        ));
        if current_row.len() == 2 {
            rows.push(std::mem::take(&mut current_row));
        }
    }
    if !current_row.is_empty() {
        rows.push(current_row);
    }
    rows.push(vec![
        pbtn(i18n.get(lang, "BACK_BUTTON"), "settingsback_helper", None, Some("BACK_ARROW")),
        pbtn(i18n.get(lang, "CLOSE_BUTTON"), "close", Some(BtnStyle::Danger), Some("CLOSE")),
    ]);
    rows
}

/// Stats main buttons matching `AoiMusic/utils/inline/stats.py:stats_buttons`.
pub fn stats_buttons(i18n: &I18n, lang: &str, is_sudo: bool) -> RichKeyboard {
    let top_row = if is_sudo {
        vec![
            pbtn(i18n.get(lang, "SA_B_5"), "TopOverall", Some(BtnStyle::Primary), Some("TOP_PODIUM")),
            pbtn(i18n.get(lang, "SA_B_8"), "bot_stats_sudo", Some(BtnStyle::Primary), Some("CHART_STATS")),
        ]
    } else {
        vec![pbtn(
            i18n.get(lang, "SA_B_5"),
            "TopOverall",
            Some(BtnStyle::Primary),
            Some("TOP_PODIUM"),
        )]
    };
    vec![
        top_row,
        vec![pbtn(
            i18n.get(lang, "CLOSE_BUTTON"),
            "close",
            Some(BtnStyle::Danger),
            Some("CLOSE"),
        )],
    ]
}

/// Stats detail buttons matching `get_stats_markup`.
pub fn get_stats_markup(i18n: &I18n, lang: &str) -> RichKeyboard {
    vec![
        vec![pbtn(
            i18n.get(lang, "SA_B_7"),
            "TOPMARKUPGET",
            Some(BtnStyle::Primary),
            Some("TOP_PODIUM"),
        )],
        vec![
            pbtn(i18n.get(lang, "SA_B_2"), "GetStatsNow Tracks|Global", None, Some("MUSIC_NOTE")),
            pbtn(i18n.get(lang, "SA_B_1"), "GetStatsNow Chats|Global", None, Some("USERS_GROUP")),
        ],
        vec![
            pbtn(i18n.get(lang, "SA_B_3"), "GetStatsNow Users|Global", None, Some("USER")),
            pbtn(i18n.get(lang, "SA_B_4"), "GetStatsNow Here|Global", None, Some("CHART_STATS")),
        ],
        vec![
            pbtn(i18n.get(lang, "BACK_BUTTON"), "GlobalStats", None, Some("BACK_ARROW")),
            pbtn(i18n.get(lang, "CLOSE_BUTTON"), "close", Some(BtnStyle::Danger), Some("CLOSE")),
        ],
    ]
}

pub fn back_stats_buttons(i18n: &I18n, lang: &str) -> RichKeyboard {
    vec![vec![
        pbtn(i18n.get(lang, "BACK_BUTTON"), "GlobalStats", None, Some("BACK_ARROW")),
        pbtn(i18n.get(lang, "CLOSE_BUTTON"), "close", Some(BtnStyle::Danger), Some("CLOSE")),
    ]]
}

pub fn queue_markup(i18n: &I18n, lang: &str, vidid: &str, cplay: &str) -> RichKeyboard {
    vec![vec![
        pbtn(
            i18n.get(lang, "QU_B_1"),
            format!("GetQueued {cplay}|{vidid}"),
            Some(BtnStyle::Primary),
            Some("QUEUE_LIST"),
        ),
        pbtn(i18n.get(lang, "CLOSE_BUTTON"), "close", Some(BtnStyle::Danger), Some("CLOSE")),
    ]]
}

pub fn queue_back_markup(i18n: &I18n, lang: &str, cplay: &str) -> RichKeyboard {
    vec![vec![
        pbtn(
            i18n.get(lang, "BACK_BUTTON"),
            format!("queue_back_timer {cplay}"),
            None,
            Some("BACK_ARROW"),
        ),
        pbtn(i18n.get(lang, "CLOSE_BUTTON"), "close", Some(BtnStyle::Danger), Some("CLOSE")),
    ]]
}

pub fn autoplay_markup(i18n: &I18n, lang: &str, chat_id: i64, enabled: bool) -> RichKeyboard {
    vec![
        vec![pbtn(
            if enabled {
                i18n.get(lang, "autoplay_turn_off")
            } else {
                i18n.get(lang, "autoplay_turn_on")
            },
            format!("AutoplayToggle|{chat_id}"),
            Some(if enabled { BtnStyle::Danger } else { BtnStyle::Success }),
            Some(if enabled { "BAN_BLOCK" } else { "SPARKLES_AI" }),
        )],
        vec![pbtn(
            i18n.get(lang, "CLOSE_BUTTON"),
            "close",
            Some(BtnStyle::Danger),
            Some("CLOSE"),
        )],
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_panel_has_exact_5_rows() {
        let i18n = I18n::load("strings").unwrap();
        let cfg = AppConfig::from_lookup(|k| match k {
            "API_ID" => Some("12345".into()),
            "API_HASH" => Some("hash".into()),
            "BOT_TOKEN" => Some("123:abc".into()),
            "MONGO_DB_URI" => Some("mongodb://localhost:27017".into()),
            "OWNER_ID" => Some("999999".into()),
            _ => None,
        })
        .unwrap();
        let rows = private_panel(&i18n, "en", &cfg, "AoiMusicBot");
        assert_eq!(rows.len(), 5);
        assert!(rows[0][0].url.as_deref().unwrap().contains("startgroup=true"));
        assert_eq!(rows[1].len(), 2);
        assert_eq!(rows[2][0].callback_data.as_deref(), Some("LG"));
        assert_eq!(rows[3].len(), 2);
        assert_eq!(rows[4][0].callback_data.as_deref(), Some("settings_back_helper"));
    }

    #[test]
    fn settings_markup_has_exact_7_submenus_and_close() {
        let i18n = I18n::load("strings").unwrap();
        let rows = setting_markup(&i18n, "en");
        assert_eq!(rows.len(), 5);
        assert_eq!(rows[0][0].callback_data.as_deref(), Some("AQ"));
        assert_eq!(rows[0][1].callback_data.as_deref(), Some("VQ"));
        assert_eq!(rows[1][0].callback_data.as_deref(), Some("AU"));
        assert_eq!(rows[1][1].callback_data.as_deref(), Some("LG"));
        assert_eq!(rows[2][0].callback_data.as_deref(), Some("PM"));
        assert_eq!(rows[2][1].callback_data.as_deref(), Some("CM"));
        assert_eq!(rows[3][0].callback_data.as_deref(), Some("IP"));
        assert_eq!(rows[4][0].callback_data.as_deref(), Some("close"));
    }
}
