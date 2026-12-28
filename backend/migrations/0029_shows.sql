-- Shows: broadcasts of DJs and runs of recorded playlists, with what was
-- played in them.

ALTER TABLE live_broadcasts
    ADD COLUMN kind TEXT NOT NULL DEFAULT 'live' CHECK (kind IN ('live', 'playlist')),
    ADD COLUMN playlist_id UUID REFERENCES playlists(id) ON DELETE SET NULL,
    -- Without jingles, speech and ads. So were all recordings of DJs before.
    ADD COLUMN recording_clean BOOLEAN NOT NULL DEFAULT true,
    -- Length of the file; NULL while it is running or unknown.
    ADD COLUMN recording_ms BIGINT,
    ADD COLUMN tracklist BOOLEAN NOT NULL DEFAULT false;
COMMENT ON COLUMN live_broadcasts.streamer_name IS 'The name of the playlist for kind playlist';
CREATE INDEX idx_live_broadcasts_playlist ON live_broadcasts(playlist_id) WHERE playlist_id IS NOT NULL;

ALTER TABLE playlists
    ADD COLUMN record BOOLEAN NOT NULL DEFAULT false,
    ADD COLUMN record_clean BOOLEAN NOT NULL DEFAULT false,
    ADD COLUMN record_format TEXT NOT NULL DEFAULT 'mp3' CHECK (record_format IN ('mp3', 'aac', 'vorbis', 'opus', 'flac')),
    ADD COLUMN record_bitrate_kbps INTEGER NOT NULL DEFAULT 192 CHECK (record_bitrate_kbps BETWEEN 8 AND 512),
    ADD COLUMN tracklist BOOLEAN NOT NULL DEFAULT false;

ALTER TABLE station_streamers
    ADD COLUMN record_clean BOOLEAN NOT NULL DEFAULT true,
    ADD COLUMN tracklist BOOLEAN NOT NULL DEFAULT false;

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
