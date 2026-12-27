-- ---------------------------------------------------------------
-- Ducking switch, and speech and jingles over two songs
-- ---------------------------------------------------------------
-- 'bridge' lays a block over the end of one item and the beginning of the
-- next: at the boundary behind ('after') or in front of ('before') its anchor.
-- It starts `lead_in_ms` before the first one ends, and the next one starts
-- `lead_out_ms` before the block ends. `duck` false leaves the program at its
-- volume under an overlay or a bridge, whatever `duck_db` says.
ALTER TABLE station_tts_rules
    DROP CONSTRAINT station_tts_rules_mode_check,
    ADD CONSTRAINT station_tts_rules_mode_check CHECK (mode IN ('insert', 'overlay', 'bridge')),
    ADD COLUMN duck BOOLEAN NOT NULL DEFAULT true,
    ADD COLUMN lead_in_ms INTEGER NOT NULL DEFAULT 5000 CHECK (lead_in_ms BETWEEN 0 AND 60000),
    ADD COLUMN lead_out_ms INTEGER NOT NULL DEFAULT 10000 CHECK (lead_out_ms BETWEEN 0 AND 60000);
ALTER TABLE station_jingle_rules
    DROP CONSTRAINT station_jingle_rules_mode_check,
    ADD CONSTRAINT station_jingle_rules_mode_check CHECK (mode IN ('insert', 'overlay', 'bridge')),
    ADD COLUMN duck BOOLEAN NOT NULL DEFAULT true,
    ADD COLUMN lead_in_ms INTEGER NOT NULL DEFAULT 5000 CHECK (lead_in_ms BETWEEN 0 AND 60000),
    ADD COLUMN lead_out_ms INTEGER NOT NULL DEFAULT 10000 CHECK (lead_out_ms BETWEEN 0 AND 60000);
ALTER TABLE tts_blocks
    DROP CONSTRAINT tts_blocks_mode_check,
    ADD CONSTRAINT tts_blocks_mode_check CHECK (mode IN ('insert', 'overlay', 'bridge')),
    ADD COLUMN duck BOOLEAN NOT NULL DEFAULT true,
    ADD COLUMN lead_in_ms INTEGER NOT NULL DEFAULT 5000 CHECK (lead_in_ms BETWEEN 0 AND 60000),
    ADD COLUMN lead_out_ms INTEGER NOT NULL DEFAULT 10000 CHECK (lead_out_ms BETWEEN 0 AND 60000);
ALTER TABLE jingle_blocks
    DROP CONSTRAINT jingle_blocks_mode_check,
    ADD CONSTRAINT jingle_blocks_mode_check CHECK (mode IN ('insert', 'overlay', 'bridge')),
    ADD COLUMN duck BOOLEAN NOT NULL DEFAULT true,
    ADD COLUMN lead_in_ms INTEGER NOT NULL DEFAULT 5000 CHECK (lead_in_ms BETWEEN 0 AND 60000),
    ADD COLUMN lead_out_ms INTEGER NOT NULL DEFAULT 10000 CHECK (lead_out_ms BETWEEN 0 AND 60000);
