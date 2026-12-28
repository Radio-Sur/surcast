-- ---------------------------------------------------------------
-- Artists as a list, beside the credit
-- ---------------------------------------------------------------
-- `artist` stays the credit as it is written. `artists` has everybody in it,
-- the main artist first. 'pending' songs are split in the background: their
-- list is empty until then. 'manual' lists are never changed by the server.
ALTER TABLE songs
    ADD COLUMN artists TEXT[] NOT NULL DEFAULT '{}',
    ADD COLUMN artists_source TEXT NOT NULL DEFAULT 'pending'
        CHECK (artists_source IN ('pending', 'text', 'tags', 'manual'));

ALTER TABLE play_history
    ADD COLUMN artists TEXT[] NOT NULL DEFAULT '{}';

-- Names with separators in them that are never split.
CREATE TABLE artist_names (
    name TEXT PRIMARY KEY
);

-- Names as they are compared. A function, because an index needs one.
CREATE FUNCTION artist_keys(names TEXT[]) RETURNS TEXT[]
    LANGUAGE sql IMMUTABLE PARALLEL SAFE
    AS $$ SELECT COALESCE(array_agg(lower(entry)), '{}') FROM unnest(names) AS entry $$;

CREATE INDEX idx_songs_artists ON songs USING gin (artist_keys(artists));
CREATE INDEX idx_songs_credit ON songs (lower(artist));
CREATE INDEX idx_songs_unsplit ON songs (id) WHERE artists_source = 'pending';
