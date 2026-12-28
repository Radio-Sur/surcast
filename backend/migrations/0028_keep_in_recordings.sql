-- ---------------------------------------------------------------
-- Speech and jingles that stay in recordings without them
-- ---------------------------------------------------------------
-- Shows can be recorded without jingles and speech. What is marked stays in
-- anyway. The mark of a set counts for all of its jingles, however they are
-- played.
ALTER TABLE station_tts_rules
    ADD COLUMN keep_in_recordings BOOLEAN NOT NULL DEFAULT false;
ALTER TABLE station_jingle_rules
    ADD COLUMN keep_in_recordings BOOLEAN NOT NULL DEFAULT false;
ALTER TABLE tts_blocks
    ADD COLUMN keep_in_recordings BOOLEAN NOT NULL DEFAULT false;
ALTER TABLE jingle_blocks
    ADD COLUMN keep_in_recordings BOOLEAN NOT NULL DEFAULT false;
ALTER TABLE station_jingle_sets
    ADD COLUMN keep_in_recordings BOOLEAN NOT NULL DEFAULT false;
