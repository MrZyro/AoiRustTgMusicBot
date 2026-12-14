# AoiTgMusicBot (Rust)

100% Rust rewrite of **AoiTgMusicBot** — Telegram Voice Chat Music, Video Streaming & Group Management Bot. Zero Python runtime required in production.

## Quick Start

```bash
cp .env.example .env
# Fill in API_ID, API_HASH, BOT_TOKEN, MONGO_DB_URI, STRING_SESSIONS, MEDIA_API_URL, MEDIA_API_KEY

# Run offline test suite
cargo test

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

## Docker / Heroku Deployment

```bash
docker build -t aoitgmusicbot-rust .
docker run --env-file .env -p 8000:8000 aoitgmusicbot-rust
```

- `Dockerfile`: Multi-stage `rust:1-slim` builder -> minimal `debian:bookworm-slim` + `ffmpeg` runtime (zero Python).
- `Procfile` & `heroku.yml`: Ready for container deployment.
- Health endpoint: `GET /health` & `GET /metrics` (Axum HTTP server).

## Architecture Overview

- `src/config/` — All 52 environment variables with secret-redacted `Debug`.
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
