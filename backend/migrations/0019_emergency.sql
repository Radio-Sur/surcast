-- What listeners hear when a started station delivers no program for
-- `after_seconds`: songs of this playlist, until the queue plays again.
CREATE TABLE station_emergency (
    station_id UUID PRIMARY KEY REFERENCES stations(id) ON DELETE CASCADE,
    enabled BOOLEAN NOT NULL DEFAULT false,
    playlist_id UUID REFERENCES playlists(id) ON DELETE SET NULL,
    after_seconds INTEGER NOT NULL DEFAULT 10 CHECK (after_seconds BETWEEN 3 AND 300)
);
CREATE INDEX idx_station_emergency_playlist ON station_emergency(playlist_id);
