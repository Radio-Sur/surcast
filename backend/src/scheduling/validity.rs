//! The dates between which songs, jingles and rules may be on air.

use chrono::{DateTime, Local, NaiveDate, TimeZone};
use serde::{Deserialize, Serialize};

use super::models::nullable;
use crate::errors::AppError;

/// The first and the last date, both inclusive. A missing one is no limit.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, sqlx::FromRow)]
#[serde(default)]
pub struct Validity {
    pub valid_from: Option<NaiveDate>,
    pub valid_until: Option<NaiveDate>,
}

impl Validity {
    pub fn includes(&self, date: NaiveDate) -> bool {
        is_valid(self.valid_from, self.valid_until, date)
    }

    pub fn is_limited(&self) -> bool {
        self.valid_from.is_some() || self.valid_until.is_some()
    }

    /// The error says what is wrong.
    pub(crate) fn check(&self) -> Result<(), String> {
        match (self.valid_from, self.valid_until) {
            (Some(from), Some(until)) if until < from => Err("valid_until must not be before valid_from".into()),
            _ => Ok(()),
        }
    }
}

/// The dates of a request. Absent ones keep their value, null clears it.
#[derive(Debug, Default, Deserialize)]
pub struct ValidityChange {
    #[serde(default, deserialize_with = "nullable")]
    pub valid_from: Option<Option<NaiveDate>>,
    #[serde(default, deserialize_with = "nullable")]
    pub valid_until: Option<Option<NaiveDate>>,
}

impl ValidityChange {
    pub fn is_empty(&self) -> bool {
        self.valid_from.is_none() && self.valid_until.is_none()
    }

    pub fn apply(&self, validity: Validity) -> Validity {
        Validity {
            valid_from: self.valid_from.unwrap_or(validity.valid_from),
            valid_until: self.valid_until.unwrap_or(validity.valid_until),
        }
    }
}

pub(crate) fn invalid(message: String) -> AppError {
    AppError::bad_request(message).with_code("VALIDITY_INVALID")
}

pub fn is_valid(from: Option<NaiveDate>, until: Option<NaiveDate>, date: NaiveDate) -> bool {
    from.is_none_or(|from| from <= date) && until.is_none_or(|until| date <= until)
}

/// [`is_valid`] as an SQL condition on the columns of `table`. `date` is an
/// expression, for example a parameter.
pub fn valid_on(table: &str, date: &str) -> String {
    format!(
        "(({table}.valid_from IS NULL OR {table}.valid_from <= {date}) AND ({table}.valid_until IS NULL OR {table}.valid_until >= {date}))"
    )
}

/// The date the clock of the server shows then.
pub fn air_date<Tz: TimeZone>(at: DateTime<Tz>) -> NaiveDate {
    at.with_timezone(&Local).date_naive()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn date(year: i32, month: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(year, month, day).unwrap()
    }

    #[test]
    fn both_dates_are_part_of_the_period() {
        let (from, until) = (Some(date(2027, 12, 31)), Some(date(2028, 2, 29)));
        for (on, valid) in [
            (date(2027, 12, 30), false),
            (date(2027, 12, 31), true),
            (date(2028, 1, 1), true),
            (date(2028, 2, 29), true),
            (date(2028, 3, 1), false),
        ] {
            assert_eq!(is_valid(from, until, on), valid, "{on}");
        }
    }

    #[test]
    fn a_missing_date_is_no_limit() {
        let day = date(2026, 6, 1);
        assert!(is_valid(None, None, day));
        assert!(is_valid(None, Some(day), date(1999, 1, 1)));
        assert!(!is_valid(None, Some(day), date(2026, 6, 2)));
        assert!(is_valid(Some(day), None, date(2099, 1, 1)));
        assert!(!is_valid(Some(day), None, date(2026, 5, 31)));
    }

    #[test]
    fn a_period_may_be_one_day_but_not_end_before_it_begins() {
        let day = date(2026, 6, 1);
        let period = |valid_from, valid_until| Validity { valid_from, valid_until };
        assert!(period(Some(day), Some(day)).check().is_ok());
        assert!(period(Some(day), None).check().is_ok());
        assert!(period(Some(day), Some(date(2026, 5, 31))).check().is_err());
    }

    #[test]
    fn a_change_tells_null_from_absent() {
        let stored = Validity {
            valid_from: Some(date(2026, 1, 1)),
            valid_until: Some(date(2026, 1, 31)),
        };
        let change: ValidityChange = serde_json::from_str(r#"{"valid_from": null}"#).unwrap();
        assert_eq!(
            change.apply(stored),
            Validity {
                valid_from: None,
                ..stored
            }
        );
        assert!(serde_json::from_str::<ValidityChange>("{}").unwrap().is_empty());
    }
}
