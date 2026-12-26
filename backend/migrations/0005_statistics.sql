-- ---------------------------------------------------------------
-- Server-wide settings
-- ---------------------------------------------------------------
-- How long data is kept, in days. 0 keeps it forever.
CREATE TABLE system_settings (
    id SMALLINT PRIMARY KEY DEFAULT 1 CHECK (id = 1),
    play_history_days INTEGER NOT NULL DEFAULT 365 CHECK (play_history_days >= 0),
    listener_stats_days INTEGER NOT NULL DEFAULT 90 CHECK (listener_stats_days >= 0),
    recordings_days INTEGER NOT NULL DEFAULT 0 CHECK (recordings_days >= 0),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
INSERT INTO system_settings (id) VALUES (1);

-- ---------------------------------------------------------------
-- What was on air
-- ---------------------------------------------------------------
-- Titles are copied, so history survives edits and deletions.
CREATE TABLE play_history (
    id BIGSERIAL PRIMARY KEY,
    station_id UUID NOT NULL REFERENCES stations(id) ON DELETE CASCADE,
    kind TEXT NOT NULL CHECK (kind IN ('song', 'tts', 'live')),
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
    listeners_end INTEGER
);
CREATE INDEX idx_play_history_station_time ON play_history(station_id, started_at DESC);
CREATE INDEX idx_play_history_song ON play_history(song_id);
CREATE INDEX idx_play_history_started ON play_history(started_at);
CREATE INDEX idx_play_history_open ON play_history(station_id) WHERE ended_at IS NULL;

-- ---------------------------------------------------------------
-- Listener connections
-- ---------------------------------------------------------------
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
