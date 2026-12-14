# Bug-fix pass (assistant VC + full audit)

## Why the assistant never joined the voice chat
1. `/play` called `join_call(chat, 0, track)` but assistants are numbered from
   **1** — assistant #0 does not exist, so every join failed. The error was
   swallowed and a fake "Now Playing" panel was sent anyway.
2. The assistant was never added to the group (no membership check, no invite
   join). Now: assign healthy assistant → check membership → unban if needed →
   export invite link → assistant joins group → join VC. Bot needs admin with
   "Invite users" permission, or add the assistant manually.
3. `voice-native` was optional and Docker/`start` built **without** it; the
   no-voice build faked playback success. Voice is now a default feature,
   Docker/start/release all build with it, and a no-voice build errors loudly.
4. One failed join poisoned the queue head forever. Failed tracks are now
   rolled back and a stale queue re-tries joining.
5. Assistant "healthy" only meant the session decoded. Now healthy = MTProto
   connected + authorized (`get_me`), with timeouts and clear logs.

## Also fixed
- Permissions: playback controls, `/auth`, manage commands, settings callbacks
  now require admin/auth; callback chat-ids are never trusted (cross-chat
  spoofing); gban/maintenance/blacklist/private-mode enforced everywhere.
- Real `/seek`, `/vcmute` (voice, not just queue counters); force-play replaces
  current track; autoplay actually plays next track; video double-advance fix.
- Reply to audio/video/voice with `/play` to play it. `/lyrics` (LRCLIB) and
  `/song` download implemented. `/broadcast`, `/gcast`, `/block`, `/unblock`,
  `/gbannedusers`, `/authorize`, `/usage`, `/restart` implemented.
- Database: caches hydrated from Mongo on startup; settings/auth/autoplay/
  blacklist/quality persist across restarts.
- Config: `DURATION_LIMIT` minutes (90, old 5400 auto-converted), media API
  host unified to `https://www.aoinetwork.in`, placeholder credentials
  rejected, empty sessions/owners warned at startup.
- Media/platforms: no fake stream URLs (SoundCloud/YouTube/JioSaavn), Spotify
  `intl-`/`spotify.link` support, playlist links error clearly, timeouts,
  API-key leak fixes, download size caps, real health check.
- Security: `start` no longer downloads a hardcoded third-party binary
  (set `GITHUB_REPO=owner/repo` for your own), stale-binary stamp check,
  SHA256 verification, cookies not baked into Docker image, `/metrics`
  requires `METRICS_TOKEN`, bot token sanitized from error logs, thumbnail
  SSRF/size caps, manage duration-parser panic fixed, kick can't unban,
  unmute restores group defaults, invite link no longer rotates primary link.

## Setup checklist
1. Env: `API_ID`, `API_HASH`, `BOT_TOKEN`, `STRING_SESSIONS` (USER account,
   not bot, not revoked), `MONGO_DB_URI`, `OWNER_ID`, `LOGGER_ID`,
   `MEDIA_API_URL=https://www.aoinetwork.in`, `MEDIA_API_KEY`.
2. Start the voice chat in the group.
3. Bot = group admin with "Invite users" permission (assistant auto-joins),
   or add the assistant account to the group manually.
4. Redeploy/rebuild — do not reuse an old binary.
