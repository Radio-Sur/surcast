-- Signed-in browsers on the DJ page. Every token belongs to one and stops
-- working with it.
CREATE TABLE station_streamer_sessions (
    id UUID PRIMARY KEY DEFAULT uuid_generate_v4(),
    streamer_id UUID NOT NULL REFERENCES station_streamers(id) ON DELETE CASCADE,
    expires_at TIMESTAMPTZ NOT NULL
);
CREATE INDEX idx_streamer_sessions_streamer ON station_streamer_sessions(streamer_id);
CREATE INDEX idx_streamer_sessions_expires ON station_streamer_sessions(expires_at);

-- Whether DJs may play jingles from their page while they are on air.
ALTER TABLE station_live_settings ADD COLUMN dj_jingles BOOLEAN NOT NULL DEFAULT true;
