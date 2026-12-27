-- Continuous recording of everything a station broadcasts. Off unless a row
-- says otherwise; no row means the defaults below.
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
