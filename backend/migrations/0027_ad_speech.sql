-- ---------------------------------------------------------------
-- Speech at the beginning and the end of ad breaks
-- ---------------------------------------------------------------
-- In this order: opening jingle, opening speech, spots, closing speech,
-- closing jingle. A template that is deleted leaves the break without it.
ALTER TABLE station_ad_breaks
    ADD COLUMN opening_template_id UUID REFERENCES tts_templates(id) ON DELETE SET NULL,
    ADD COLUMN closing_template_id UUID REFERENCES tts_templates(id) ON DELETE SET NULL;

-- As in jingle_blocks. In both tables the rows of an opening have a negative
-- ad_order, the first spot has 0.
ALTER TABLE tts_blocks
    ADD COLUMN ad_break_id UUID REFERENCES station_ad_breaks(id) ON DELETE SET NULL,
    ADD COLUMN ad_group UUID,
    ADD COLUMN ad_order SMALLINT NOT NULL DEFAULT 0,
    ADD COLUMN ad_airs_at TIMESTAMPTZ;

-- Length of the speech made last from a template. Breaks are filled before
-- theirs is made, and clips are deleted soon after they played.
ALTER TABLE tts_templates ADD COLUMN last_clip_ms INTEGER;
