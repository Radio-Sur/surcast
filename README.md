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
