-- ---------------------------------------------------------------
-- Jingles: short clips outside the music library, grouped into sets
-- ---------------------------------------------------------------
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
    UNIQUE (station_id, name)
);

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
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
CREATE INDEX idx_station_jingles_set ON station_jingles(set_id, position);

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
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
CREATE INDEX idx_station_jingle_rules_station ON station_jingle_rules(station_id);
CREATE INDEX idx_station_jingle_rules_set ON station_jingle_rules(set_id);

-- A queue row without a song is a TTS block (tts_blocks row) or a jingle.
CREATE TABLE jingle_blocks (
    queue_item_id UUID PRIMARY KEY REFERENCES station_queue(id) ON DELETE CASCADE,
    jingle_id UUID NOT NULL REFERENCES station_jingles(id) ON DELETE CASCADE,
    -- NULL for jingles inserted by hand or by a clock.
    rule_id UUID REFERENCES station_jingle_rules(id) ON DELETE SET NULL,
    -- As in tts_blocks.
    anchor_item_id UUID,
    placement TEXT NOT NULL DEFAULT 'before' CHECK (placement IN ('before', 'after')),
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
CREATE INDEX idx_jingle_blocks_jingle ON jingle_blocks(jingle_id);
CREATE INDEX idx_jingle_blocks_rule ON jingle_blocks(rule_id);

-- ---------------------------------------------------------------
-- 'interval' rules for TTS as well
-- ---------------------------------------------------------------
ALTER TABLE station_tts_rules DROP CONSTRAINT station_tts_rules_trigger_check;
ALTER TABLE station_tts_rules ADD CONSTRAINT station_tts_rules_trigger_check
    CHECK (trigger IN ('song', 'playlist_start', 'playlist_end', 'schedule', 'interval'));
ALTER TABLE station_tts_rules ADD COLUMN every_minutes INTEGER NOT NULL DEFAULT 60 CHECK (every_minutes BETWEEN 1 AND 1440);

-- Holds the evaluated rules of both kinds.
ALTER TABLE station_queue RENAME COLUMN tts_rule_ids TO rule_ids;

ALTER TABLE play_history DROP CONSTRAINT play_history_kind_check;
ALTER TABLE play_history ADD CONSTRAINT play_history_kind_check CHECK (kind IN ('song', 'tts', 'live', 'jingle'));
