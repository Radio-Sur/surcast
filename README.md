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
| `RECORDINGS_DIR`      | Recordings of shows and of whole programs; keep it outside `MUSIC_DIR` | `<MUSIC_DIR>.recordings` |
| `JINGLES_DIR`         | Uploaded jingles                              | `<MUSIC_DIR>.jingles`       |
| `BACKUP_DIR`          | Backups made in the panel, and those of AzuraCast to import | `<MUSIC_DIR>.backups` |
| `STEREO_TOOL_DIR`     | The Stereo Tool program and presets           | `<MUSIC_DIR>.stereotool`    |
| `LOG_DIR`             | Daily log files                               | `<MUSIC_DIR>.logs`          |
| `LIVE_PORT`           | Port DJs connect to                           | `8005`                      |
| `HTTPS_PORT`          | Port for HTTPS, used once it is turned on in the panel | `3443`             |
| `RUST_LOG`            | Logging directives (debug opt-in: `surcast_backend=debug,tower_http=debug`) | `surcast_backend=info,tower_http=warn` |
| `LASTFM_API_KEY`      | Optional Last.fm key                          | –                            |
| `ICECAST_PUBLIC_URL`  | Public base URL of the Icecast stream         | – (falls back to `<host>:8000`) |

### Docker

```bash
docker compose up --build
```

Builds the backend and frontend into a single image and exposes:

- API + frontend at <http://localhost:6767>
- Icecast stream at <http://localhost:8000>
- HTTPS on port 3443, once it is turned on in the panel
- Live input for DJs on port 8005

Schedules, rules and backups follow the clock of the container. Set `TZ` in
`.env`, for example `TZ=Europe/Warsaw`.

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
  library and the system, for all stations or chosen ones, and for all playlists
  or chosen ones. Without a role an account sees nothing.
- **Demo** accounts work in a sandbox.

Whoever creates a station keeps full access to it. Whoever creates a playlist
has it for as long as the account may create playlists.

Each playlist can be opened step by step: view it, change its songs, edit its
name and settings, delete it. To put a playlist on air, in a schedule for
example, an account must be able to view it. One that a station uses already
stays there when somebody who cannot view it changes the program. After the
upgrade to this version every role keeps the access to playlists it gave.

DJs have separate accounts, kept per station, which cannot sign in to the panel.
They have a page of their own, see [Live shows](#live-shows).

Every account except demo can turn on two-factor sign-in under *My account*:
signing in then also takes a six-digit code from an authenticator app, or one
of ten recovery codes. If someone loses both, an administrator can reset it
under *Users*. The codes depend on the time, so the clock of the server must be
right (NTP).

*My account* also lists where you are signed in and can sign out each device,
which then loses access within seconds. A device that does not open the panel for
`JWT_REFRESH_EXPIRY` seconds, a week by default, has to sign in again. After the
upgrade to the version that introduced this list, everybody signs in once.

## HTTPS

*Administration → HTTPS* turns on HTTPS on `HTTPS_PORT`, next to HTTP. No
restart is needed. The certificate is one of:

- **self-signed**, created by Surcast. Browsers warn about it, so it suits a
  local network.
- **uploaded** as PEM files.
- **files on the server**, for example from certbot. Changes are picked up by
  themselves. With Docker, mount all of `/etc/letsencrypt` read-only, because
  `live/` contains symlinks.

Set the *public address* to the address people open, such as
`https://radio.example.com`. Streams are then also offered under
`<public address>/listen/<mount>`, so players on HTTPS pages work and port 8000
does not have to be public. `ICECAST_PUBLIC_URL` applies only without it.

Behind a reverse proxy, pass `X-Forwarded-For`, `X-Forwarded-Proto` and
WebSocket upgrades (`/api/ws`, `/api/v1/gateway`). Without the first one all
listeners look like one.

Locked out after a change? Run `UPDATE web_settings SET redirect_to_https =
false` in the database and restart.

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
- **Recording** saves what the DJ sent, without songs or transitions, see
  [Recordings and track lists of shows](#recordings-and-track-lists-of-shows).
- DJ accounts can be limited to a weekly schedule.

DJs sign in at `/dj` with the same username and password; the *DJ* tab has the
link to give them. The page shows how to connect, how much time is left and when
the next slot begins, warns before the server disconnects them, and offers their
own recordings. While a DJ is on air it also has buttons for jingles, unless the
station turns them off. Signing out ends the session on that device; a new
password or switching the account off ends all of them at once and disconnects
a running show.

The port accepts plain connections and, once a certificate is set up in
*Administration → HTTPS*, also TLS. Without TLS passwords and audio travel
unencrypted, as usual for this protocol.

## Covers and tags

Editing a song changes the library only. *Also write to the file* puts title,
artist and album into the tags of the audio file as well; a cover is always
stored in the file. Everything else in the file stays, and a song that is on air
goes on playing. MP3, FLAC, OGG, Opus, M4A, AAC and WAV can be changed, WMA
cannot. The server needs permission to write to the music folder.

## Artists

The artist of a song stays as it is written, for example `Oliver Heldens / Hi-Lo`,
and that is what listeners see. Next to it Surcast keeps a list of everybody the
text names, so the song is found, filtered and counted under each of them. When
the list is wrong, correct it in the edit dialog of the song: click a name to
change it, move it to the front to make it the main artist, or go back to the
automatic list.

Well-known names that look like several artists, such as *Earth, Wind & Fire*,
stay whole. Administrators add others in *Administration → System* and can try
there how a text is taken apart; lists corrected by hand never change with it.

## Duplicates

*Songs → Duplicates* lists songs that are in the library more than once: files
with the same audio, whatever their tags say, and songs with the same artist,
title and length. Live versions and remixes count as other songs. Every file is
examined once in the background, so after an upgrade the list grows for a while.
Merging keeps one song in all playlists, stations and queues and deletes the
files of the others; a song that is on air cannot be removed.

## Recordings and track lists of shows

Shows of DJs and runs of a playlist can be recorded, each to a file of its own in
the *Recordings* tab. For DJs recording is turned on for the whole station, for
a playlist in its settings. What listeners hear does not change. A recording is
one of:

- **full**: with jingles, speech and ads, as they were heard.
- **clean**: only the show. Jingles, speech and ads are cut out, and music they
  were played over is not turned down. What is marked with *Keep in recordings*
  stays.

When the server stops in the middle of a recording, even in a crash, everything
up to about the last second is kept and can be downloaded after the next start.
The same is true for recordings of the whole program.

A **track list** notes which songs a show played and when, with or without a
recording. Turn it on for a playlist or a DJ. It can be downloaded as a ZIP with
`tracklist.json` and the covers, also while the show is still running. That is
all a web player needs to show the current song next to the recording: every song
has its place in the file, also in a clean one. The format is described in the
[API documentation](#api). Titles stay in the list when a song is deleted; its
cover does not.

## Program recording

Besides single shows, a station can record **everything it broadcasts**, as
listeners hear it. Turn it on in the *Recordings* tab; it is off by default. A
new file starts at full clock times, for example every hour. Old files are
deleted after a number of days or when they take too much space, whichever comes
first. Recording pauses while less than 1 GB is free on the disk.

A day takes about 1.3 GB at 128 kbit/s. Backups never contain these files. Find
out what your licences allow: recording a broadcast may be subject to the rights
of others.

## Transitions

A station chooses in its settings how one song follows another:

- **Autocue**, the default, skips silence at both ends of a song. The next song
  starts at full volume where the ending gets quiet, and the old one fades out
  underneath, for as long as the station allows. When a song ends abruptly, the
  next one simply follows. The places are found in the same way as in AzuraCast.
- **Crossfade** fades every song out and the next one in.
- **Off** plays the files from beginning to end.

Autocue needs an analysis of each song, which runs in the background. After an
upgrade that changes it, songs are analyzed again, those in a queue first.

## Loudness

Songs, speech and jingles are brought to one loudness, −16 LUFS unless a station
sets another target. Every file is measured once with `ffmpeg`, in the
background; after an upgrade the whole library is measured. DJs cannot be
measured beforehand, so they are not adjusted, unless [master_me](#master_me)
does it.

## Jingles

The *Jingles* tab of a station holds sets of jingles and the rules that play
them: every few songs, before or after songs of a playlist, at fixed times or in
intervals. Listeners see the title of a jingle only if its set says so.

Jingles and spoken blocks take a turn in the queue, play **over the current
audio**, or play **over two songs**: they start some seconds before one song
ends, and the next one starts some seconds before they end. A long announcement
is heard alone in between; one that is not ready in time leaves the usual
transition. Next to speech or an ad there is no such overlap. The music is turned
down underneath unless you switch that off.

Shows can be recorded without jingles and speech. What you mark with *Keep in
recordings*, a rule, a whole set of jingles or a single item, stays in such a
recording anyway, for example the opening of a show or the name of the next
song.

The **jingle deck** on the *Queue* tab plays a jingle the moment its button is
pressed, over a song, a live DJ or silence, and turns everything else down
meanwhile. The DJ hears it only on the stream, not in their own software.

## Advertising

The *Ads* tab of a station holds campaigns: so many plays a day of one or more
spots, between two dates, if you like only on some days and at some hours.
Spots are heard in **ad breaks**, at fixed times or every few minutes, after the
song that plays then. Each break takes the campaigns that are furthest behind
for the day and never two spots of the same advertiser. Without a break no spot
is heard.

A break can open and close with a jingle, with speech from a TTS template, or
with both, for example "advertising" and "after the ads". The jingles are
outermost. The break never waits for speech: what is not ready in time is left
out. Its length counts with that of the last speech from the same template, so a
break can become longer than its limit. Long speech leaves less room for spots,
but never takes the place of all of them.

Only what listeners really heard counts, from 90% of a spot. A spot that was
skipped or did not air because of a DJ is made up later the same day; what is
still missing at midnight is reported as missed. The report shows planned, aired
and missed plays for each day, can be exported as CSV, and stays when a campaign
is deleted.

## When playback fails

A station whose playback breaks down starts it again by itself, first after a
second and then less and less often, but at least every minute, until it works or
you stop or pause the station. A song that fails twice in a row is passed
over. If none of the next files can be read either, for example because a network
drive is gone, the queue waits as it is until they are back.

Playback that hangs is given up after 30 seconds and started again in the same
way. A file that does not answer at all, as on a network drive that stalls, is
left out for as long as that lasts. Other stations go on meanwhile.

**Emergency audio**, in the *Settings* tab, fills the silence meanwhile, and also
when the queue is empty: after a few seconds listeners hear songs of a playlist
you choose, until the queue plays again. Songs whose dates do not include today
are left out; when none remains, it is silent. It is off by default and stays
silent while the station is paused. Webhooks can tell you about both.

## AutoDJ

Besides the library and playlists, AutoDJ and schedules can play **clocks**: a
repeating order such as two hits, a jingle, one classic. **Rotations** mix songs
of a playlist in every few songs, minutes, or once an hour. The same song,
artist or album can be kept apart by a number of minutes. Every artist of a song
counts, not only the first. When nothing fits, the rules are relaxed, for the
first artist of a song last, so the station never goes silent.

The *Schedule* tab has two kinds of slots: events, for one date or repeating,
and below them a weekly schedule for what plays at the same time every week.
Both are drawn in the calendar. Where they overlap, the weekly schedule is
heard. A slot starts when the queue gets there, after the current song, or
exactly on time.

## Holidays and dates

The *Schedule* tab holds the holidays of a station, for one date or every year.
Events, weekly schedules and the rules for jingles and TTS can leave holidays
out or take place only on them; an event only for holidays then comes before the
usual program. The day something begins on counts, so a night that begins before
a holiday runs to its end. To skip a single date of a repeating event or a
weekly slot, click it in the calendar; it can be brought back the same way.

Songs, jingles and rules can have a first and a last day, both included, by the
clock of the server. Outside these days nothing automatic plays them, not even
emergency audio, so a playlist with nothing but expired songs is silent. Songs
and jingles you add to the queue yourself always play; the jingle deck and "the
next one of the set" offer only what is valid today.

## master_me

[master_me](https://github.com/trummerschlunk/master_me) by Klaus Scheuermann
masters the whole program while the station plays: songs, DJs, jingles and speech
together. It evens out the loudness, compresses and limits. It is a part of
Surcast, needs no installation and adds no delay. Turn it on in the *Settings*
tab of a station and choose a preset for music, speech, EBU R128, podcasts or
YouTube.

*Expert* mode shows every step that the sound passes, from the noise gate to the
peak protection, with all of its settings and what it does at the moment: how
much each compressor and the limiter turn down, also by frequency. Move a slider
or type an exact value; changes are heard as soon as you save them. The browser
remembers the mode. Going back to *Easy* mode keeps the changes.

With *Even loudness* on, both use its target loudness: songs, jingles and speech
arrive at the right level, and master_me also takes care of what cannot be
measured beforehand, DJs above all. It follows changes within seconds, so the
first song after a DJ who was much quieter can be too loud for a moment.

Recordings of DJs contain what they sent, without mastering; recordings of the
whole program contain what listeners heard. A station with master_me needs about
a tenth of a processor core. If the server is too slow for it, listeners hear the
original sound and the card says so.

A station uses either master_me or Stereo Tool; turning one on turns the other
off.

## Stereo Tool

[Stereo Tool](https://www.thimeo.com/stereo-tool/) processes the sound of a
station before it is encoded. It is not part of Surcast: an administrator
uploads the command line version for Linux (`stereo_tool_cmd_64`) under
*Administration → Stereo Tool* and, for the paid functions, enters a license
key. A preset (`.sts`) is chosen per station. If the program fails, listeners
hear the unprocessed sound.

`STEREO_TOOL_DIR` must not be mounted with `noexec`. Every station with
processing runs its own copy of the program; ask the vendor whether one license
covers that.

## Webhooks

Stations and administrators can have events sent to an address, Discord, Slack
or Mattermost, Telegram and TuneIn. Only administrators can use addresses in
private networks. Requests are signed; see `/api/docs`.

## API

The public API is at `/api/v1`, its documentation at `/api/docs`. Every account
can create any number of tokens under *My account*. Each has its own rights: one
may only read what is on air, another one also change settings.

Programs that want to know what happens connect to the WebSocket
`/api/v1/gateway` with the same tokens.

## Backups

*Administration → Backups* makes backups by hand or on a schedule and restores
them. They contain the database, jingles and presets; music and recordings of
shows are optional. Recordings of the whole program are not included, and spoken
clips are made again.

A backup contains password hashes, tokens' hashes, two-factor secrets, private
keys and the passwords of Icecast and webhooks. Keep it as safe as the server,
and keep a copy somewhere else.

Without a working panel:

```bash
surcast-backend backup [--music] [--recordings]
surcast-backend restore <file>        # stop the server first

docker compose stop backend
docker compose run --rm backend ./surcast-backend restore /workspace/backups/<file>.zip
```

## Importing from AzuraCast

Surcast can take over the stations of an AzuraCast from November 2020 or later.

1. In AzuraCast, open *Administration → Backups* and make a backup that includes
   media. Without them the music has to be copied by other means.
2. In Surcast, open *Administration → Backups → Import from AzuraCast* and
   upload the file (`.zip`, `.tar.gz` or `.tzst`). A large one can also be copied
   to the folder `azuracast` in `BACKUP_DIR`, which exists once that page was
   opened. With Docker it is in the volume `backups`:
   `docker compose cp backup.zip backend:/workspace/backups/azuracast/`. The file
   appears in the list by itself and is read a few seconds after it is complete.
3. Choose the stations and what to import: music (all, some folders, or only what
   the chosen playlists play), playlists, settings, DJs, recordings, webhooks and
   statistics, and for the whole server accounts and its settings.

Nothing that is in Surcast already changes, apart from the settings of the server
if you choose them; of the play history and of scheduled backups, the larger of
both limits is then kept. The new stations are stopped, so look at them before
you start them. Accounts and DJs keep their passwords, and addresses for
listeners become `/listen/<station>/<mount>` as before. A station also keeps its
short name, so players that read `/api/nowplaying` find it, until you rename it.

When an import fails or is cancelled, no station is added; songs that were added
stay, so the next attempt is faster. The statistics come last, when the stations
are there already: cancelling them keeps the stations and what was saved so far.
Until the import is over, no backup can be made or restored; a scheduled one is
made afterwards.

A report lists what could not be taken over. Among others these are podcasts, HLS
streams, remote relays, requests of listeners, playlists on other servers, SFTP
users, API keys, passkeys, custom Liquidsoap or Icecast configuration, and files on
S3, Dropbox or SFTP. Sound processing is taken over from stations with master_me.

The archive, and what Surcast keeps next to it to read it only once, contain
password hashes and keys. Delete the archive in the panel when you are done, which
deletes both.

## Logs

*Administration → Logs* shows the log of the program and of Icecast, and who
changed what. Addresses of listeners are never kept.

## Player for listeners

Surcast does not include one. Players read what is on air from the public
`GET /api/nowplaying` or, as an event stream, `GET /api/sse/nowplaying`.

## Data retention

*Administration → System* sets how many days play history, listener statistics,
recordings of shows and logs are kept. `0` keeps them forever. Recordings of the
whole program have their own limits per station.

## TTS

Spoken blocks (announcements, news, "coming up next") are queue items like
songs. They are synthesized before they are due, so a failing API never stops
the stream.

- **Providers:** ElevenLabs (needs an API key and a voice), Edge TTS and gTTS.
  They are tried in the order set in the panel until one of them delivers.
- **Text:** a template with tags such as `{{next.title}}`, or a Python script
  that reads the `context` dictionary and prints the text. A song has its artists
  as one text and as a list, so a template can greet them one by one or, with
  `{{join next.artists ", " " and "}}`, as "A, B and C".
- **One-off text:** *Add TTS* in the queue reads a saved template, or a text
  written there for this one time. It is not saved as a template and is gone
  after it was read. Everybody who may change the queue can write one.
- **Scripts run on the server with the privileges of the backend.** Only
  administrators can create templates and scripts, one-off scripts included. Do
  not paste code you do not trust.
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
| 3001 | Backend: panel, API, WebSockets        |
| 3443 | HTTPS, once turned on                  |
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
