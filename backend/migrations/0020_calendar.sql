-- ---------------------------------------------------------------
-- Holidays: dates with a program of their own
-- ---------------------------------------------------------------
CREATE TABLE station_holidays (
    id UUID PRIMARY KEY DEFAULT uuid_generate_v4(),
    station_id UUID NOT NULL REFERENCES stations(id) ON DELETE CASCADE,
    name VARCHAR(255) NOT NULL,
    date DATE NOT NULL,
    -- On this day of every year. 29 February counts only in leap years.
    yearly BOOLEAN NOT NULL DEFAULT false,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
CREATE INDEX idx_station_holidays_station ON station_holidays(station_id, date);

-- 'any': whatever the date; 'skip': not on holidays; 'only': on holidays, and
-- then before everything that is not 'only'. The date an occurrence begins on
-- counts.
ALTER TABLE station_schedules ADD COLUMN holiday_rule TEXT NOT NULL DEFAULT 'any' CHECK (holiday_rule IN ('any', 'skip', 'only'));
ALTER TABLE station_schedule_events ADD COLUMN holiday_rule TEXT NOT NULL DEFAULT 'any' CHECK (holiday_rule IN ('any', 'skip', 'only'));
ALTER TABLE station_tts_rules ADD COLUMN holiday_rule TEXT NOT NULL DEFAULT 'any' CHECK (holiday_rule IN ('any', 'skip', 'only'));
ALTER TABLE station_jingle_rules ADD COLUMN holiday_rule TEXT NOT NULL DEFAULT 'any' CHECK (holiday_rule IN ('any', 'skip', 'only'));

-- Dates on which an occurrence that would begin then is left out.
ALTER TABLE station_schedules ADD COLUMN excluded_dates DATE[] NOT NULL DEFAULT '{}';
ALTER TABLE station_schedule_events ADD COLUMN excluded_dates DATE[] NOT NULL DEFAULT '{}';

-- ---------------------------------------------------------------
-- Validity: the first and the last date something may air on, by the clock of
-- the server. NULL = no limit.
-- ---------------------------------------------------------------
ALTER TABLE songs ADD COLUMN valid_from DATE;
ALTER TABLE songs ADD COLUMN valid_until DATE;
ALTER TABLE station_jingles ADD COLUMN valid_from DATE;
ALTER TABLE station_jingles ADD COLUMN valid_until DATE;
ALTER TABLE station_tts_rules ADD COLUMN valid_from DATE;
ALTER TABLE station_tts_rules ADD COLUMN valid_until DATE;
ALTER TABLE station_jingle_rules ADD COLUMN valid_from DATE;
ALTER TABLE station_jingle_rules ADD COLUMN valid_until DATE;
