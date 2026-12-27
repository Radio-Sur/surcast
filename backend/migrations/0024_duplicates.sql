-- MD5 of the audio packets without the tags around them, so that copies with
-- other tags are recognised. NULL until the song was examined, '' when there is
-- no audio in its file.
ALTER TABLE songs ADD COLUMN content_hash TEXT;
CREATE INDEX idx_songs_unexamined ON songs(id) WHERE content_hash IS NULL;

-- Songs somebody looked at and found to be different. Those of one dismissal
-- are never shown as duplicates of each other again.
CREATE TABLE duplicate_dismissals (
    dismissal_id UUID NOT NULL,
    song_id UUID NOT NULL REFERENCES songs(id) ON DELETE CASCADE,
    PRIMARY KEY (dismissal_id, song_id)
);
CREATE INDEX idx_duplicate_dismissals_song ON duplicate_dismissals(song_id);
