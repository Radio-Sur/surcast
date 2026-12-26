-- Stereo Tool is proprietary and not part of Surcast: an administrator uploads
-- the command line version. File and presets live in STEREO_TOOL_DIR.
CREATE TABLE stereo_tool_settings (
    id SMALLINT PRIMARY KEY DEFAULT 1 CHECK (id = 1),
    license_key TEXT NOT NULL DEFAULT '',
    -- What the program said against the licence key when it was checked.
    key_rejected BOOLEAN NOT NULL DEFAULT false,
    -- As the program reports it; empty while it is not installed.
    version TEXT NOT NULL DEFAULT '',
    installed_at TIMESTAMPTZ
);
INSERT INTO stereo_tool_settings (id) VALUES (1);

CREATE TABLE station_stereo_tool (
    station_id UUID PRIMARY KEY REFERENCES stations(id) ON DELETE CASCADE,
    enabled BOOLEAN NOT NULL DEFAULT false,
    -- Name of the uploaded .sts file; empty: none.
    preset_name TEXT NOT NULL DEFAULT '',
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
