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

-- Views of demo sandboxes select these columns. Sandboxes made by an older
-- version are rebuilt before their next use (see src/demo.rs).
ALTER TABLE stations DROP COLUMN stream_url CASCADE;
ALTER TABLE stations DROP COLUMN output_mount CASCADE;

ALTER TABLE icecast_settings ADD COLUMN max_listeners INTEGER NOT NULL DEFAULT 1000 CHECK (max_listeners BETWEEN 1 AND 100000);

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
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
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

-- One row per connection of a DJ, recorded or not.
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
    recording_error TEXT
);
CREATE INDEX idx_live_broadcasts_station ON live_broadcasts(station_id, started_at DESC);
CREATE INDEX idx_live_broadcasts_streamer ON live_broadcasts(streamer_id);
