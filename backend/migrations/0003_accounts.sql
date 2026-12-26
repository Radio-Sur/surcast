-- ---------------------------------------------------------------
-- Accounts
-- ---------------------------------------------------------------
-- 'admin' may do everything, 'user' gets its permissions from roles, 'demo'
-- works in a sandbox.
ALTER TABLE users DROP CONSTRAINT users_role_check;
ALTER TABLE users ADD CONSTRAINT users_role_check CHECK (role IN ('admin', 'user', 'demo'));
ALTER TABLE users ADD COLUMN display_name VARCHAR(255) NOT NULL DEFAULT '';
ALTER TABLE users ADD COLUMN is_active BOOLEAN NOT NULL DEFAULT true;
ALTER TABLE users ADD COLUMN last_login_at TIMESTAMPTZ;
-- Part of every token. Raising it signs the account out everywhere.
ALTER TABLE users ADD COLUMN token_version INTEGER NOT NULL DEFAULT 0;

-- ---------------------------------------------------------------
-- Roles
-- ---------------------------------------------------------------
-- Permission names are defined in src/auth/permissions.rs.
CREATE TABLE roles (
    id UUID PRIMARY KEY DEFAULT uuid_generate_v4(),
    name VARCHAR(255) NOT NULL UNIQUE,
    description TEXT NOT NULL DEFAULT '',
    permissions TEXT[] NOT NULL DEFAULT '{}',
    -- Hold on every station, including ones created later.
    all_stations_permissions TEXT[] NOT NULL DEFAULT '{}',
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE TABLE role_stations (
    role_id UUID NOT NULL REFERENCES roles(id) ON DELETE CASCADE,
    station_id UUID NOT NULL REFERENCES stations(id) ON DELETE CASCADE,
    permissions TEXT[] NOT NULL DEFAULT '{}',
    PRIMARY KEY (role_id, station_id)
);
CREATE INDEX idx_role_stations_station ON role_stations(station_id);

CREATE TABLE user_roles (
    user_id UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    role_id UUID NOT NULL REFERENCES roles(id) ON DELETE CASCADE,
    PRIMARY KEY (user_id, role_id)
);
CREATE INDEX idx_user_roles_role ON user_roles(role_id);
