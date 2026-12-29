-- Everything that changed since v0.0.6, whose schema is 0001. Statements that
-- move data are written for what v0.0.6 left behind.

-- ---------------------------------------------------------------
-- Accounts
-- ---------------------------------------------------------------
-- 'admin' may do everything, 'user' gets its permissions from roles, 'demo'
-- works in a sandbox.
ALTER TABLE users
    DROP CONSTRAINT users_role_check,
    ADD CONSTRAINT users_role_check CHECK (role IN ('admin', 'user', 'demo')),
    ADD COLUMN display_name VARCHAR(255) NOT NULL DEFAULT '',
    ADD COLUMN is_active BOOLEAN NOT NULL DEFAULT true,
    ADD COLUMN last_login_at TIMESTAMPTZ,
    -- Part of every token. Raising it signs the account out everywhere.
    ADD COLUMN token_version INTEGER NOT NULL DEFAULT 0;

-- Signed-in browsers and programs. Every access and refresh token belongs to
-- one and stops working with it.
CREATE TABLE user_sessions (
    id UUID PRIMARY KEY,
    user_id UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    -- Written at most once a minute.
    last_used_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    -- Moves on with every refresh.
    expires_at TIMESTAMPTZ NOT NULL,
    user_agent TEXT,
    address TEXT,
    -- SHA-256 of the refresh token. The token itself is never stored.
    refresh_hash TEXT NOT NULL,
    -- The one before, which works for another minute after `refreshed_at`.
    previous_refresh_hash TEXT,
    refreshed_at TIMESTAMPTZ
);
CREATE INDEX idx_user_sessions_user ON user_sessions(user_id);
CREATE INDEX idx_user_sessions_expires ON user_sessions(expires_at);

-- One-time codes from an authenticator app (RFC 6238).
CREATE TABLE user_two_factor (
    user_id UUID PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
    -- Base32, as shown in the QR code.
    secret TEXT NOT NULL,
    -- NULL until the first code was entered; not asked for before.
    confirmed_at TIMESTAMPTZ,
    -- Time step of the last accepted code, so that none works twice.
    last_used_step BIGINT NOT NULL DEFAULT 0,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

-- Each works once, when the app is out of reach.
CREATE TABLE user_recovery_codes (
    user_id UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    code_hash TEXT NOT NULL,
    PRIMARY KEY (user_id, code_hash)
);

ALTER TABLE api_keys
    -- NULL: everything the account may do. Otherwise names from
    -- src/auth/scopes.rs.
    ADD COLUMN scopes TEXT[],
    -- NULL: every station the account may see.
    ADD COLUMN station_ids UUID[];

-- ---------------------------------------------------------------
-- Roles
-- ---------------------------------------------------------------
-- Permission names are defined in src/auth/permissions.rs.
CREATE TABLE roles (
    id UUID PRIMARY KEY DEFAULT uuid_generate_v4(),
    name VARCHAR(255) NOT NULL UNIQUE,
    description TEXT NOT NULL DEFAULT '',
    permissions TEXT[] NOT NULL DEFAULT '{}',
    -- Hold on every station, including ones created later.
    all_stations_permissions TEXT[] NOT NULL DEFAULT '{}',
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    -- Hold on every playlist, including ones created later.
    all_playlists_permissions TEXT[] NOT NULL DEFAULT '{}'
);

CREATE TABLE role_stations (
    role_id UUID NOT NULL REFERENCES roles(id) ON DELETE CASCADE,
    station_id UUID NOT NULL REFERENCES stations(id) ON DELETE CASCADE,
    permissions TEXT[] NOT NULL DEFAULT '{}',
    PRIMARY KEY (role_id, station_id)
);
CREATE INDEX idx_role_stations_station ON role_stations(station_id);

CREATE TABLE role_playlists (
    role_id UUID NOT NULL REFERENCES roles(id) ON DELETE CASCADE,
    playlist_id UUID NOT NULL REFERENCES playlists(id) ON DELETE CASCADE,
    permissions TEXT[] NOT NULL DEFAULT '{}',
    PRIMARY KEY (role_id, playlist_id)
);
CREATE INDEX idx_role_playlists_playlist ON role_playlists(playlist_id);

CREATE TABLE user_roles (
    user_id UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    role_id UUID NOT NULL REFERENCES roles(id) ON DELETE CASCADE,
    PRIMARY KEY (user_id, role_id)
);
CREATE INDEX idx_user_roles_role ON user_roles(role_id);

-- ---------------------------------------------------------------
-- Server-wide settings
-- ---------------------------------------------------------------
-- How long data is kept, in days. 0 keeps it forever.
CREATE TABLE system_settings (
    id SMALLINT PRIMARY KEY DEFAULT 1 CHECK (id = 1),
    play_history_days INTEGER NOT NULL DEFAULT 365 CHECK (play_history_days >= 0),
    listener_stats_days INTEGER NOT NULL DEFAULT 90 CHECK (listener_stats_days >= 0),
    recordings_days INTEGER NOT NULL DEFAULT 0 CHECK (recordings_days >= 0),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    audit_log_days INTEGER NOT NULL DEFAULT 365 CHECK (audit_log_days >= 0),
    log_days INTEGER NOT NULL DEFAULT 14 CHECK (log_days >= 0)
);
INSERT INTO system_settings (id) VALUES (1);

CREATE TABLE web_settings (
    id SMALLINT PRIMARY KEY DEFAULT 1 CHECK (id = 1),
    -- Address visitors use, e.g. https://radio.example.com. Empty: unknown.
    public_url TEXT NOT NULL DEFAULT '',
    -- Advertise streams as <public_url>/listen/<mount> instead of Icecast's
    -- own address. Needs public_url.
    proxy_streams BOOLEAN NOT NULL DEFAULT true,
    https_enabled BOOLEAN NOT NULL DEFAULT false,
    certificate_source TEXT NOT NULL DEFAULT 'self_signed' CHECK (certificate_source IN ('self_signed', 'uploaded', 'files')),
    -- PEM. Each source keeps its own, so that switching between them loses
    -- nothing.
    self_signed_certificate TEXT,
    self_signed_key TEXT,
    uploaded_certificate TEXT,
    uploaded_key TEXT,
    -- 'files': read again whenever they change.
    certificate_path TEXT NOT NULL DEFAULT '',
    private_key_path TEXT NOT NULL DEFAULT '',
    redirect_to_https BOOLEAN NOT NULL DEFAULT false,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
INSERT INTO web_settings (id) VALUES (1);

ALTER TABLE icecast_settings
    ADD COLUMN max_listeners INTEGER NOT NULL DEFAULT 1000 CHECK (max_listeners BETWEEN 1 AND 100000),
    -- An external Icecast with a self-signed certificate: connect without
    -- checking who the certificate belongs to.
    ADD COLUMN external_accept_any_certificate BOOLEAN NOT NULL DEFAULT false;

CREATE TABLE backup_settings (
    id SMALLINT PRIMARY KEY DEFAULT 1 CHECK (id = 1),
    enabled BOOLEAN NOT NULL DEFAULT false,
    -- 0 = Monday ... 6 = Sunday; empty = every day.
    days SMALLINT[] NOT NULL DEFAULT '{}',
    time TIME NOT NULL DEFAULT '04:00',
    -- How many scheduled backups to keep. 0 keeps all.
    keep_count INTEGER NOT NULL DEFAULT 7 CHECK (keep_count >= 0),
    -- The database, jingles and presets are always included.
    include_music BOOLEAN NOT NULL DEFAULT false,
    include_recordings BOOLEAN NOT NULL DEFAULT false,
    -- When the days, the time or `enabled` last changed. Earlier times are not
    -- made up for.
    schedule_changed_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
INSERT INTO backup_settings (id) VALUES (1);

-- What happened. The files in BACKUP_DIR are the truth about what exists.
CREATE TABLE backup_runs (
    id UUID PRIMARY KEY DEFAULT uuid_generate_v4(),
    trigger TEXT NOT NULL CHECK (trigger IN ('manual', 'schedule', 'restore')),
    state TEXT NOT NULL DEFAULT 'running' CHECK (state IN ('running', 'completed', 'failed')),
    -- NULL once the file was deleted.
    file_name TEXT,
    bytes BIGINT NOT NULL DEFAULT 0,
    error TEXT,
    -- Stable name of the error, for translations.
    error_code TEXT,
    started_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    finished_at TIMESTAMPTZ
);
CREATE INDEX idx_backup_runs_started ON backup_runs(started_at DESC);

-- Who changed what in the panel or through the API.
CREATE TABLE audit_log (
    id BIGSERIAL PRIMARY KEY,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    -- Names are copied, so entries survive the account, station and object.
    user_id UUID REFERENCES users(id) ON DELETE SET NULL,
    -- Empty for a sign-in with a name that no account has.
    username TEXT NOT NULL,
    -- Set when an API token was used.
    token_name TEXT,
    token_prefix TEXT,
    address TEXT,
    method TEXT NOT NULL,
    -- Pattern in the router and the path as requested.
    route TEXT NOT NULL,
    path TEXT NOT NULL,
    station_id UUID REFERENCES stations(id) ON DELETE SET NULL,
    station_name TEXT,
    -- Name of what was changed within the station or the server.
    object TEXT,
    status SMALLINT NOT NULL,
    error_code TEXT
);
CREATE INDEX idx_audit_log_created ON audit_log(created_at DESC);
CREATE INDEX idx_audit_log_user ON audit_log(user_id, created_at DESC);
CREATE INDEX idx_audit_log_station ON audit_log(station_id, created_at DESC);

CREATE TABLE webhooks (
    id UUID PRIMARY KEY DEFAULT uuid_generate_v4(),
    -- NULL: events of every station and of the server itself.
    station_id UUID REFERENCES stations(id) ON DELETE CASCADE,
    name VARCHAR(255) NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('generic', 'discord', 'slack', 'telegram', 'tunein')),
    enabled BOOLEAN NOT NULL DEFAULT true,
    -- Event types, see src/events/mod.rs.
    events TEXT[] NOT NULL DEFAULT '{}',
    -- Depends on the kind; holds secrets.
    config JSONB NOT NULL DEFAULT '{}',
    -- Handlebars template of chat messages. Empty: the built-in text.
    message TEXT NOT NULL DEFAULT '',
    -- Addresses inside the server's own network are refused unless an
    -- administrator saved the webhook last.
    allow_private_targets BOOLEAN NOT NULL DEFAULT false,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
CREATE INDEX idx_webhooks_station ON webhooks(station_id);

CREATE TABLE webhook_deliveries (
    id BIGSERIAL PRIMARY KEY,
    webhook_id UUID NOT NULL REFERENCES webhooks(id) ON DELETE CASCADE,
    event_id UUID NOT NULL,
    event_type TEXT NOT NULL,
    payload JSONB NOT NULL,
    state TEXT NOT NULL DEFAULT 'pending' CHECK (state IN ('pending', 'delivered', 'failed')),
    attempts INTEGER NOT NULL DEFAULT 0,
    next_attempt_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    response_status INTEGER,
    error TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    finished_at TIMESTAMPTZ
);
CREATE INDEX idx_webhook_deliveries_webhook ON webhook_deliveries(webhook_id, id DESC);
CREATE INDEX idx_webhook_deliveries_due ON webhook_deliveries(next_attempt_at) WHERE state = 'pending';

-- ---------------------------------------------------------------
-- Songs and artists
-- ---------------------------------------------------------------
ALTER TABLE songs
    -- The first and the last date something may air on, by the clock of the
    -- server. NULL = no limit. The same for jingles and rules.
    ADD COLUMN valid_from DATE,
    ADD COLUMN valid_until DATE,
    -- MD5 of the audio packets without the tags around them, so that copies
    -- with other tags are recognised. NULL until the song was examined, ''
    -- when there is no audio in its file.
    ADD COLUMN content_hash TEXT,
    -- `artist` stays the credit as it is written. `artists` has everybody in
    -- it, the main artist first. 'pending' songs are split in the background:
    -- their list is empty until then. 'manual' lists are never changed by the
    -- server.
    ADD COLUMN artists TEXT[] NOT NULL DEFAULT '{}',
    ADD COLUMN artists_source TEXT NOT NULL DEFAULT 'pending'
        CHECK (artists_source IN ('pending', 'text', 'tags', 'manual'));

-- Cue points are chosen in another way than in v0.0.6, so songs are analyzed
-- again, those in a queue first. Their loudness is kept until then.
UPDATE songs SET analyzed_at = NULL WHERE analyzed_at IS NOT NULL;

-- Names with separators in them that are never split.
CREATE TABLE artist_names (
    name TEXT PRIMARY KEY
);

-- Names as they are compared. A function, because an index needs one.
CREATE FUNCTION artist_keys(names TEXT[]) RETURNS TEXT[]
    LANGUAGE sql IMMUTABLE PARALLEL SAFE
    AS $$ SELECT COALESCE(array_agg(lower(entry)), '{}') FROM unnest(names) AS entry $$;

CREATE INDEX idx_songs_unexamined ON songs(id) WHERE content_hash IS NULL;
CREATE INDEX idx_songs_artists ON songs USING gin (artist_keys(artists));
CREATE INDEX idx_songs_credit ON songs (lower(artist));
CREATE INDEX idx_songs_unsplit ON songs (id) WHERE artists_source = 'pending';

-- Songs somebody looked at and found to be different. Those of one dismissal
-- are never shown as duplicates of each other again.
CREATE TABLE duplicate_dismissals (
    dismissal_id UUID NOT NULL,
    song_id UUID NOT NULL REFERENCES songs(id) ON DELETE CASCADE,
    PRIMARY KEY (dismissal_id, song_id)
);
CREATE INDEX idx_duplicate_dismissals_song ON duplicate_dismissals(song_id);

-- ---------------------------------------------------------------
-- Playlists
-- ---------------------------------------------------------------
ALTER TABLE playlists
    -- 'chart' forces playback in playlist order, whatever AutoDJ mode picks it.
    ADD COLUMN mode TEXT NOT NULL DEFAULT 'standard' CHECK (mode IN ('standard', 'chart')),
    -- How its runs are kept, see live_broadcasts.
    ADD COLUMN record BOOLEAN NOT NULL DEFAULT false,
    ADD COLUMN record_clean BOOLEAN NOT NULL DEFAULT false,
    ADD COLUMN record_format TEXT NOT NULL DEFAULT 'mp3' CHECK (record_format IN ('mp3', 'aac', 'vorbis', 'opus', 'flac')),
    ADD COLUMN record_bitrate_kbps INTEGER NOT NULL DEFAULT 192 CHECK (record_bitrate_kbps BETWEEN 8 AND 512),
    ADD COLUMN tracklist BOOLEAN NOT NULL DEFAULT false;

-- ---------------------------------------------------------------
-- Mount points
-- ---------------------------------------------------------------
CREATE TABLE station_mounts (
    id UUID PRIMARY KEY DEFAULT uuid_generate_v4(),
    station_id UUID NOT NULL REFERENCES stations(id) ON DELETE CASCADE,
    -- Unencoded, with one leading slash. All stations share one Icecast.
    path VARCHAR(255) NOT NULL UNIQUE,
    name VARCHAR(255) NOT NULL DEFAULT '',
    format TEXT NOT NULL DEFAULT 'mp3' CHECK (format IN ('mp3', 'aac', 'vorbis', 'opus', 'flac')),
    -- Ignored by lossless formats.
    bitrate_kbps INTEGER NOT NULL DEFAULT 128 CHECK (bitrate_kbps BETWEEN 8 AND 512),
    sample_rate INTEGER NOT NULL DEFAULT 44100 CHECK (sample_rate IN (44100, 48000)),
    channels SMALLINT NOT NULL DEFAULT 2 CHECK (channels IN (1, 2)),
    enabled BOOLEAN NOT NULL DEFAULT true,
    -- The one advertised by the API and the panel.
    is_default BOOLEAN NOT NULL DEFAULT false,
    -- Listed in public Icecast directories.
    is_public BOOLEAN NOT NULL DEFAULT false,
    position INTEGER NOT NULL DEFAULT 0,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
CREATE INDEX idx_station_mounts_station ON station_mounts(station_id, position);
CREATE UNIQUE INDEX uniq_station_mounts_default ON station_mounts(station_id) WHERE is_default;

-- Every station keeps the address it had. Of stations that shared one mount
-- the oldest keeps it and the others get a suffix, because one Icecast source
-- cannot serve both. Those come last, so that they never take an address
-- another station already had.
DO $$
DECLARE
    station RECORD;
    candidate TEXT;
    suffix TEXT;
    n INTEGER;
BEGIN
    FOR station IN
        WITH source AS (
            SELECT id, created_at,
                   COALESCE(NULLIF(output_mount, ''),
                            CASE WHEN COALESCE(stream_url, '') = '' THEN name || '.mp3'
                                 WHEN stream_url LIKE '%.mp3' THEN stream_url
                                 ELSE stream_url || '.mp3' END) AS mount
            FROM stations
        ), cleaned AS (
            SELECT id, created_at,
                   COALESCE(NULLIF(left(regexp_replace(trim(BOTH '/' FROM mount), '/+', '/', 'g'), 254), ''),
                            id::text || '.mp3') AS mount
            FROM source
        ), numbered AS (
            SELECT *, row_number() OVER (PARTITION BY mount ORDER BY created_at, id) > 1 AS shared FROM cleaned
        )
        SELECT id, mount FROM numbered ORDER BY shared, created_at, id
    LOOP
        n := 1;
        candidate := '/' || station.mount;
        WHILE EXISTS (SELECT 1 FROM station_mounts WHERE path = candidate) LOOP
            n := n + 1;
            suffix := '-' || n || '.mp3';
            candidate := '/' || left(regexp_replace(station.mount, '\.mp3$', ''), 254 - length(suffix)) || suffix;
        END LOOP;
        INSERT INTO station_mounts (station_id, path, is_default) VALUES (station.id, candidate, true);
    END LOOP;
END $$;

ALTER TABLE stations
    -- Views of demo sandboxes select these columns. Sandboxes made by an older
    -- version are rebuilt before their next use (see src/demo.rs).
    DROP COLUMN stream_url CASCADE,
    DROP COLUMN output_mount CASCADE,
    -- Every item is brought to the same loudness (EBU R 128) before it is
    -- mixed.
    ADD COLUMN loudness_enabled BOOLEAN NOT NULL DEFAULT true,
    -- LUFS.
    ADD COLUMN loudness_target REAL NOT NULL DEFAULT -16 CHECK (loudness_target BETWEEN -30 AND -8);

-- ---------------------------------------------------------------
-- Sound processing. A station uses Stereo Tool or master_me, never both.
-- ---------------------------------------------------------------
-- Stereo Tool is proprietary and not part of Surcast: an administrator uploads
-- the command line version. File and presets live in STEREO_TOOL_DIR.
CREATE TABLE stereo_tool_settings (
    id SMALLINT PRIMARY KEY DEFAULT 1 CHECK (id = 1),
    license_key TEXT NOT NULL DEFAULT '',
    -- What the program said against the licence key when it was checked.
    key_rejected BOOLEAN NOT NULL DEFAULT false,
    -- As the program reports it; empty while it is not installed.
    version TEXT NOT NULL DEFAULT '',
    installed_at TIMESTAMPTZ
);
INSERT INTO stereo_tool_settings (id) VALUES (1);

CREATE TABLE station_stereo_tool (
    station_id UUID PRIMARY KEY REFERENCES stations(id) ON DELETE CASCADE,
    enabled BOOLEAN NOT NULL DEFAULT false,
    -- Name of the uploaded .sts file; empty: none.
    preset_name TEXT NOT NULL DEFAULT '',
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

-- master_me is a part of Surcast.
CREATE TABLE station_master_me (
    station_id UUID PRIMARY KEY REFERENCES stations(id) ON DELETE CASCADE,
    enabled BOOLEAN NOT NULL DEFAULT false,
    preset TEXT NOT NULL DEFAULT 'music_general',
    -- What differs from the preset: numbers by the name of the parameter.
    settings JSONB NOT NULL DEFAULT '{}'
);

-- ---------------------------------------------------------------
-- TTS configuration (server-wide)
-- ---------------------------------------------------------------
CREATE TABLE tts_settings (
    id SMALLINT PRIMARY KEY DEFAULT 1 CHECK (id = 1),
    -- How long a clip that already played is kept for reuse.
    retention_hours INTEGER NOT NULL DEFAULT 24 CHECK (retention_hours >= 0),
    script_timeout_seconds INTEGER NOT NULL DEFAULT 30 CHECK (script_timeout_seconds BETWEEN 1 AND 300)
);
INSERT INTO tts_settings (id) VALUES (1);

-- Providers are tried in ascending priority until one succeeds.
CREATE TABLE tts_providers (
    provider TEXT PRIMARY KEY CHECK (provider IN ('elevenlabs', 'edge', 'gtts')),
    priority INTEGER NOT NULL,
    enabled BOOLEAN NOT NULL,
    api_key TEXT NOT NULL DEFAULT '',
    voice TEXT NOT NULL DEFAULT '',
    model TEXT NOT NULL DEFAULT ''
);
INSERT INTO tts_providers (provider, priority, enabled, model) VALUES
    ('elevenlabs', 0, false, 'eleven_multilingual_v2'),
    ('edge', 1, true, ''),
    ('gtts', 2, true, '');

-- Libraries requested in the panel, reinstalled when the environment is
-- rebuilt. The built-in set is not listed here.
CREATE TABLE tts_python_packages (
    name TEXT PRIMARY KEY,
    requirement TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE TABLE tts_templates (
    id UUID PRIMARY KEY DEFAULT uuid_generate_v4(),
    name VARCHAR(255) NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('handlebars', 'python')),
    content TEXT NOT NULL,
    language TEXT NOT NULL DEFAULT 'pl-PL',
    -- Per-provider voice overrides: {"edge": "pl-PL-ZofiaNeural"}.
    voices JSONB NOT NULL DEFAULT '{}',
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    -- Length of the speech made last from it. Ad breaks are filled before
    -- theirs is made, and clips are deleted soon after they played.
    last_clip_ms INTEGER,
    -- Written for one block alone, so nobody else can choose it. It is saved
    -- together with its block, and deleted once that has left the queue.
    one_off BOOLEAN NOT NULL DEFAULT false
);

-- Synthesized audio, addressed by content.
CREATE TABLE tts_clips (
    id UUID PRIMARY KEY DEFAULT uuid_generate_v4(),
    -- SHA-256 over provider, model, voice, language and text.
    cache_key TEXT NOT NULL UNIQUE,
    provider TEXT NOT NULL,
    voice TEXT NOT NULL DEFAULT '',
    text TEXT NOT NULL,
    file_path TEXT NOT NULL,
    duration_ms INTEGER NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    last_used_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    played_at TIMESTAMPTZ,
    loudness REAL,
    true_peak_db REAL
);

-- ---------------------------------------------------------------
-- Jingles: short clips outside the music library, grouped into sets
-- ---------------------------------------------------------------
CREATE TABLE station_campaigns (
    id UUID PRIMARY KEY DEFAULT uuid_generate_v4(),
    station_id UUID NOT NULL REFERENCES stations(id) ON DELETE CASCADE,
    name VARCHAR(255) NOT NULL,
    advertiser VARCHAR(255) NOT NULL,
    enabled BOOLEAN NOT NULL DEFAULT true,
    -- Both days included.
    starts_on DATE NOT NULL,
    ends_on DATE NOT NULL,
    plays_per_day INTEGER NOT NULL CHECK (plays_per_day BETWEEN 1 AND 1000),
    -- 0 = Monday; empty = every day.
    days SMALLINT[] NOT NULL DEFAULT '{}',
    window_start TIME,
    window_end TIME,
    -- NULL = as many as the days give.
    total_plays INTEGER CHECK (total_plays >= 1),
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    CHECK (starts_on <= ends_on),
    CHECK ((window_start IS NULL) = (window_end IS NULL))
);
CREATE INDEX idx_station_campaigns_station ON station_campaigns(station_id);

CREATE TABLE station_jingle_sets (
    id UUID PRIMARY KEY DEFAULT uuid_generate_v4(),
    station_id UUID NOT NULL REFERENCES stations(id) ON DELETE CASCADE,
    name VARCHAR(255) NOT NULL,
    -- 'shuffle' plays every jingle once before any is repeated.
    playback_order TEXT NOT NULL DEFAULT 'shuffle' CHECK (playback_order IN ('shuffle', 'random', 'sequential')),
    -- When false, players keep showing the title of the song before.
    show_title BOOLEAN NOT NULL DEFAULT false,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    -- The spots of a campaign are the jingles of a set of its own, which shows
    -- nowhere among the jingles. Its name is that of the campaign, so it does
    -- not have to be unique.
    campaign_id UUID UNIQUE REFERENCES station_campaigns(id) ON DELETE CASCADE,
    -- Shows can be recorded without jingles and speech. What is marked stays
    -- in anyway. The mark of a set counts for all of its jingles, however they
    -- are played.
    keep_in_recordings BOOLEAN NOT NULL DEFAULT false
);
CREATE UNIQUE INDEX station_jingle_sets_station_id_name_key ON station_jingle_sets(station_id, name) WHERE campaign_id IS NULL;

CREATE TABLE station_jingles (
    id UUID PRIMARY KEY DEFAULT uuid_generate_v4(),
    set_id UUID NOT NULL REFERENCES station_jingle_sets(id) ON DELETE CASCADE,
    name VARCHAR(255) NOT NULL,
    enabled BOOLEAN NOT NULL DEFAULT true,
    position INTEGER NOT NULL DEFAULT 0,
    -- Absolute, below JINGLES_DIR.
    file_path TEXT NOT NULL,
    file_size BIGINT NOT NULL DEFAULT 0,
    mime_type VARCHAR(100) NOT NULL DEFAULT 'audio/mpeg',
    duration_ms INTEGER NOT NULL,
    -- Seconds. Mark off the silence around the clip, like those of songs; 0 as
    -- the end means the whole clip.
    cue_in DOUBLE PRECISION NOT NULL DEFAULT 0,
    cue_out DOUBLE PRECISION NOT NULL DEFAULT 0,
    loudness REAL,
    true_peak_db REAL,
    -- How far 'shuffle' and 'sequential' got.
    played_in_cycle BOOLEAN NOT NULL DEFAULT false,
    last_queued_at TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    valid_from DATE,
    valid_until DATE,
    -- How often a spot is chosen compared with the others of its campaign.
    weight INTEGER NOT NULL DEFAULT 1 CHECK (weight BETWEEN 1 AND 100)
);
CREATE INDEX idx_station_jingles_set ON station_jingles(set_id, position);

-- ---------------------------------------------------------------
-- Advertising: the breaks that campaigns air in, and proof of play
-- ---------------------------------------------------------------
CREATE TABLE station_ad_breaks (
    id UUID PRIMARY KEY DEFAULT uuid_generate_v4(),
    station_id UUID NOT NULL REFERENCES stations(id) ON DELETE CASCADE,
    name VARCHAR(255) NOT NULL DEFAULT '',
    enabled BOOLEAN NOT NULL DEFAULT true,
    -- Either fixed times or an interval.
    times TIME[] NOT NULL DEFAULT '{}',
    every_minutes INTEGER CHECK (every_minutes BETWEEN 1 AND 1440),
    days SMALLINT[] NOT NULL DEFAULT '{}',
    -- With the opening and the closing.
    max_seconds INTEGER NOT NULL CHECK (max_seconds BETWEEN 5 AND 3600),
    -- In this order: opening jingle, opening speech, spots, closing speech,
    -- closing jingle. A set or a template that is deleted leaves the break
    -- without it.
    opening_set_id UUID REFERENCES station_jingle_sets(id) ON DELETE SET NULL,
    closing_set_id UUID REFERENCES station_jingle_sets(id) ON DELETE SET NULL,
    last_fired_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    opening_template_id UUID REFERENCES tts_templates(id) ON DELETE SET NULL,
    closing_template_id UUID REFERENCES tts_templates(id) ON DELETE SET NULL,
    CHECK ((every_minutes IS NULL) = (cardinality(times) > 0))
);
CREATE INDEX idx_station_ad_breaks_station ON station_ad_breaks(station_id);

-- Proof of play. Campaigns and spots are no foreign keys, and their names are
-- copied: this outlives both.
CREATE TABLE ad_plays (
    id BIGSERIAL PRIMARY KEY,
    station_id UUID NOT NULL REFERENCES stations(id) ON DELETE CASCADE,
    campaign_id UUID NOT NULL,
    spot_id UUID NOT NULL,
    queue_item_id UUID NOT NULL,
    campaign_name TEXT NOT NULL,
    advertiser TEXT NOT NULL,
    spot_name TEXT NOT NULL,
    duration_ms INTEGER NOT NULL,
    started_at TIMESTAMPTZ NOT NULL,
    -- NULL while on air.
    ended_at TIMESTAMPTZ,
    seconds_heard DOUBLE PRECISION NOT NULL DEFAULT 0,
    -- Only these count.
    completed BOOLEAN NOT NULL DEFAULT false,
    listeners INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX idx_ad_plays_station_time ON ad_plays(station_id, started_at);
CREATE INDEX idx_ad_plays_campaign_time ON ad_plays(campaign_id, started_at);
CREATE INDEX idx_ad_plays_item ON ad_plays(queue_item_id);
CREATE INDEX idx_ad_plays_open ON ad_plays(station_id) WHERE ended_at IS NULL;

-- What was planned on past days, kept when a campaign is changed or deleted.
-- Days that are missing here follow from the campaign as it is.
CREATE TABLE ad_campaign_days (
    campaign_id UUID NOT NULL,
    day DATE NOT NULL,
    station_id UUID NOT NULL REFERENCES stations(id) ON DELETE CASCADE,
    campaign_name TEXT NOT NULL,
    advertiser TEXT NOT NULL,
    planned INTEGER NOT NULL,
    PRIMARY KEY (campaign_id, day)
);
CREATE INDEX idx_ad_campaign_days_station ON ad_campaign_days(station_id, day);

-- ---------------------------------------------------------------
-- Rules that put speech and jingles into the queue
-- ---------------------------------------------------------------
-- How a block is played, for rules and for the blocks they make:
-- 'insert' gives it a turn of its own in the queue.
-- 'overlay' mixes it over the program: over the beginning ('before') or the
-- end ('after') of its anchor, `overlay_offset_ms` away from it. With the
-- target 'block' it lies over the inserted block next to the anchor when there
-- is one.
-- 'bridge' lays it over the end of one item and the beginning of the next: at
-- the boundary behind ('after') or in front of ('before') its anchor. It
-- starts `lead_in_ms` before the first one ends, and the next one starts
-- `lead_out_ms` before the block ends.
-- Under an overlay or a bridge the program is turned down by `duck_db`, unless
-- `duck` is false.
CREATE TABLE station_tts_rules (
    id UUID PRIMARY KEY DEFAULT uuid_generate_v4(),
    station_id UUID NOT NULL REFERENCES stations(id) ON DELETE CASCADE,
    template_id UUID NOT NULL REFERENCES tts_templates(id) ON DELETE RESTRICT,
    name VARCHAR(255) NOT NULL DEFAULT '',
    enabled BOOLEAN NOT NULL DEFAULT true,
    trigger TEXT NOT NULL CHECK (trigger IN ('song', 'playlist_start', 'playlist_end', 'schedule', 'interval')),
    placement TEXT NOT NULL CHECK (placement IN ('before', 'after')),
    playlist_id UUID REFERENCES playlists(id) ON DELETE CASCADE,
    -- Case-insensitive substring conditions of the 'song' trigger; '' matches all.
    match_title TEXT NOT NULL DEFAULT '',
    match_artist TEXT NOT NULL DEFAULT '',
    match_album TEXT NOT NULL DEFAULT '',
    every_n INTEGER NOT NULL DEFAULT 1 CHECK (every_n >= 1),
    -- 0 = Monday ... 6 = Sunday; empty = every day.
    days SMALLINT[] NOT NULL DEFAULT '{}',
    -- Clock times of the 'schedule' trigger.
    times TIME[] NOT NULL DEFAULT '{}',
    -- Optional time-of-day window for the other triggers.
    window_start TIME,
    window_end TIME,
    pregenerate TEXT NOT NULL DEFAULT 'none' CHECK (pregenerate IN ('none', 'songs_ahead', 'playlist')),
    pregenerate_songs INTEGER NOT NULL DEFAULT 5 CHECK (pregenerate_songs BETWEEN 1 AND 100),
    -- Runtime state of `every_n` and of the 'schedule' trigger.
    songs_counter INTEGER NOT NULL DEFAULT 0,
    last_fired_at TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    -- Of the 'interval' trigger.
    every_minutes INTEGER NOT NULL DEFAULT 60 CHECK (every_minutes BETWEEN 1 AND 1440),
    mode TEXT NOT NULL DEFAULT 'insert' CHECK (mode IN ('insert', 'overlay', 'bridge')),
    overlay_offset_ms INTEGER NOT NULL DEFAULT 1000 CHECK (overlay_offset_ms BETWEEN 0 AND 60000),
    duck_db REAL NOT NULL DEFAULT -12 CHECK (duck_db BETWEEN -40 AND 0),
    overlay_target TEXT NOT NULL DEFAULT 'song' CHECK (overlay_target IN ('song', 'block')),
    -- As in station_schedules.
    holiday_rule TEXT NOT NULL DEFAULT 'any' CHECK (holiday_rule IN ('any', 'skip', 'only')),
    valid_from DATE,
    valid_until DATE,
    duck BOOLEAN NOT NULL DEFAULT true,
    lead_in_ms INTEGER NOT NULL DEFAULT 5000 CHECK (lead_in_ms BETWEEN 0 AND 60000),
    lead_out_ms INTEGER NOT NULL DEFAULT 10000 CHECK (lead_out_ms BETWEEN 0 AND 60000),
    -- As in station_jingle_sets.
    keep_in_recordings BOOLEAN NOT NULL DEFAULT false
);
CREATE INDEX idx_station_tts_rules_station ON station_tts_rules(station_id);
CREATE INDEX idx_station_tts_rules_template ON station_tts_rules(template_id);

-- Same conditions as station_tts_rules.
CREATE TABLE station_jingle_rules (
    id UUID PRIMARY KEY DEFAULT uuid_generate_v4(),
    station_id UUID NOT NULL REFERENCES stations(id) ON DELETE CASCADE,
    set_id UUID NOT NULL REFERENCES station_jingle_sets(id) ON DELETE CASCADE,
    name VARCHAR(255) NOT NULL DEFAULT '',
    enabled BOOLEAN NOT NULL DEFAULT true,
    trigger TEXT NOT NULL CHECK (trigger IN ('song', 'playlist_start', 'playlist_end', 'schedule', 'interval')),
    placement TEXT NOT NULL CHECK (placement IN ('before', 'after')),
    playlist_id UUID REFERENCES playlists(id) ON DELETE CASCADE,
    match_title TEXT NOT NULL DEFAULT '',
    match_artist TEXT NOT NULL DEFAULT '',
    match_album TEXT NOT NULL DEFAULT '',
    every_n INTEGER NOT NULL DEFAULT 1 CHECK (every_n >= 1),
    every_minutes INTEGER NOT NULL DEFAULT 60 CHECK (every_minutes BETWEEN 1 AND 1440),
    days SMALLINT[] NOT NULL DEFAULT '{}',
    times TIME[] NOT NULL DEFAULT '{}',
    window_start TIME,
    window_end TIME,
    songs_counter INTEGER NOT NULL DEFAULT 0,
    last_fired_at TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    mode TEXT NOT NULL DEFAULT 'insert' CHECK (mode IN ('insert', 'overlay', 'bridge')),
    overlay_offset_ms INTEGER NOT NULL DEFAULT 1000 CHECK (overlay_offset_ms BETWEEN 0 AND 60000),
    duck_db REAL NOT NULL DEFAULT -12 CHECK (duck_db BETWEEN -40 AND 0),
    overlay_target TEXT NOT NULL DEFAULT 'song' CHECK (overlay_target IN ('song', 'block')),
    holiday_rule TEXT NOT NULL DEFAULT 'any' CHECK (holiday_rule IN ('any', 'skip', 'only')),
    valid_from DATE,
    valid_until DATE,
    duck BOOLEAN NOT NULL DEFAULT true,
    lead_in_ms INTEGER NOT NULL DEFAULT 5000 CHECK (lead_in_ms BETWEEN 0 AND 60000),
    lead_out_ms INTEGER NOT NULL DEFAULT 10000 CHECK (lead_out_ms BETWEEN 0 AND 60000),
    keep_in_recordings BOOLEAN NOT NULL DEFAULT false
);
CREATE INDEX idx_station_jingle_rules_station ON station_jingle_rules(station_id);
CREATE INDEX idx_station_jingle_rules_set ON station_jingle_rules(set_id);

-- ---------------------------------------------------------------
-- Queue: a row is a song (song_id), speech (tts_blocks row) or a jingle
-- (jingle_blocks row)
-- ---------------------------------------------------------------
ALTER TABLE station_queue
    ALTER COLUMN song_id DROP NOT NULL,
    -- First / last song of one playlist run (a queued playlist, a chart pass, a
    -- schedule slot). 'playlist_start' and 'playlist_end' rules anchor to them.
    ADD COLUMN playlist_first BOOLEAN NOT NULL DEFAULT false,
    ADD COLUMN playlist_last BOOLEAN NOT NULL DEFAULT false,
    -- Rules of both kinds already evaluated against this song row, so a block
    -- the user removed is not inserted again.
    ADD COLUMN rule_ids UUID[] NOT NULL DEFAULT '{}',
    -- Set on rows queued automatically (AutoDJ, schedule slots), NULL for rows
    -- queued by hand: the slot they belong to, and how to take the choice back
    -- when the row is dropped before it plays.
    ADD COLUMN auto_pick JSONB;

CREATE TABLE tts_blocks (
    queue_item_id UUID PRIMARY KEY REFERENCES station_queue(id) ON DELETE CASCADE,
    template_id UUID NOT NULL REFERENCES tts_templates(id) ON DELETE RESTRICT,
    -- NULL for blocks inserted by hand.
    rule_id UUID REFERENCES station_tts_rules(id) ON DELETE SET NULL,
    -- The song row an automatic block is glued to. No foreign key: a played
    -- anchor is trimmed while its 'after' block is still upcoming.
    anchor_item_id UUID,
    placement TEXT NOT NULL DEFAULT 'before' CHECK (placement IN ('before', 'after')),
    pregenerate TEXT NOT NULL DEFAULT 'none' CHECK (pregenerate IN ('none', 'songs_ahead', 'playlist')),
    pregenerate_songs INTEGER NOT NULL DEFAULT 5,
    status TEXT NOT NULL DEFAULT 'pending' CHECK (status IN ('pending', 'rendering', 'ready', 'failed')),
    -- Fingerprint of everything the text depends on; a change re-renders.
    context_key TEXT NOT NULL DEFAULT '',
    -- Estimated air time the text was rendered for.
    planned_at TIMESTAMPTZ,
    text TEXT,
    clip_id UUID REFERENCES tts_clips(id) ON DELETE SET NULL,
    error TEXT,
    attempts INTEGER NOT NULL DEFAULT 0,
    next_attempt_at TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    mode TEXT NOT NULL DEFAULT 'insert' CHECK (mode IN ('insert', 'overlay', 'bridge')),
    overlay_offset_ms INTEGER NOT NULL DEFAULT 1000 CHECK (overlay_offset_ms BETWEEN 0 AND 60000),
    duck_db REAL NOT NULL DEFAULT -12 CHECK (duck_db BETWEEN -40 AND 0),
    overlay_target TEXT NOT NULL DEFAULT 'song' CHECK (overlay_target IN ('song', 'block')),
    -- Set for overlays that lie over whatever plays at that time. They have no
    -- anchor.
    airs_at TIMESTAMPTZ,
    duck BOOLEAN NOT NULL DEFAULT true,
    lead_in_ms INTEGER NOT NULL DEFAULT 5000 CHECK (lead_in_ms BETWEEN 0 AND 60000),
    lead_out_ms INTEGER NOT NULL DEFAULT 10000 CHECK (lead_out_ms BETWEEN 0 AND 60000),
    -- Set on every row of an ad break in the queue, its opening and closing
    -- included.
    ad_break_id UUID REFERENCES station_ad_breaks(id) ON DELETE SET NULL,
    -- One occurrence of a break. Its rows stay together, in the order of
    -- ad_order: negative in the opening, 0 for the first spot.
    ad_group UUID,
    ad_order SMALLINT NOT NULL DEFAULT 0,
    -- When the row was expected on air. Much later it is not played any more.
    ad_airs_at TIMESTAMPTZ,
    keep_in_recordings BOOLEAN NOT NULL DEFAULT false
);
CREATE INDEX idx_tts_blocks_template ON tts_blocks(template_id);
CREATE INDEX idx_tts_blocks_rule ON tts_blocks(rule_id);
CREATE INDEX idx_tts_blocks_clip ON tts_blocks(clip_id);

-- The columns mean the same as in tts_blocks.
CREATE TABLE jingle_blocks (
    queue_item_id UUID PRIMARY KEY REFERENCES station_queue(id) ON DELETE CASCADE,
    jingle_id UUID NOT NULL REFERENCES station_jingles(id) ON DELETE CASCADE,
    -- NULL for jingles inserted by hand or by a clock.
    rule_id UUID REFERENCES station_jingle_rules(id) ON DELETE SET NULL,
    anchor_item_id UUID,
    placement TEXT NOT NULL DEFAULT 'before' CHECK (placement IN ('before', 'after')),
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    mode TEXT NOT NULL DEFAULT 'insert' CHECK (mode IN ('insert', 'overlay', 'bridge')),
    overlay_offset_ms INTEGER NOT NULL DEFAULT 1000 CHECK (overlay_offset_ms BETWEEN 0 AND 60000),
    duck_db REAL NOT NULL DEFAULT -12 CHECK (duck_db BETWEEN -40 AND 0),
    overlay_target TEXT NOT NULL DEFAULT 'song' CHECK (overlay_target IN ('song', 'block')),
    airs_at TIMESTAMPTZ,
    ad_break_id UUID REFERENCES station_ad_breaks(id) ON DELETE SET NULL,
    ad_group UUID,
    ad_order SMALLINT NOT NULL DEFAULT 0,
    ad_airs_at TIMESTAMPTZ,
    duck BOOLEAN NOT NULL DEFAULT true,
    lead_in_ms INTEGER NOT NULL DEFAULT 5000 CHECK (lead_in_ms BETWEEN 0 AND 60000),
    lead_out_ms INTEGER NOT NULL DEFAULT 10000 CHECK (lead_out_ms BETWEEN 0 AND 60000),
    keep_in_recordings BOOLEAN NOT NULL DEFAULT false
);
CREATE INDEX idx_jingle_blocks_jingle ON jingle_blocks(jingle_id);
CREATE INDEX idx_jingle_blocks_rule ON jingle_blocks(rule_id);

-- ---------------------------------------------------------------
-- Clocks: a repeating sequence of sources ("2 hits, a jingle, 1 classic")
-- ---------------------------------------------------------------
CREATE TABLE station_clocks (
    id UUID PRIMARY KEY DEFAULT uuid_generate_v4(),
    station_id UUID NOT NULL REFERENCES stations(id) ON DELETE CASCADE,
    name VARCHAR(255) NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE (station_id, name)
);

CREATE TABLE station_clock_items (
    id UUID PRIMARY KEY DEFAULT uuid_generate_v4(),
    clock_id UUID NOT NULL REFERENCES station_clocks(id) ON DELETE CASCADE,
    position INTEGER NOT NULL,
    source_type TEXT NOT NULL CHECK (source_type IN ('playlist', 'station_library', 'global_library', 'jingle_set')),
    playlist_id UUID REFERENCES playlists(id) ON DELETE CASCADE,
    jingle_set_id UUID REFERENCES station_jingle_sets(id) ON DELETE CASCADE,
    -- Items taken before the clock moves on.
    count INTEGER NOT NULL DEFAULT 1 CHECK (count BETWEEN 1 AND 50),
    mode TEXT NOT NULL DEFAULT 'shuffle' CHECK (mode IN ('random', 'shuffle', 'oldest', 'sequential', 'reverse')),
    CHECK ((source_type = 'playlist') = (playlist_id IS NOT NULL)),
    CHECK ((source_type = 'jingle_set') = (jingle_set_id IS NOT NULL))
);
CREATE INDEX idx_station_clock_items_clock ON station_clock_items(clock_id, position);

-- ---------------------------------------------------------------
-- Rotations: songs of a playlist mixed in at a fixed pace
-- ---------------------------------------------------------------
CREATE TABLE station_rotations (
    id UUID PRIMARY KEY DEFAULT uuid_generate_v4(),
    station_id UUID NOT NULL REFERENCES stations(id) ON DELETE CASCADE,
    playlist_id UUID NOT NULL REFERENCES playlists(id) ON DELETE CASCADE,
    name VARCHAR(255) NOT NULL DEFAULT '',
    enabled BOOLEAN NOT NULL DEFAULT true,
    -- Checked in this order when several are due.
    position INTEGER NOT NULL DEFAULT 0,
    pace TEXT NOT NULL CHECK (pace IN ('songs', 'minutes', 'hourly')),
    -- 'songs': after this many songs; 'minutes': after this many minutes.
    every INTEGER NOT NULL DEFAULT 4 CHECK (every BETWEEN 1 AND 1440),
    -- 'hourly': at the first song after this minute.
    minute_of_hour SMALLINT NOT NULL DEFAULT 0 CHECK (minute_of_hour BETWEEN 0 AND 59),
    mode TEXT NOT NULL DEFAULT 'shuffle' CHECK (mode IN ('random', 'shuffle', 'oldest', 'sequential', 'reverse')),
    days SMALLINT[] NOT NULL DEFAULT '{}',
    window_start TIME,
    window_end TIME,
    songs_counter INTEGER NOT NULL DEFAULT 0,
    last_fired_at TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
CREATE INDEX idx_station_rotations_station ON station_rotations(station_id, position);

-- ---------------------------------------------------------------
-- AutoDJ
-- ---------------------------------------------------------------
ALTER TABLE station_auto_fill
    -- 'shuffle' plays a source in full before a song is repeated; 'oldest'
    -- prefers what has not been on air for longest.
    DROP CONSTRAINT station_auto_fill_mode_check,
    ADD CONSTRAINT station_auto_fill_mode_check
        CHECK (mode IN ('random', 'shuffle', 'oldest', 'sequential', 'reverse')),
    -- No repeat within this many minutes. 0 = off. They apply to everything
    -- chosen automatically, in schedule slots too.
    ADD COLUMN song_separation_minutes INTEGER NOT NULL DEFAULT 0 CHECK (song_separation_minutes BETWEEN 0 AND 10080),
    ADD COLUMN artist_separation_minutes INTEGER NOT NULL DEFAULT 0 CHECK (artist_separation_minutes BETWEEN 0 AND 10080),
    ADD COLUMN album_separation_minutes INTEGER NOT NULL DEFAULT 0 CHECK (album_separation_minutes BETWEEN 0 AND 10080),
    ADD COLUMN clock_id UUID REFERENCES station_clocks(id) ON DELETE SET NULL;

-- Where an automatic (AutoDJ / schedule) run of a chart playlist stands.
-- `run_key` names the run (one schedule occurrence, or 'auto_fill'); a new
-- key restarts the chart from the top.
CREATE TABLE station_chart_progress (
    station_id UUID NOT NULL REFERENCES stations(id) ON DELETE CASCADE,
    playlist_id UUID NOT NULL REFERENCES playlists(id) ON DELETE CASCADE,
    run_key TEXT NOT NULL,
    last_song_id UUID,
    last_position INTEGER NOT NULL DEFAULT -1,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    PRIMARY KEY (station_id, playlist_id)
);

-- Where the running clock stands. As in station_chart_progress a new
-- `run_key` restarts it from the top.
CREATE TABLE station_clock_progress (
    station_id UUID NOT NULL REFERENCES stations(id) ON DELETE CASCADE,
    clock_id UUID NOT NULL REFERENCES station_clocks(id) ON DELETE CASCADE,
    run_key TEXT NOT NULL,
    item_position INTEGER NOT NULL DEFAULT 0,
    taken INTEGER NOT NULL DEFAULT 0,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    PRIMARY KEY (station_id, clock_id)
);

-- Where 'shuffle' stands in a source.
CREATE TABLE station_shuffle_played (
    station_id UUID NOT NULL REFERENCES stations(id) ON DELETE CASCADE,
    -- 'playlist:<id>', 'station_library' or 'global_library'.
    source_key TEXT NOT NULL,
    song_id UUID NOT NULL REFERENCES songs(id) ON DELETE CASCADE,
    -- The round the song was last chosen in. The highest one of a source is
    -- running; songs without its number are still to come.
    cycle INTEGER NOT NULL,
    PRIMARY KEY (station_id, source_key, song_id)
);
CREATE INDEX idx_station_shuffle_played_song ON station_shuffle_played(song_id);

-- Where 'sequential' and 'reverse' stand in a source.
CREATE TABLE station_sequence_progress (
    station_id UUID NOT NULL REFERENCES stations(id) ON DELETE CASCADE,
    source_key TEXT NOT NULL,
    mode TEXT NOT NULL CHECK (mode IN ('sequential', 'reverse')),
    last_song_id UUID NOT NULL,
    -- Its place in the source, for when the song is no longer there.
    last_index INTEGER NOT NULL,
    PRIMARY KEY (station_id, source_key, mode)
);

-- What listeners hear when a started station delivers no program for
-- `after_seconds`: songs of this playlist, until the queue plays again.
CREATE TABLE station_emergency (
    station_id UUID PRIMARY KEY REFERENCES stations(id) ON DELETE CASCADE,
    enabled BOOLEAN NOT NULL DEFAULT false,
    playlist_id UUID REFERENCES playlists(id) ON DELETE SET NULL,
    after_seconds INTEGER NOT NULL DEFAULT 10 CHECK (after_seconds BETWEEN 3 AND 300)
);
CREATE INDEX idx_station_emergency_playlist ON station_emergency(playlist_id);

-- ---------------------------------------------------------------
-- Schedule
-- ---------------------------------------------------------------
ALTER TABLE station_schedules
    -- 'queue': after everything already queued; 'next': after the current song;
    -- 'exact': at the start time, fading out the current song.
    ADD COLUMN start_mode TEXT NOT NULL DEFAULT 'queue' CHECK (start_mode IN ('queue', 'next', 'exact')),
    ADD COLUMN clock_id UUID REFERENCES station_clocks(id) ON DELETE SET NULL,
    -- 'any': whatever the date; 'skip': not on holidays; 'only': on holidays,
    -- and then before everything that is not 'only'. The date an occurrence
    -- begins on counts.
    ADD COLUMN holiday_rule TEXT NOT NULL DEFAULT 'any' CHECK (holiday_rule IN ('any', 'skip', 'only')),
    -- Dates on which an occurrence that would begin then is left out.
    ADD COLUMN excluded_dates DATE[] NOT NULL DEFAULT '{}';
ALTER TABLE station_schedule_events
    ADD COLUMN start_mode TEXT NOT NULL DEFAULT 'queue' CHECK (start_mode IN ('queue', 'next', 'exact')),
    ADD COLUMN clock_id UUID REFERENCES station_clocks(id) ON DELETE SET NULL,
    ADD COLUMN holiday_rule TEXT NOT NULL DEFAULT 'any' CHECK (holiday_rule IN ('any', 'skip', 'only')),
    ADD COLUMN excluded_dates DATE[] NOT NULL DEFAULT '{}',
    DROP CONSTRAINT station_schedule_events_source_type_check,
    ADD CONSTRAINT station_schedule_events_source_type_check
        CHECK (source_type IN ('playlist', 'station_library', 'global_library', 'weighted_playlists', 'clock'));

-- Slots with start_mode 'next' or 'exact' that already took over the queue,
-- so that each occurrence does so once, also across a restart.
CREATE TABLE station_slot_starts (
    station_id UUID NOT NULL REFERENCES stations(id) ON DELETE CASCADE,
    run_key TEXT NOT NULL,
    started_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    PRIMARY KEY (station_id, run_key)
);

-- Dates with a program of their own.
CREATE TABLE station_holidays (
    id UUID PRIMARY KEY DEFAULT uuid_generate_v4(),
    station_id UUID NOT NULL REFERENCES stations(id) ON DELETE CASCADE,
    name VARCHAR(255) NOT NULL,
    date DATE NOT NULL,
    -- On this day of every year. 29 February counts only in leap years.
    yearly BOOLEAN NOT NULL DEFAULT false,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
CREATE INDEX idx_station_holidays_station ON station_holidays(station_id, date);

-- ---------------------------------------------------------------
-- Live DJs
-- ---------------------------------------------------------------
-- No row means the defaults below.
CREATE TABLE station_live_settings (
    station_id UUID PRIMARY KEY REFERENCES stations(id) ON DELETE CASCADE,
    enabled BOOLEAN NOT NULL DEFAULT false,
    -- Signal kept in reserve against network hiccups.
    buffer_ms INTEGER NOT NULL DEFAULT 1000 CHECK (buffer_ms BETWEEN 200 AND 30000),
    -- Fades the current song out before the DJ is heard. The DJ's signal is
    -- held back for that long, so nothing said is lost.
    transition_before BOOLEAN NOT NULL DEFAULT true,
    transition_before_ms INTEGER NOT NULL DEFAULT 3000 CHECK (transition_before_ms BETWEEN 500 AND 30000),
    -- Fades the next song in once the DJ leaves.
    transition_after BOOLEAN NOT NULL DEFAULT true,
    transition_after_ms INTEGER NOT NULL DEFAULT 3000 CHECK (transition_after_ms BETWEEN 500 AND 30000),
    record BOOLEAN NOT NULL DEFAULT false,
    record_format TEXT NOT NULL DEFAULT 'mp3' CHECK (record_format IN ('mp3', 'aac', 'vorbis', 'opus', 'flac')),
    record_bitrate_kbps INTEGER NOT NULL DEFAULT 192 CHECK (record_bitrate_kbps BETWEEN 8 AND 512),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    -- Whether DJs may play jingles from their page while they are on air.
    dj_jingles BOOLEAN NOT NULL DEFAULT true
);

CREATE TABLE station_streamers (
    id UUID PRIMARY KEY DEFAULT uuid_generate_v4(),
    station_id UUID NOT NULL REFERENCES stations(id) ON DELETE CASCADE,
    username VARCHAR(100) NOT NULL,
    password_hash TEXT NOT NULL,
    display_name VARCHAR(255) NOT NULL DEFAULT '',
    comments TEXT NOT NULL DEFAULT '',
    is_active BOOLEAN NOT NULL DEFAULT true,
    -- Accept connections only within station_streamer_schedules.
    enforce_schedule BOOLEAN NOT NULL DEFAULT false,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    record_clean BOOLEAN NOT NULL DEFAULT true,
    tracklist BOOLEAN NOT NULL DEFAULT false,
    UNIQUE (station_id, username)
);

CREATE TABLE station_streamer_schedules (
    id UUID PRIMARY KEY DEFAULT uuid_generate_v4(),
    streamer_id UUID NOT NULL REFERENCES station_streamers(id) ON DELETE CASCADE,
    -- 0 = Monday ... 6 = Sunday, as in station_schedules.
    day_of_week SMALLINT NOT NULL CHECK (day_of_week BETWEEN 0 AND 6),
    start_time TIME NOT NULL,
    -- Not after start_time: ends on the next day.
    end_time TIME NOT NULL
);
CREATE INDEX idx_streamer_schedules_streamer ON station_streamer_schedules(streamer_id);

-- Signed-in browsers on the DJ page. Every token belongs to one and stops
-- working with it.
CREATE TABLE station_streamer_sessions (
    id UUID PRIMARY KEY DEFAULT uuid_generate_v4(),
    streamer_id UUID NOT NULL REFERENCES station_streamers(id) ON DELETE CASCADE,
    expires_at TIMESTAMPTZ NOT NULL
);
CREATE INDEX idx_streamer_sessions_streamer ON station_streamer_sessions(streamer_id);
CREATE INDEX idx_streamer_sessions_expires ON station_streamer_sessions(expires_at);

-- ---------------------------------------------------------------
-- Shows: connections of DJs, recorded or not, and runs of recorded playlists
-- ---------------------------------------------------------------
CREATE TABLE live_broadcasts (
    id UUID PRIMARY KEY DEFAULT uuid_generate_v4(),
    station_id UUID NOT NULL REFERENCES stations(id) ON DELETE CASCADE,
    streamer_id UUID REFERENCES station_streamers(id) ON DELETE SET NULL,
    streamer_name VARCHAR(255) NOT NULL,
    started_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    ended_at TIMESTAMPTZ,
    -- Relative to RECORDINGS_DIR; NULL when not recorded or already deleted.
    recording_path TEXT,
    recording_format TEXT,
    recording_bytes BIGINT NOT NULL DEFAULT 0,
    recording_error TEXT,
    kind TEXT NOT NULL DEFAULT 'live' CHECK (kind IN ('live', 'playlist')),
    playlist_id UUID REFERENCES playlists(id) ON DELETE SET NULL,
    -- Without jingles, speech and ads.
    recording_clean BOOLEAN NOT NULL DEFAULT true,
    -- Length of the file; NULL while it is running or unknown.
    recording_ms BIGINT,
    tracklist BOOLEAN NOT NULL DEFAULT false
);
COMMENT ON COLUMN live_broadcasts.streamer_name IS 'The name of the playlist for kind playlist';
CREATE INDEX idx_live_broadcasts_station ON live_broadcasts(station_id, started_at DESC);
CREATE INDEX idx_live_broadcasts_streamer ON live_broadcasts(streamer_id);
CREATE INDEX idx_live_broadcasts_playlist ON live_broadcasts(playlist_id) WHERE playlist_id IS NOT NULL;

-- What was played in them.
CREATE TABLE broadcast_tracks (
    id BIGSERIAL PRIMARY KEY,
    broadcast_id UUID NOT NULL REFERENCES live_broadcasts(id) ON DELETE CASCADE,
    -- No foreign key: it still tells two airings of a deleted song apart from
    -- other songs.
    song_id UUID,
    -- Copied when it aired, because song and file may be gone later.
    title TEXT NOT NULL,
    artist TEXT NOT NULL DEFAULT '',
    artists TEXT[] NOT NULL DEFAULT '{}',
    album TEXT NOT NULL DEFAULT '',
    -- Of the song; NULL when unknown.
    duration_ms BIGINT,
    started_at TIMESTAMPTZ NOT NULL,
    -- NULL while on air.
    ended_at TIMESTAMPTZ,
    -- Place in the recording; NULL without one.
    offset_ms BIGINT,
    end_offset_ms BIGINT
);
CREATE INDEX idx_broadcast_tracks_broadcast ON broadcast_tracks(broadcast_id, started_at);
CREATE INDEX idx_broadcast_tracks_started ON broadcast_tracks(started_at);
CREATE INDEX idx_broadcast_tracks_song ON broadcast_tracks(song_id);

-- ---------------------------------------------------------------
-- Continuous recording of everything a station broadcasts
-- ---------------------------------------------------------------
-- Off unless a row says otherwise; no row means the defaults below.
CREATE TABLE station_program_recording_settings (
    station_id UUID PRIMARY KEY REFERENCES stations(id) ON DELETE CASCADE,
    enabled BOOLEAN NOT NULL DEFAULT false,
    format TEXT NOT NULL DEFAULT 'mp3' CHECK (format IN ('mp3', 'aac', 'vorbis', 'opus', 'flac')),
    -- Ignored by lossless formats.
    bitrate_kbps INTEGER NOT NULL DEFAULT 128 CHECK (bitrate_kbps BETWEEN 8 AND 512),
    -- A new file starts at full multiples of this on the clock.
    segment_minutes INTEGER NOT NULL DEFAULT 60 CHECK (segment_minutes IN (15, 30, 60, 120, 180)),
    -- 0 = no limit, for both.
    keep_days INTEGER NOT NULL DEFAULT 7 CHECK (keep_days BETWEEN 0 AND 36500),
    max_gb INTEGER NOT NULL DEFAULT 10 CHECK (max_gb BETWEEN 0 AND 1000000),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

-- One row per existing file.
CREATE TABLE station_program_recordings (
    id UUID PRIMARY KEY DEFAULT uuid_generate_v4(),
    station_id UUID NOT NULL REFERENCES stations(id) ON DELETE CASCADE,
    -- Relative to RECORDINGS_DIR.
    path TEXT NOT NULL,
    format TEXT NOT NULL CHECK (format IN ('mp3', 'aac', 'vorbis', 'opus', 'flac')),
    started_at TIMESTAMPTZ NOT NULL,
    -- NULL while it is being written.
    ended_at TIMESTAMPTZ,
    bytes BIGINT NOT NULL DEFAULT 0,
    -- Audio that is missing because the disk could not keep up.
    missing_ms BIGINT NOT NULL DEFAULT 0,
    error TEXT
);
CREATE INDEX idx_program_recordings_station ON station_program_recordings(station_id, started_at DESC);

-- ---------------------------------------------------------------
-- Statistics
-- ---------------------------------------------------------------
-- What was on air. Titles are copied, so history survives edits and deletions.
CREATE TABLE play_history (
    id BIGSERIAL PRIMARY KEY,
    station_id UUID NOT NULL REFERENCES stations(id) ON DELETE CASCADE,
    kind TEXT NOT NULL CHECK (kind IN ('song', 'tts', 'live', 'jingle', 'ad')),
    song_id UUID REFERENCES songs(id) ON DELETE SET NULL,
    broadcast_id UUID REFERENCES live_broadcasts(id) ON DELETE SET NULL,
    title TEXT NOT NULL,
    artist TEXT NOT NULL DEFAULT '',
    album TEXT NOT NULL DEFAULT '',
    playlist_name TEXT NOT NULL DEFAULT '',
    started_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    -- NULL while on air.
    ended_at TIMESTAMPTZ,
    listeners_start INTEGER NOT NULL DEFAULT 0,
    listeners_end INTEGER,
    artists TEXT[] NOT NULL DEFAULT '{}'
);
CREATE INDEX idx_play_history_station_time ON play_history(station_id, started_at DESC);
CREATE INDEX idx_play_history_song ON play_history(song_id);
CREATE INDEX idx_play_history_started ON play_history(started_at);
CREATE INDEX idx_play_history_open ON play_history(station_id) WHERE ended_at IS NULL;

CREATE TABLE listener_sessions (
    id BIGSERIAL PRIMARY KEY,
    station_id UUID NOT NULL REFERENCES stations(id) ON DELETE CASCADE,
    mount_id UUID REFERENCES station_mounts(id) ON DELETE SET NULL,
    -- Identifies a listener without storing the address: a keyed hash of the
    -- IP address and the player.
    listener_hash TEXT NOT NULL,
    user_agent TEXT NOT NULL DEFAULT '',
    connected_at TIMESTAMPTZ NOT NULL,
    -- NULL while connected.
    disconnected_at TIMESTAMPTZ
);
CREATE INDEX idx_listener_sessions_station_time ON listener_sessions(station_id, connected_at);
CREATE INDEX idx_listener_sessions_station_end ON listener_sessions(station_id, disconnected_at);
CREATE INDEX idx_listener_sessions_end ON listener_sessions(disconnected_at);

ALTER TABLE listener_stats ADD COLUMN unique_listeners INTEGER;
