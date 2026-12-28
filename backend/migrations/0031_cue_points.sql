-- ---------------------------------------------------------------
-- Cue points are chosen in another way
-- ---------------------------------------------------------------
-- Songs are analyzed again, those in a queue first. Their loudness is kept
-- until then.
UPDATE songs SET analyzed_at = NULL;
