-- Sound processing with master_me, which is a part of Surcast. A station uses
-- it or Stereo Tool, never both.
CREATE TABLE station_master_me (
    station_id UUID PRIMARY KEY REFERENCES stations(id) ON DELETE CASCADE,
    enabled BOOLEAN NOT NULL DEFAULT false,
    preset TEXT NOT NULL DEFAULT 'music_general',
    -- What differs from the preset: numbers by the name of the parameter.
    settings JSONB NOT NULL DEFAULT '{}',
    -- 'unmeasured': only DJs and songs whose loudness is not known. The gain of
    -- "Even loudness" takes care of the others, so without it this is 'all'.
    scope TEXT NOT NULL DEFAULT 'unmeasured' CHECK (scope IN ('all', 'unmeasured'))
);
