# Surcast

Internet radio broadcast management software.

Try the [live demo](https://surcast.surradio.live/).

Username: `demo`

Password: `demo1234`

> [!WARNING]  
> ⚠️ Project is in early development. Expect breaking changes and incomplete features.

## Requirements

- **Docker** or
- **Nix** (for the dev shell) or 
- Running the pieces manually:
  - Rust (stable) + `sqlx-cli`, `cargo-watch`
  - [bun](https://bun.sh)
  - PostgreSQL 16
  - Icecast 2 and `ffmpeg` (with the `ebur128` filter) on `$PATH`
  - Python 3.9+ with the `venv` module (for TTS)
  - Playwright / Chromium (for E2E tests)

## Getting started

### Configuration

```bash
git clone --recurse-submodules https://github.com/Radio-Sur/surcast.git
```

Copy `.env.example` to `.env` and adjust the values:

| Variable              | Description                                   | Default                     |
| --------------------- | --------------------------------------------- | --------------------------- |
| `DATABASE_URL`        | PostgreSQL connection string                  | `postgres://surcast:surcast@localhost:5433/surcast` |
| `JWT_SECRET`          | Secret used to sign JWTs                      | – (required)                |
| `JWT_ACCESS_EXPIRY`   | Access token lifetime (seconds)               | `900`                       |
| `JWT_REFRESH_EXPIRY`  | Refresh token lifetime (seconds)              | `604800`                    |
| `SERVER_HOST`         | Backend bind address                          | `0.0.0.0`                   |
| `SERVER_PORT`         | Backend port                                  | `3001`                      |
| `MUSIC_DIR`           | Music library directory (original filenames, subfolders allowed) | `./music` |
| `TTS_DIR`             | TTS clips and the managed Python environment; keep it outside `MUSIC_DIR` | `<MUSIC_DIR>.tts` |
| `RECORDINGS_DIR`      | Recordings of live shows; keep it outside `MUSIC_DIR` | `<MUSIC_DIR>.recordings` |
| `LIVE_PORT`           | Port DJs connect to                           | `8005`                      |
| `RUST_LOG`            | Logging directives (debug opt-in: `surcast_backend=debug,tower_http=debug`) | `surcast_backend=info,tower_http=warn` |
| `LASTFM_API_KEY`      | Optional Last.fm key                          | –                            |
| `ICECAST_PUBLIC_URL`  | Public base URL of the Icecast stream         | – (falls back to `<host>:8000`) |

### Docker

```bash
docker compose up --build
```

Builds the backend and frontend into a single image and exposes:

- API + frontend at <http://localhost:80>
- Icecast stream at <http://localhost:8000>
- Live input for DJs on port 8005

### Nix

```bash
nix develop
dev
```

The dev shell provides Rust, bun, PostgreSQL, Icecast, sqlx-cli, cargo-watch and
the Playwright/Chromium system dependencies. The `dev`, `pg-start`, `pg-stop`
and `pg-status` scripts are on `PATH`. Everything is served at
<http://localhost:6767>.

### Manual

```bash
cp .env.example .env
bun install        # at the repo root (frontend tooling)
scripts/dev        # starts postgres, then backend (cargo watch) + frontend
```

## Accounts and roles

- **Administrators** may do everything and are the only ones who manage
  accounts, roles and TTS scripts.
- **Users** may do what their roles allow. A role grants permissions for the
  library and playlists, for all stations, or for chosen stations. Without a
  role an account sees nothing. Whoever creates a station keeps full access to
  it.
- **Demo** accounts work in a sandbox.

DJs have separate accounts, kept per station, which cannot sign in to the panel.

## Mounts

A station can be broadcast on several mounts at once, each with its own format
(MP3, AAC, Ogg Vorbis, Ogg Opus, FLAC), bitrate, sample rate and channels.
Mounts are independent: a change or an error on one does not interrupt the
others. They stay connected while the station is paused.

## Live shows

Turn on the DJ input in the *DJ* tab of a station and add an account for each
DJ. Any program that can send to Icecast works (BUTT, Mixxx, OBS, Rocket
Broadcaster, VirtualDJ, Traktor, ffmpeg):

| Setting  | Value                                      |
| -------- | ------------------------------------------ |
| Type     | Icecast 2                                  |
| Host     | the address of the server                  |
| Port     | `8005` (`LIVE_PORT`)                       |
| Mount    | `/<station slug>`, shown in the panel      |
| User     | the DJ's username (not `source`)           |
| Password | the DJ's password                          |
| Format   | MP3, AAC (ADTS), or Vorbis, Opus, FLAC in Ogg |

Software without a field for the username takes `username:password` as the
password. The station has to be started; the queue waits until the show is over.

- **Transition before the show** fades the current song out. The DJ is delayed
  by the length of the fade, so listeners hear the show from its first second.
- **Transition after the show** fades the next song in under the end of the
  show.
- **Recording** saves what the DJ sent, without songs or transitions. Recordings
  are listed in the *Recordings* tab.
- DJ accounts can be limited to a weekly schedule.

The port has no TLS: passwords and audio travel unencrypted, as usual for this
protocol. Do not reuse passwords.

## Player for listeners

Surcast does not include one. Players read what is on air from the public
`GET /api/nowplaying` or, as an event stream, `GET /api/sse/nowplaying`.

## Data retention

*Administration → System* sets how many days play history, listener statistics
and recordings are kept. `0` keeps them forever.

## TTS

Spoken blocks (announcements, news, "coming up next") are queue items like
songs. They are synthesized before they are due, so a failing API never stops
the stream.

- **Providers:** ElevenLabs (needs an API key and a voice), Edge TTS and gTTS.
  They are tried in the order set in the panel until one of them delivers.
- **Text:** a template with tags such as `{{next.title}}`, or a Python script
  that reads the `context` dictionary and prints the text.
- **Scripts run on the server with the privileges of the backend.** Only
  administrators can create templates and scripts. Do not paste code you do not
  trust.
- **Python libraries:** the first use creates a virtual environment in
  `TTS_DIR`, which needs internet access. `requests`, `beautifulsoup4`, `lxml`
  and `feedparser` are included; more can be installed in the panel. When Edge
  TTS or gTTS stops working after a change on their side, install `edge-tts` or
  `gTTS` there again to upgrade it.
- **Clips** that were already played are deleted automatically after the
  retention time set in the panel.

## Ports

| Port | Service                                |
| ---- | -------------------------------------- |
| 6767 | Frontend dev server (Vite)             |
| 3001 | Backend REST API + WebSocket (`/api/ws`) |
| 8000 | Icecast stream                         |
| 8005 | Live input for DJs (Icecast source protocol) |
| 5433 | PostgreSQL (dev)                       |

## Scripts

Found in `scripts/` (and on `PATH` inside the Nix dev shell):

| Script       | Description                                  |
| ------------ | -------------------------------------------- |
| `dev`        | Start PostgreSQL, backend (cargo watch) and frontend |
| `e2e`        | Bring everything up and run Playwright E2E    |
| `pg-start`   | Start the development PostgreSQL instance (port 5433) |
| `pg-stop`    | Stop it                                       |
| `pg-status`  | Show build status                               |

## Deployment

The Docker image is built by GitHub Actions and published to the GitHub
Container Registry as
[`ghcr.io/radio-sur/surcast`](https://github.com/Radio-Sur/surcast/pkgs/container/surcast)

### From the registry (recommended)

```bash
docker compose pull
docker compose up -d --no-build
```

### Building the image yourself

```bash
git clone --recurse-submodules <repo-url>
docker compose up --build                # build + run locally
```

## License

GPL-3.0 — see [LICENSE](LICENSE).
