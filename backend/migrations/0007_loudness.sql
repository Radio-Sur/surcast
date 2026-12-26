-- Every item is brought to the same loudness (EBU R 128) before it is mixed.
ALTER TABLE stations ADD COLUMN loudness_enabled BOOLEAN NOT NULL DEFAULT true;
-- LUFS.
ALTER TABLE stations ADD COLUMN loudness_target REAL NOT NULL DEFAULT -16 CHECK (loudness_target BETWEEN -30 AND -8);

ALTER TABLE tts_clips ADD COLUMN loudness REAL;
ALTER TABLE tts_clips ADD COLUMN true_peak_db REAL;
