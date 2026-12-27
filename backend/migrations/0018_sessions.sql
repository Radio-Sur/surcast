-- Signed-in browsers and programs. Every access and refresh token belongs to
-- one and stops working with it.
CREATE TABLE user_sessions (
    id UUID PRIMARY KEY,
    user_id UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    -- Written at most once a minute.
    last_used_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    -- Moves on with every refresh.
    expires_at TIMESTAMPTZ NOT NULL,
    user_agent TEXT,
    address TEXT,
    -- SHA-256 of the refresh token. The token itself is never stored.
    refresh_hash TEXT NOT NULL,
    -- The one before, which works for another minute after `refreshed_at`.
    previous_refresh_hash TEXT,
    refreshed_at TIMESTAMPTZ
);
CREATE INDEX idx_user_sessions_user ON user_sessions(user_id);
CREATE INDEX idx_user_sessions_expires ON user_sessions(expires_at);
