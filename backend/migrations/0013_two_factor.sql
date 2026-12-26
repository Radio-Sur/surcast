-- One-time codes from an authenticator app (RFC 6238).
CREATE TABLE user_two_factor (
    user_id UUID PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
    -- Base32, as shown in the QR code.
    secret TEXT NOT NULL,
    -- NULL until the first code was entered; not asked for before.
    confirmed_at TIMESTAMPTZ,
    -- Time step of the last accepted code, so that none works twice.
    last_used_step BIGINT NOT NULL DEFAULT 0,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

-- Each works once, when the app is out of reach.
CREATE TABLE user_recovery_codes (
    user_id UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    code_hash TEXT NOT NULL,
    PRIMARY KEY (user_id, code_hash)
);
