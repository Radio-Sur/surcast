use std::collections::BTreeSet;

use chrono::{DateTime, Local, NaiveDate, NaiveTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::blocks::models::{trim, MAX_NAME_CHARS};
use crate::jingles::models::UploadFailure;

const MAX_PLAYS_PER_DAY: i32 = 1_000;
const MAX_TOTAL_PLAYS: i32 = 1_000_000;
const MAX_WEIGHT: i32 = 100;
/// More would hardly be read by anybody at once.
const MAX_REPORT_DAYS: i64 = 366;
const REPORT_DAYS: i64 = 30;

fn enabled_by_default() -> bool {
    true
}

fn check_name(field: &str, value: &mut String) -> Result<(), String> {
    trim(value);
    if value.is_empty() || value.chars().count() > MAX_NAME_CHARS {
        return Err(format!("{field} must have 1-255 characters"));
    }
    Ok(())
}

fn check_days(days: &[i16]) -> Result<(), String> {
    let unique: BTreeSet<i16> = days.iter().copied().collect();
    if unique.len() != days.len() || unique.iter().any(|day| !(0..=6).contains(day)) {
        return Err("days must be unique numbers 0-6".into());
    }
    Ok(())
}

// ---------------------------------------------------------------
// Campaigns
// ---------------------------------------------------------------

/// Everything about a campaign that a client decides.
#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct CampaignSettings {
    pub name: String,
    pub advertiser: String,
    #[serde(default = "enabled_by_default")]
    pub enabled: bool,
    /// The first and the last day, both included.
    pub starts_on: NaiveDate,
    pub ends_on: NaiveDate,
    pub plays_per_day: i32,
    /// 0 = Monday; empty = every day.
    #[serde(default)]
    pub days: Vec<i16>,
    /// The hours of each day. An end before the start leaves out the time
    /// between.
    pub window_start: Option<NaiveTime>,
    pub window_end: Option<NaiveTime>,
    /// `None` = as many as the days give.
    pub total_plays: Option<i32>,
}

impl CampaignSettings {
    /// Trims the texts and checks everything. The error says what is wrong.
    pub(super) fn normalize(&mut self) -> Result<(), String> {
        check_name("name", &mut self.name)?;
        check_name("advertiser", &mut self.advertiser)?;
        if self.ends_on < self.starts_on {
            return Err("ends_on must not be before starts_on".into());
        }
        if !(1..=MAX_PLAYS_PER_DAY).contains(&self.plays_per_day) {
            return Err(format!("plays_per_day must be 1-{MAX_PLAYS_PER_DAY}"));
        }
        check_days(&self.days)?;
        if self.window_start.is_some() != self.window_end.is_some() {
            return Err("window_start and window_end must be set together".into());
        }
        if self.window_start.is_some() && self.window_start == self.window_end {
            return Err("window_start and window_end must differ".into());
        }
        if self.total_plays.is_some_and(|total| !(1..=MAX_TOTAL_PLAYS).contains(&total)) {
            return Err(format!("total_plays must be 1-{MAX_TOTAL_PLAYS}"));
        }
        Ok(())
    }

    pub(super) fn window(&self) -> Option<(NaiveTime, NaiveTime)> {
        self.window_start.zip(self.window_end)
    }

    /// `aired` counts all plays so far.
    pub(super) fn state(&self, today: NaiveDate, aired: i64) -> CampaignState {
        if today > self.ends_on || self.total_plays.is_some_and(|total| aired >= i64::from(total)) {
            CampaignState::Ended
        } else if !self.enabled {
            CampaignState::Paused
        } else if today < self.starts_on {
            CampaignState::Planned
        } else {
            CampaignState::Running
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CampaignState {
    Planned,
    Running,
    Paused,
    Ended,
}

/// A stored campaign.
#[derive(Debug, Clone, sqlx::FromRow)]
pub(super) struct CampaignRow {
    pub id: Uuid,
    pub station_id: Uuid,
    #[sqlx(flatten)]
    pub settings: CampaignSettings,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl CampaignRow {
    /// Nothing was promised for the days before it.
    pub fn created_on(&self) -> NaiveDate {
        self.created_at.with_timezone(&Local).date_naive()
    }
}

#[derive(Debug, Serialize)]
pub struct Campaign {
    pub id: Uuid,
    pub station_id: Uuid,
    #[serde(flatten)]
    pub settings: CampaignSettings,
    pub state: CampaignState,
    pub today: Progress,
    /// Plays of all days.
    pub aired_total: i64,
    /// By position.
    pub spots: Vec<Spot>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Progress {
    pub planned: i64,
    pub aired: i64,
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct Spot {
    pub id: Uuid,
    #[serde(skip)]
    pub campaign_id: Uuid,
    pub name: String,
    pub enabled: bool,
    pub weight: i32,
    pub duration_ms: i32,
    pub file_size: i64,
    pub mime_type: String,
    /// LUFS.
    pub loudness: Option<f32>,
    pub created_at: DateTime<Utc>,
}

/// Fields that are not sent keep their values.
#[derive(Debug, Deserialize)]
pub struct UpdateSpotRequest {
    pub name: Option<String>,
    pub enabled: Option<bool>,
    pub weight: Option<i32>,
}

impl UpdateSpotRequest {
    pub(super) fn normalize(&mut self) -> Result<(), String> {
        if let Some(name) = &mut self.name {
            check_name("name", name)?;
        }
        if self.weight.is_some_and(|weight| !(1..=MAX_WEIGHT).contains(&weight)) {
            return Err(format!("weight must be 1-{MAX_WEIGHT}"));
        }
        Ok(())
    }
}

#[derive(Debug, Serialize)]
pub struct SpotUploadResponse {
    pub spots: Vec<Spot>,
    pub errors: Vec<UploadFailure>,
}

// ---------------------------------------------------------------
// Breaks
// ---------------------------------------------------------------

/// Everything about a break that a client decides. It comes at fixed `times`
/// or every `every_minutes`.
#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct BreakSettings {
    #[serde(default)]
    pub name: String,
    #[serde(default = "enabled_by_default")]
    pub enabled: bool,
    #[serde(default)]
    pub times: Vec<NaiveTime>,
    pub every_minutes: Option<i32>,
    /// 0 = Monday; empty = every day.
    #[serde(default)]
    pub days: Vec<i16>,
    /// With the opening and the closing. Speech counts with its expected
    /// length.
    pub max_seconds: i32,
    /// The jingle and the speech of each side; either can be alone. The
    /// jingles are the outer rows.
    pub opening_set_id: Option<Uuid>,
    pub opening_template_id: Option<Uuid>,
    pub closing_template_id: Option<Uuid>,
    pub closing_set_id: Option<Uuid>,
}

impl BreakSettings {
    /// The templates of the opening and the closing.
    pub(super) fn template_ids(&self) -> impl Iterator<Item = Uuid> {
        self.opening_template_id.into_iter().chain(self.closing_template_id)
    }

    pub(super) fn normalize(&mut self) -> Result<(), String> {
        trim(&mut self.name);
        if self.name.chars().count() > MAX_NAME_CHARS {
            return Err("name must not exceed 255 characters".into());
        }
        self.times.sort_unstable();
        self.times.dedup();
        match self.every_minutes {
            None if self.times.is_empty() => return Err("Give either times or every_minutes".into()),
            Some(_) if !self.times.is_empty() => return Err("Give either times or every_minutes".into()),
            Some(minutes) if !(1..=1440).contains(&minutes) => return Err("every_minutes must be 1-1440".into()),
            _ => {}
        }
        check_days(&self.days)?;
        if !(5..=3600).contains(&self.max_seconds) {
            return Err("max_seconds must be 5-3600".into());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct AdBreak {
    pub id: Uuid,
    pub station_id: Uuid,
    #[serde(flatten)]
    #[sqlx(flatten)]
    pub settings: BreakSettings,
    /// The last time it was due, whether it had something to play or not.
    #[serde(skip)]
    pub last_fired_at: DateTime<Utc>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

// ---------------------------------------------------------------
// Report
// ---------------------------------------------------------------

/// Local days, both included.
#[derive(Debug, Clone, Copy, Deserialize)]
pub struct PeriodQuery {
    from: Option<NaiveDate>,
    to: Option<NaiveDate>,
}

/// A checked [`PeriodQuery`].
#[derive(Debug, Clone, Copy)]
pub(super) struct Period {
    pub from: NaiveDate,
    pub to: NaiveDate,
}

impl PeriodQuery {
    /// The last 30 days unless it says something else.
    pub(super) fn resolve(self, today: NaiveDate) -> Result<Period, String> {
        let to = self.to.unwrap_or_else(|| self.from.map_or(today, |from| from.max(today)));
        let from = self
            .from
            .or_else(|| to.checked_sub_signed(chrono::TimeDelta::days(REPORT_DAYS - 1)))
            .unwrap_or(to);
        if to < from {
            return Err("to must not be before from".into());
        }
        if (to - from).num_days() >= MAX_REPORT_DAYS {
            return Err(format!("the period must not exceed {MAX_REPORT_DAYS} days"));
        }
        Ok(Period { from, to })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DayReport {
    pub day: NaiveDate,
    pub planned: i64,
    pub aired: i64,
    /// Always 0 for today: what is missing can still be made up.
    pub missed: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CampaignReport {
    pub campaign_id: Uuid,
    pub name: String,
    pub advertiser: String,
    /// Only its plays are left.
    pub deleted: bool,
    pub planned: i64,
    pub aired: i64,
    pub missed: i64,
    /// Days on which nothing was planned and nothing aired are left out.
    pub days: Vec<DayReport>,
}

/// One time a spot was heard, or a part of it.
#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct AdPlay {
    pub id: i64,
    pub spot_id: Uuid,
    /// The names as they were.
    pub campaign_name: String,
    pub advertiser: String,
    pub spot_name: String,
    pub started_at: DateTime<Utc>,
    pub duration_ms: i32,
    pub seconds_heard: f64,
    /// Whether enough of it was heard to count.
    pub completed: bool,
    pub listeners: i32,
}

#[derive(Debug, Serialize)]
pub struct AdPlaysPage {
    pub plays: Vec<AdPlay>,
    pub total: i64,
    pub page: i64,
    pub per_page: i64,
}

#[derive(Debug, Default, Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExportRows {
    /// Planned, aired and missed for every day.
    #[default]
    Days,
    Plays,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn date(day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 5, day).unwrap()
    }

    fn settings() -> CampaignSettings {
        CampaignSettings {
            name: "Spring".into(),
            advertiser: "Acme".into(),
            enabled: true,
            starts_on: date(10),
            ends_on: date(20),
            plays_per_day: 4,
            days: Vec::new(),
            window_start: None,
            window_end: None,
            total_plays: Some(30),
        }
    }

    #[test]
    fn the_state_follows_the_days_the_switch_and_the_total() {
        let campaign = settings();
        for (day, aired, state) in [
            (9, 0, CampaignState::Planned),
            (10, 0, CampaignState::Running),
            (20, 29, CampaignState::Running),
            (15, 30, CampaignState::Ended),
            (21, 0, CampaignState::Ended),
        ] {
            assert_eq!(campaign.state(date(day), aired), state, "day {day}, {aired} plays");
        }
        let paused = CampaignSettings {
            enabled: false,
            ..campaign
        };
        assert_eq!(paused.state(date(9), 0), CampaignState::Paused);
        assert_eq!(paused.state(date(15), 0), CampaignState::Paused);
        assert_eq!(paused.state(date(21), 0), CampaignState::Ended);
    }

    #[test]
    fn a_period_is_the_last_month_unless_it_is_given() {
        let query = |from, to| PeriodQuery { from, to };
        let period = query(None, None).resolve(date(30)).unwrap();
        assert_eq!((period.from, period.to), (date(1), date(30)));
        let period = query(Some(date(3)), Some(date(3))).resolve(date(30)).unwrap();
        assert_eq!((period.from, period.to), (date(3), date(3)));
        let period = query(Some(date(3)), None).resolve(date(30)).unwrap();
        assert_eq!((period.from, period.to), (date(3), date(30)));
        assert!(query(Some(date(4)), Some(date(3))).resolve(date(30)).is_err());
        assert!(query(NaiveDate::from_ymd_opt(2020, 1, 1), None).resolve(date(30)).is_err());
    }
}
