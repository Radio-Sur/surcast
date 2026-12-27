-- ---------------------------------------------------------------
-- Advertising: campaigns, the breaks they air in and proof of play
-- ---------------------------------------------------------------
CREATE TABLE station_campaigns (
    id UUID PRIMARY KEY DEFAULT uuid_generate_v4(),
    station_id UUID NOT NULL REFERENCES stations(id) ON DELETE CASCADE,
    name VARCHAR(255) NOT NULL,
    advertiser VARCHAR(255) NOT NULL,
    enabled BOOLEAN NOT NULL DEFAULT true,
    -- Both days included.
    starts_on DATE NOT NULL,
    ends_on DATE NOT NULL,
    plays_per_day INTEGER NOT NULL CHECK (plays_per_day BETWEEN 1 AND 1000),
    -- 0 = Monday; empty = every day.
    days SMALLINT[] NOT NULL DEFAULT '{}',
    window_start TIME,
    window_end TIME,
    -- NULL = as many as the days give.
    total_plays INTEGER CHECK (total_plays >= 1),
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    CHECK (starts_on <= ends_on),
    CHECK ((window_start IS NULL) = (window_end IS NULL))
);
CREATE INDEX idx_station_campaigns_station ON station_campaigns(station_id);

-- The spots of a campaign are the jingles of a set of its own, which shows
-- nowhere among the jingles. Its name is that of the campaign, so it does not
-- have to be unique.
ALTER TABLE station_jingle_sets ADD COLUMN campaign_id UUID UNIQUE REFERENCES station_campaigns(id) ON DELETE CASCADE;
ALTER TABLE station_jingle_sets DROP CONSTRAINT station_jingle_sets_station_id_name_key;
CREATE UNIQUE INDEX station_jingle_sets_station_id_name_key ON station_jingle_sets(station_id, name) WHERE campaign_id IS NULL;
-- How often a spot is chosen compared with the others of its campaign.
ALTER TABLE station_jingles ADD COLUMN weight INTEGER NOT NULL DEFAULT 1 CHECK (weight BETWEEN 1 AND 100);

CREATE TABLE station_ad_breaks (
    id UUID PRIMARY KEY DEFAULT uuid_generate_v4(),
    station_id UUID NOT NULL REFERENCES stations(id) ON DELETE CASCADE,
    name VARCHAR(255) NOT NULL DEFAULT '',
    enabled BOOLEAN NOT NULL DEFAULT true,
    -- Either fixed times or an interval.
    times TIME[] NOT NULL DEFAULT '{}',
    every_minutes INTEGER CHECK (every_minutes BETWEEN 1 AND 1440),
    days SMALLINT[] NOT NULL DEFAULT '{}',
    -- With the opening and the closing.
    max_seconds INTEGER NOT NULL CHECK (max_seconds BETWEEN 5 AND 3600),
    opening_set_id UUID REFERENCES station_jingle_sets(id) ON DELETE SET NULL,
    closing_set_id UUID REFERENCES station_jingle_sets(id) ON DELETE SET NULL,
    last_fired_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    CHECK ((every_minutes IS NULL) = (cardinality(times) > 0))
);
CREATE INDEX idx_station_ad_breaks_station ON station_ad_breaks(station_id);

-- Set on every row of a break in the queue, its opening and closing included.
ALTER TABLE jingle_blocks
    ADD COLUMN ad_break_id UUID REFERENCES station_ad_breaks(id) ON DELETE SET NULL,
    -- One occurrence of a break. Its rows stay together, in this order.
    ADD COLUMN ad_group UUID,
    ADD COLUMN ad_order SMALLINT NOT NULL DEFAULT 0,
    -- When the row was expected on air. Much later it is not played any more.
    ADD COLUMN ad_airs_at TIMESTAMPTZ;

-- Proof of play. Campaigns and spots are no foreign keys, and their names are
-- copied: this outlives both.
CREATE TABLE ad_plays (
    id BIGSERIAL PRIMARY KEY,
    station_id UUID NOT NULL REFERENCES stations(id) ON DELETE CASCADE,
    campaign_id UUID NOT NULL,
    spot_id UUID NOT NULL,
    queue_item_id UUID NOT NULL,
    campaign_name TEXT NOT NULL,
    advertiser TEXT NOT NULL,
    spot_name TEXT NOT NULL,
    duration_ms INTEGER NOT NULL,
    started_at TIMESTAMPTZ NOT NULL,
    -- NULL while on air.
    ended_at TIMESTAMPTZ,
    seconds_heard DOUBLE PRECISION NOT NULL DEFAULT 0,
    -- Only these count.
    completed BOOLEAN NOT NULL DEFAULT false,
    listeners INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX idx_ad_plays_station_time ON ad_plays(station_id, started_at);
CREATE INDEX idx_ad_plays_campaign_time ON ad_plays(campaign_id, started_at);
CREATE INDEX idx_ad_plays_item ON ad_plays(queue_item_id);
CREATE INDEX idx_ad_plays_open ON ad_plays(station_id) WHERE ended_at IS NULL;

-- What was planned on past days, kept when a campaign is changed or deleted.
-- Days that are missing here follow from the campaign as it is.
CREATE TABLE ad_campaign_days (
    campaign_id UUID NOT NULL,
    day DATE NOT NULL,
    station_id UUID NOT NULL REFERENCES stations(id) ON DELETE CASCADE,
    campaign_name TEXT NOT NULL,
    advertiser TEXT NOT NULL,
    planned INTEGER NOT NULL,
    PRIMARY KEY (campaign_id, day)
);
CREATE INDEX idx_ad_campaign_days_station ON ad_campaign_days(station_id, day);

ALTER TABLE play_history DROP CONSTRAINT play_history_kind_check;
ALTER TABLE play_history ADD CONSTRAINT play_history_kind_check CHECK (kind IN ('song', 'tts', 'live', 'jingle', 'ad'));
