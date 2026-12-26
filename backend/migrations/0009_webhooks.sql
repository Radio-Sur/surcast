CREATE TABLE webhooks (
    id UUID PRIMARY KEY DEFAULT uuid_generate_v4(),
    -- NULL: events of every station and of the server itself.
    station_id UUID REFERENCES stations(id) ON DELETE CASCADE,
    name VARCHAR(255) NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('generic', 'discord', 'slack', 'telegram', 'tunein')),
    enabled BOOLEAN NOT NULL DEFAULT true,
    -- Event types, see src/events/mod.rs.
    events TEXT[] NOT NULL DEFAULT '{}',
    -- Depends on the kind; holds secrets.
    config JSONB NOT NULL DEFAULT '{}',
    -- Handlebars template of chat messages. Empty: the built-in text.
    message TEXT NOT NULL DEFAULT '',
    -- Addresses inside the server's own network are refused unless an
    -- administrator saved the webhook last.
    allow_private_targets BOOLEAN NOT NULL DEFAULT false,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
CREATE INDEX idx_webhooks_station ON webhooks(station_id);

CREATE TABLE webhook_deliveries (
    id BIGSERIAL PRIMARY KEY,
    webhook_id UUID NOT NULL REFERENCES webhooks(id) ON DELETE CASCADE,
    event_id UUID NOT NULL,
    event_type TEXT NOT NULL,
    payload JSONB NOT NULL,
    state TEXT NOT NULL DEFAULT 'pending' CHECK (state IN ('pending', 'delivered', 'failed')),
    attempts INTEGER NOT NULL DEFAULT 0,
    next_attempt_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    response_status INTEGER,
    error TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    finished_at TIMESTAMPTZ
);
CREATE INDEX idx_webhook_deliveries_webhook ON webhook_deliveries(webhook_id, id DESC);
CREATE INDEX idx_webhook_deliveries_due ON webhook_deliveries(next_attempt_at) WHERE state = 'pending';
