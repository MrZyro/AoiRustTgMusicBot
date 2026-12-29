# AoiTgMusicBot (Rust)

100% Rust rewrite of **AoiTgMusicBot** — Telegram Voice Chat Music, Video Streaming & Group Management Bot. Zero Python runtime required in production.

## Quick Start

```bash
cp .env.example .env
# Fill in API_ID, API_HASH, BOT_TOKEN, MONGO_DB_URI, STRING_SESSIONS, MEDIA_API_URL, MEDIA_API_KEY

# Run offline tests without native libraries, then with native voice support
cargo test --locked --no-default-features
cargo test --locked

# Build & run (voice chat is a default feature)
cargo build --release --features voice-native
./target/release/aoitgmusicbot
```

### Enable Native MTProto Userbot & Telegram Voice Chat (`tgcalls` / `ferogram`)

```bash
cargo build --release --features mtproto,voice-native
```

### Run Live Integration Tests (Requires `.env` Credentials)

```bash
cargo test -- --ignored
```

## Telegram messages and voice chat

The player, queue, playlists, help, settings and status panels use [rich messages](https://core.telegram.org/bots/api#sendrichmessage) with buttons and compact tables where appropriate. When Telegram explicitly rejects a rich layout or method, the bot can fall back to a regular message. It avoids resending after a timeout or rate limit to prevent duplicates.

The bot accepts commands addressed to its active usernames. With `SET_CMDS=True` (the default), startup also requests the [Bot API 10.5 default callback mode](https://core.telegram.org/bots/api#setmysettings). Group controls need the original message to check the user's permissions in that chat. If you manage bot settings separately, leave callback mode at `default`.

Ending a voice chat or removing the assistant stops playback in that chat, cancels pending track changes and clears the queue, loop, votes and player. This works even with `/autoend off`. The separate `/autoend on` option stops playback when the assistant is the only participant left in an open call.

### Playback command feedback

The bot replies to a music command while it works, then edits that reply with the result. For example, if you send `/play` and immediately send `/skip`, the skip reply shows that it is waiting. The bot queues the requested track first, then processes the skip. Each voice chat has its own command queue. An authorized `/stop` or `/end` can interrupt the current request and cancel waiting commands.

If Telegram deletes a progress message or rejects the edit, the bot attempts to post the outcome separately. Check the process logs for Telegram delivery errors if replies are missing.

In a group with several bots, try `/play@YourBotUsername song title` or `/skip@YourBotUsername`, replacing the username with the actual Telegram handle. Telegram privacy settings can affect which unaddressed commands a bot receives. Make sure the bot can send messages in the group or topic. Commands addressed to a different bot are ignored.

## Logs and group locks

1. Add the bot to a private log group with permission to send messages. Set `LOGGER_ID` to that group's numeric ID, such as `-1001234567890`. For a forum topic, also set `LOGGER_THREAD_ID` to its positive message thread ID. Restart after changing environment variables.
2. As owner or sudo, use `/logger on` to send a test message and check delivery. A configured group enables logging by default unless `/logger off` was saved. Set `LOGGER_ID=0` to disable delivery.
3. Command logs contain the command name, UTC time, chat ID and user ID. Arguments and search terms are omitted. Bursts are batched and delivery is best effort. Check process logs for delivery errors or dropped batches.
4. For a group's moderation actions, an admin can use `/setlog -1001234567890` and `/unsetlog`. This destination is independent of the command logger.

To enforce locks, make the bot a group admin with permission to delete messages. Use `/locktypes` to list supported types, `/lock url,sticker` to enable two locks, `/locks` to check the current rules and `/unlock url` to remove one. Edits are checked against active locks even when blanket edit deletion is off.

## Docker / Heroku Deployment

```bash
docker build -t aoitgmusicbot-rust .
docker run --env-file .env -p 8000:8000 aoitgmusicbot-rust
```

- `Dockerfile`: Multi-stage `rust:1-slim` builder -> minimal `debian:bookworm-slim` + `ffmpeg` runtime (zero Python).
- `Procfile` & `heroku.yml`: Ready for container deployment.
- Health endpoint: `GET /health` & `GET /metrics` (Axum HTTP server).

## Architecture Overview

- `src/config/` — Environment variables with secret-redacted `Debug`.
- `src/core/database/` — Official `mongodb` driver matching `queen` DB and all 43 collections + `moka`/`DashMap` hot cache.
- `src/core/media_api/` — Aoi Music API (`https://www.aoinetwork.in`) client with auth, signed `/stream/` permalinks, and fallback.
- `src/core/music/` — Multi-group queue, loop, shuffle, seek, autoplay, and voteskip engine.
- `src/core/userbot/` — Pure-Rust Pyrogram v2 `STRING_SESSIONS` binary decoder + multi-assistant failover manager.
- `src/core/voice/` — Real FFmpeg PCM/video streaming pipeline + `tgcalls` feature-gated WebRTC transport.
- `src/core/bot/` — Teloxide dispatcher, multi-prefix command parser, callback & inline query router.
- `src/platforms/` — YouTube, Spotify, Apple Music, SoundCloud, JioSaavn, Resso, Telegram, Carbon, and Live Radio.
- `src/plugins/` — `play`, `admins`, `manage` (full group management), `sudo` (owner/sudo tools), and `tools`.
- `src/utils/` — All 150 Musiciconis premium emoji IDs, 7-language YAML i18n (`strings/`), pure-Rust thumbnail compositor (`assets/`), system stats, and permissions.
- `src/web/` — Axum `/`, `/health`, and `/metrics` server.
