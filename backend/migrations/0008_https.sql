CREATE TABLE web_settings (
    id SMALLINT PRIMARY KEY DEFAULT 1 CHECK (id = 1),
    -- Address visitors use, e.g. https://radio.example.com. Empty: unknown.
    public_url TEXT NOT NULL DEFAULT '',
    -- Advertise streams as <public_url>/listen/<mount> instead of Icecast's
    -- own address. Needs public_url.
    proxy_streams BOOLEAN NOT NULL DEFAULT true,
    https_enabled BOOLEAN NOT NULL DEFAULT false,
    certificate_source TEXT NOT NULL DEFAULT 'self_signed' CHECK (certificate_source IN ('self_signed', 'uploaded', 'files')),
    -- PEM. Each source keeps its own, so that switching between them loses
    -- nothing.
    self_signed_certificate TEXT,
    self_signed_key TEXT,
    uploaded_certificate TEXT,
    uploaded_key TEXT,
    -- 'files': read again whenever they change.
    certificate_path TEXT NOT NULL DEFAULT '',
    private_key_path TEXT NOT NULL DEFAULT '',
    redirect_to_https BOOLEAN NOT NULL DEFAULT false,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
INSERT INTO web_settings (id) VALUES (1);
