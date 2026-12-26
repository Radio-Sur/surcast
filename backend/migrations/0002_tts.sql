-- ---------------------------------------------------------------
-- Playlist modes
-- ---------------------------------------------------------------
-- 'chart' forces playback in playlist order, whatever AutoDJ mode picks it.
ALTER TABLE playlists ADD COLUMN mode TEXT NOT NULL DEFAULT 'standard' CHECK (mode IN ('standard', 'chart'));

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
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

-- ---------------------------------------------------------------
-- Automatic insertion rules (per station)
-- ---------------------------------------------------------------
CREATE TABLE station_tts_rules (
    id UUID PRIMARY KEY DEFAULT uuid_generate_v4(),
    station_id UUID NOT NULL REFERENCES stations(id) ON DELETE CASCADE,
    template_id UUID NOT NULL REFERENCES tts_templates(id) ON DELETE RESTRICT,
    name VARCHAR(255) NOT NULL DEFAULT '',
    enabled BOOLEAN NOT NULL DEFAULT true,
    trigger TEXT NOT NULL CHECK (trigger IN ('song', 'playlist_start', 'playlist_end', 'schedule')),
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
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
CREATE INDEX idx_station_tts_rules_station ON station_tts_rules(station_id);
CREATE INDEX idx_station_tts_rules_template ON station_tts_rules(template_id);

-- ---------------------------------------------------------------
-- Synthesized audio, addressed by content
-- ---------------------------------------------------------------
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
    played_at TIMESTAMPTZ
);

-- ---------------------------------------------------------------
-- Queue: a row is a song (song_id) or a TTS block (tts_blocks row)
-- ---------------------------------------------------------------
ALTER TABLE station_queue ALTER COLUMN song_id DROP NOT NULL;
-- First / last song of one playlist run (a queued playlist, a chart pass, a
-- schedule slot). 'playlist_start' and 'playlist_end' rules anchor to them.
ALTER TABLE station_queue ADD COLUMN playlist_first BOOLEAN NOT NULL DEFAULT false;
ALTER TABLE station_queue ADD COLUMN playlist_last BOOLEAN NOT NULL DEFAULT false;
-- Rules already evaluated against this song row, so a block the user removed
-- is not inserted again.
ALTER TABLE station_queue ADD COLUMN tts_rule_ids UUID[] NOT NULL DEFAULT '{}';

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
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
CREATE INDEX idx_tts_blocks_template ON tts_blocks(template_id);
CREATE INDEX idx_tts_blocks_rule ON tts_blocks(rule_id);
CREATE INDEX idx_tts_blocks_clip ON tts_blocks(clip_id);
