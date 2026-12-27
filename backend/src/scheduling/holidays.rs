//! The holidays of a station, and what they change in its program.

use std::collections::HashSet;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, put};
use axum::{Json, Router};
use chrono::{DateTime, Datelike, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use uuid::Uuid;

use crate::api::AppState;
use crate::blocks::find_station;
use crate::errors::{AppError, DbResult};

const MAX_NAME_CHARS: usize = 255;

/// On which dates a schedule, an event or a rule takes place.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, sqlx::Type)]
#[sqlx(type_name = "text", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum HolidayRule {
    #[default]
    Any,
    /// Not on holidays.
    Skip,
    /// On holidays, and then before everything else.
    Only,
}

impl HolidayRule {
    pub fn allows(self, is_holiday: bool) -> bool {
        match self {
            Self::Any => true,
            Self::Skip => !is_holiday,
            Self::Only => is_holiday,
        }
    }

    /// Whether slots with these rules must not overlap. What is for holidays
    /// only never meets `skip` and takes precedence over `any`.
    pub fn competes_with(self, other: Self) -> bool {
        (self == Self::Only) == (other == Self::Only)
    }
}

/// The dates that are holidays.
#[derive(Debug, Clone, Default)]
pub struct Holidays {
    dates: HashSet<NaiveDate>,
    /// Month and day.
    yearly: HashSet<(u32, u32)>,
}

impl Holidays {
    pub async fn load(db: impl sqlx::PgExecutor<'_>, station_id: Uuid) -> Result<Self, AppError> {
        let rows: Vec<(NaiveDate, bool)> = sqlx::query_as("SELECT date, yearly FROM station_holidays WHERE station_id = $1")
            .bind(station_id)
            .fetch_all(db)
            .await
            .db_error("failed to load holidays")?;
        Ok(rows.into_iter().collect())
    }

    pub fn contains(&self, date: NaiveDate) -> bool {
        self.dates.contains(&date) || self.yearly.contains(&(date.month(), date.day()))
    }
}

/// From dates, and whether they repeat every year.
impl FromIterator<(NaiveDate, bool)> for Holidays {
    fn from_iter<I: IntoIterator<Item = (NaiveDate, bool)>>(days: I) -> Self {
        let mut holidays = Self::default();
        for (date, yearly) in days {
            if yearly {
                holidays.yearly.insert((date.month(), date.day()));
            } else {
                holidays.dates.insert(date);
            }
        }
        holidays
    }
}

#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct Holiday {
    pub id: Uuid,
    pub station_id: Uuid,
    pub name: String,
    pub date: NaiveDate,
    pub yearly: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Deserialize)]
pub struct SaveHolidayRequest {
    pub name: String,
    pub date: NaiveDate,
    #[serde(default)]
    pub yearly: bool,
}

impl SaveHolidayRequest {
    fn checked_name(&self) -> Result<&str, AppError> {
        let name = self.name.trim();
        if name.is_empty() || name.chars().count() > MAX_NAME_CHARS {
            return Err(AppError::bad_request("name must have 1-255 characters".into()).with_code("HOLIDAY_INVALID"));
        }
        Ok(name)
    }
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/stations/{id}/holidays", get(list_holidays).post(create_holiday))
        .route(
            "/api/stations/{id}/holidays/{holiday_id}",
            put(update_holiday).delete(delete_holiday),
        )
}

fn not_found() -> AppError {
    AppError::not_found("Holiday not found".into())
}

async fn list_holidays(State(db): State<PgPool>, Path(station): Path<String>) -> Result<Json<Vec<Holiday>>, AppError> {
    let station_id = find_station(&db, &station).await?;
    let holidays = sqlx::query_as("SELECT * FROM station_holidays WHERE station_id = $1 ORDER BY date, name, id")
        .bind(station_id)
        .fetch_all(&db)
        .await
        .db_error("failed to list holidays")?;
    Ok(Json(holidays))
}

async fn create_holiday(
    State(db): State<PgPool>,
    Path(station): Path<String>,
    Json(request): Json<SaveHolidayRequest>,
) -> Result<(StatusCode, Json<Holiday>), AppError> {
    let station_id = find_station(&db, &station).await?;
    let holiday = sqlx::query_as("INSERT INTO station_holidays (station_id, name, date, yearly) VALUES ($1, $2, $3, $4) RETURNING *")
        .bind(station_id)
        .bind(request.checked_name()?)
        .bind(request.date)
        .bind(request.yearly)
        .fetch_one(&db)
        .await
        .db_error("failed to create a holiday")?;
    Ok((StatusCode::CREATED, Json(holiday)))
}

async fn update_holiday(
    State(db): State<PgPool>,
    Path((station, holiday_id)): Path<(String, Uuid)>,
    Json(request): Json<SaveHolidayRequest>,
) -> Result<Json<Holiday>, AppError> {
    let station_id = find_station(&db, &station).await?;
    let holiday: Option<Holiday> = sqlx::query_as(
        "UPDATE station_holidays SET name = $3, date = $4, yearly = $5, updated_at = NOW() WHERE id = $1 AND station_id = $2 RETURNING *",
    )
    .bind(holiday_id)
    .bind(station_id)
    .bind(request.checked_name()?)
    .bind(request.date)
    .bind(request.yearly)
    .fetch_optional(&db)
    .await
    .db_error("failed to update a holiday")?;
    holiday.map(Json).ok_or_else(not_found)
}

async fn delete_holiday(State(db): State<PgPool>, Path((station, holiday_id)): Path<(String, Uuid)>) -> Result<StatusCode, AppError> {
    let station_id = find_station(&db, &station).await?;
    let deleted = sqlx::query("DELETE FROM station_holidays WHERE id = $1 AND station_id = $2")
        .bind(holiday_id)
        .bind(station_id)
        .execute(&db)
        .await
        .db_error("failed to delete a holiday")?;
    if deleted.rows_affected() == 0 {
        return Err(not_found());
    }
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn date(year: i32, month: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(year, month, day).unwrap()
    }

    #[test]
    fn a_holiday_is_one_date_or_a_day_of_every_year() {
        let holidays = Holidays::from_iter([(date(2027, 3, 29), false), (date(2026, 12, 25), true)]);
        for (on, expected) in [
            (date(2027, 3, 29), true),
            (date(2028, 3, 29), false),
            (date(2026, 12, 25), true),
            (date(2031, 12, 25), true),
            (date(2027, 12, 26), false),
        ] {
            assert_eq!(holidays.contains(on), expected, "{on}");
        }
    }

    #[test]
    fn a_leap_day_is_a_holiday_in_leap_years_only() {
        let holidays = Holidays::from_iter([(date(2024, 2, 29), true)]);
        assert!(holidays.contains(date(2028, 2, 29)));
        assert!(!holidays.contains(date(2027, 2, 28)));
        assert!(!holidays.contains(date(2027, 3, 1)));
    }

    #[test]
    fn slots_for_holidays_compete_among_themselves() {
        use HolidayRule::{Any, Only, Skip};
        for (a, b, competes) in [
            (Any, Any, true),
            (Any, Skip, true),
            (Skip, Skip, true),
            (Only, Only, true),
            (Only, Any, false),
            (Only, Skip, false),
        ] {
            assert_eq!(a.competes_with(b), competes, "{a:?} {b:?}");
            assert_eq!(b.competes_with(a), competes, "{b:?} {a:?}");
        }
    }
}
