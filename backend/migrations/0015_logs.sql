-- Who changed what in the panel or through the API.
CREATE TABLE audit_log (
    id BIGSERIAL PRIMARY KEY,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    -- Names are copied, so entries survive the account, station and object.
    user_id UUID REFERENCES users(id) ON DELETE SET NULL,
    -- Empty for a sign-in with a name that no account has.
    username TEXT NOT NULL,
    -- Set when an API token was used.
    token_name TEXT,
    token_prefix TEXT,
    address TEXT,
    method TEXT NOT NULL,
    -- Pattern in the router and the path as requested.
    route TEXT NOT NULL,
    path TEXT NOT NULL,
    station_id UUID REFERENCES stations(id) ON DELETE SET NULL,
    station_name TEXT,
    -- Name of what was changed within the station or the server.
    object TEXT,
    status SMALLINT NOT NULL,
    error_code TEXT
);
CREATE INDEX idx_audit_log_created ON audit_log(created_at DESC);
CREATE INDEX idx_audit_log_user ON audit_log(user_id, created_at DESC);
CREATE INDEX idx_audit_log_station ON audit_log(station_id, created_at DESC);

-- In days; 0 keeps them forever.
ALTER TABLE system_settings ADD COLUMN audit_log_days INTEGER NOT NULL DEFAULT 365 CHECK (audit_log_days >= 0);
ALTER TABLE system_settings ADD COLUMN log_days INTEGER NOT NULL DEFAULT 14 CHECK (log_days >= 0);
