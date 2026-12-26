CREATE TABLE backup_settings (
    id SMALLINT PRIMARY KEY DEFAULT 1 CHECK (id = 1),
    enabled BOOLEAN NOT NULL DEFAULT false,
    -- 0 = Monday ... 6 = Sunday; empty = every day.
    days SMALLINT[] NOT NULL DEFAULT '{}',
    time TIME NOT NULL DEFAULT '04:00',
    -- How many scheduled backups to keep. 0 keeps all.
    keep_count INTEGER NOT NULL DEFAULT 7 CHECK (keep_count >= 0),
    -- The database, jingles and presets are always included.
    include_music BOOLEAN NOT NULL DEFAULT false,
    include_recordings BOOLEAN NOT NULL DEFAULT false,
    -- When the days, the time or `enabled` last changed. Earlier times are not
    -- made up for.
    schedule_changed_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
INSERT INTO backup_settings (id) VALUES (1);

-- What happened. The files in BACKUP_DIR are the truth about what exists.
CREATE TABLE backup_runs (
    id UUID PRIMARY KEY DEFAULT uuid_generate_v4(),
    trigger TEXT NOT NULL CHECK (trigger IN ('manual', 'schedule', 'restore')),
    state TEXT NOT NULL DEFAULT 'running' CHECK (state IN ('running', 'completed', 'failed')),
    -- NULL once the file was deleted.
    file_name TEXT,
    bytes BIGINT NOT NULL DEFAULT 0,
    error TEXT,
    -- Stable name of the error, for translations.
    error_code TEXT,
    started_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    finished_at TIMESTAMPTZ
);
CREATE INDEX idx_backup_runs_started ON backup_runs(started_at DESC);
