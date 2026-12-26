-- ---------------------------------------------------------------
-- Speech and jingles over the current audio
-- ---------------------------------------------------------------
-- 'insert' gives a block a turn of its own in the queue. 'overlay' mixes it
-- over the program: over the beginning ('before') or the end ('after') of its
-- anchor, `overlay_offset_ms` away from it, with the program turned down by
-- `duck_db`. With the target 'block' it lies over the inserted block next to
-- the anchor when there is one.
ALTER TABLE station_tts_rules
    ADD COLUMN mode TEXT NOT NULL DEFAULT 'insert' CHECK (mode IN ('insert', 'overlay')),
    ADD COLUMN overlay_offset_ms INTEGER NOT NULL DEFAULT 1000 CHECK (overlay_offset_ms BETWEEN 0 AND 60000),
    ADD COLUMN duck_db REAL NOT NULL DEFAULT -12 CHECK (duck_db BETWEEN -40 AND 0),
    ADD COLUMN overlay_target TEXT NOT NULL DEFAULT 'song' CHECK (overlay_target IN ('song', 'block'));
ALTER TABLE station_jingle_rules
    ADD COLUMN mode TEXT NOT NULL DEFAULT 'insert' CHECK (mode IN ('insert', 'overlay')),
    ADD COLUMN overlay_offset_ms INTEGER NOT NULL DEFAULT 1000 CHECK (overlay_offset_ms BETWEEN 0 AND 60000),
    ADD COLUMN duck_db REAL NOT NULL DEFAULT -12 CHECK (duck_db BETWEEN -40 AND 0),
    ADD COLUMN overlay_target TEXT NOT NULL DEFAULT 'song' CHECK (overlay_target IN ('song', 'block'));

-- `airs_at` is set for overlays that lie over whatever plays at that time.
-- They have no anchor.
ALTER TABLE tts_blocks
    ADD COLUMN mode TEXT NOT NULL DEFAULT 'insert' CHECK (mode IN ('insert', 'overlay')),
    ADD COLUMN overlay_offset_ms INTEGER NOT NULL DEFAULT 1000 CHECK (overlay_offset_ms BETWEEN 0 AND 60000),
    ADD COLUMN duck_db REAL NOT NULL DEFAULT -12 CHECK (duck_db BETWEEN -40 AND 0),
    ADD COLUMN overlay_target TEXT NOT NULL DEFAULT 'song' CHECK (overlay_target IN ('song', 'block')),
    ADD COLUMN airs_at TIMESTAMPTZ;
ALTER TABLE jingle_blocks
    ADD COLUMN mode TEXT NOT NULL DEFAULT 'insert' CHECK (mode IN ('insert', 'overlay')),
    ADD COLUMN overlay_offset_ms INTEGER NOT NULL DEFAULT 1000 CHECK (overlay_offset_ms BETWEEN 0 AND 60000),
    ADD COLUMN duck_db REAL NOT NULL DEFAULT -12 CHECK (duck_db BETWEEN -40 AND 0),
    ADD COLUMN overlay_target TEXT NOT NULL DEFAULT 'song' CHECK (overlay_target IN ('song', 'block')),
    ADD COLUMN airs_at TIMESTAMPTZ;
