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
-- Selection
-- ---------------------------------------------------------------
-- 'shuffle' plays a source in full before a song is repeated; 'oldest'
-- prefers what has not been on air for longest.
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

-- Set on rows queued automatically (AutoDJ, schedule slots), NULL for rows
-- queued by hand: the slot they belong to, and how to take the choice back
-- when the row is dropped before it plays.
ALTER TABLE station_queue ADD COLUMN auto_pick JSONB;

ALTER TABLE station_auto_fill DROP CONSTRAINT station_auto_fill_mode_check;
ALTER TABLE station_auto_fill ADD CONSTRAINT station_auto_fill_mode_check
    CHECK (mode IN ('random', 'shuffle', 'oldest', 'sequential', 'reverse'));
-- No repeat within this many minutes. 0 = off. They apply to everything
-- chosen automatically, in schedule slots too.
ALTER TABLE station_auto_fill ADD COLUMN song_separation_minutes INTEGER NOT NULL DEFAULT 0 CHECK (song_separation_minutes BETWEEN 0 AND 10080);
ALTER TABLE station_auto_fill ADD COLUMN artist_separation_minutes INTEGER NOT NULL DEFAULT 0 CHECK (artist_separation_minutes BETWEEN 0 AND 10080);
ALTER TABLE station_auto_fill ADD COLUMN album_separation_minutes INTEGER NOT NULL DEFAULT 0 CHECK (album_separation_minutes BETWEEN 0 AND 10080);
ALTER TABLE station_auto_fill ADD COLUMN clock_id UUID REFERENCES station_clocks(id) ON DELETE SET NULL;

-- ---------------------------------------------------------------
-- Schedule
-- ---------------------------------------------------------------
-- 'queue': after everything already queued; 'next': after the current song;
-- 'exact': at the start time, fading out the current song.
ALTER TABLE station_schedules ADD COLUMN start_mode TEXT NOT NULL DEFAULT 'queue' CHECK (start_mode IN ('queue', 'next', 'exact'));
ALTER TABLE station_schedules ADD COLUMN clock_id UUID REFERENCES station_clocks(id) ON DELETE SET NULL;
ALTER TABLE station_schedule_events ADD COLUMN start_mode TEXT NOT NULL DEFAULT 'queue' CHECK (start_mode IN ('queue', 'next', 'exact'));
ALTER TABLE station_schedule_events ADD COLUMN clock_id UUID REFERENCES station_clocks(id) ON DELETE SET NULL;
ALTER TABLE station_schedule_events DROP CONSTRAINT station_schedule_events_source_type_check;
ALTER TABLE station_schedule_events ADD CONSTRAINT station_schedule_events_source_type_check
    CHECK (source_type IN ('playlist', 'station_library', 'global_library', 'weighted_playlists', 'clock'));

-- Slots with start_mode 'next' or 'exact' that already took over the queue,
-- so that each occurrence does so once, also across a restart.
CREATE TABLE station_slot_starts (
    station_id UUID NOT NULL REFERENCES stations(id) ON DELETE CASCADE,
    run_key TEXT NOT NULL,
    started_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    PRIMARY KEY (station_id, run_key)
);
