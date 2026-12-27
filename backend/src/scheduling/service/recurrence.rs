use chrono::{Datelike, NaiveDate};

use crate::scheduling::models::{Recurrence, RecurrenceType};

fn match_daily(event_date: NaiveDate, date: NaiveDate, count: Option<i32>) -> bool {
    if let Some(max) = count {
        (date - event_date).num_days() < max as i64
    } else {
        true
    }
}

fn match_weekly(event_date: NaiveDate, date: NaiveDate, count: Option<i32>) -> bool {
    let diff = (date - event_date).num_days();
    if diff >= 0 && diff % 7 == 0 {
        if let Some(max) = count {
            diff / 7 < max as i64
        } else {
            true
        }
    } else {
        false
    }
}

fn match_every_n_days(event_date: NaiveDate, date: NaiveDate, interval: i32, count: Option<i32>) -> bool {
    let diff = (date - event_date).num_days();
    if diff >= 0 && diff % interval as i64 == 0 {
        if let Some(max) = count {
            diff / (interval as i64) < max as i64
        } else {
            true
        }
    } else {
        false
    }
}

fn match_biweekly(event_date: NaiveDate, date: NaiveDate, count: Option<i32>) -> bool {
    let diff = (date - event_date).num_days();
    if diff >= 0 && diff % 14 == 0 {
        if let Some(max) = count {
            diff / 14 < max as i64
        } else {
            true
        }
    } else {
        false
    }
}

/// Months without the day are passed over and do not count.
fn match_monthly(event_date: NaiveDate, date: NaiveDate, count: Option<i32>) -> bool {
    if date.day() != event_date.day() {
        return false;
    }
    let Some(max) = count.map(|count| usize::try_from(count).unwrap_or(0)) else {
        return true;
    };
    let month_of = |date: NaiveDate| date.year() * 12 + date.month0() as i32;
    let has_day = |month: &i32| NaiveDate::from_ymd_opt(month.div_euclid(12), month.rem_euclid(12) as u32 + 1, date.day()).is_some();
    let earlier = (month_of(event_date)..month_of(date)).filter(has_day).take(max).count();
    earlier < max
}

fn match_custom_days(date: NaiveDate, days: Option<&str>) -> bool {
    if let Some(days_str) = days {
        let target = date.weekday().num_days_from_monday() as i32;
        days_str.split(',').any(|d| d.trim().parse::<i32>().ok() == Some(target))
    } else {
        false
    }
}

pub fn matches_recurrence(date: NaiveDate, start_date: NaiveDate, recurrence: &Recurrence) -> bool {
    let Recurrence {
        recurrence_type,
        recurrence_interval,
        recurrence_days,
        recurrence_end_date,
        recurrence_count,
    } = recurrence;
    let (recurrence_interval, recurrence_count) = (*recurrence_interval, *recurrence_count);
    let recurrence_days = recurrence_days.as_deref();
    if date < start_date {
        return false;
    }
    if let Some(end) = recurrence_end_date {
        if date > *end {
            return false;
        }
    }

    match recurrence_type {
        RecurrenceType::None => date == start_date,
        RecurrenceType::Daily => match_daily(start_date, date, recurrence_count),
        RecurrenceType::EveryNDays => match_every_n_days(start_date, date, recurrence_interval.unwrap_or(1).max(1), recurrence_count),
        RecurrenceType::Weekly => match_weekly(start_date, date, recurrence_count),
        RecurrenceType::Biweekly => match_biweekly(start_date, date, recurrence_count),
        RecurrenceType::Monthly => match_monthly(start_date, date, recurrence_count),
        RecurrenceType::CustomDays => {
            if !match_custom_days(date, recurrence_days) {
                return false;
            }
            let Some(max) = recurrence_count else {
                return true;
            };
            let days: std::collections::HashSet<i64> = recurrence_days
                .unwrap_or("")
                .split(',')
                .filter_map(|day| day.trim().parse().ok())
                .filter(|day| (0..7).contains(day))
                .collect();
            let diff = (date - start_date).num_days();
            let mut occurrences = diff / 7 * days.len() as i64;
            let first_day = start_date.weekday().num_days_from_monday() as i64;
            for offset in 0..=diff % 7 {
                if days.contains(&((first_day + offset) % 7)) {
                    occurrences += 1;
                }
            }
            occurrences <= max as i64
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    fn matches(
        date: NaiveDate,
        start_date: NaiveDate,
        recurrence_type: RecurrenceType,
        interval: Option<i32>,
        days: Option<&str>,
        end_date: Option<NaiveDate>,
    ) -> bool {
        let recurrence = Recurrence {
            recurrence_type,
            recurrence_interval: interval,
            recurrence_days: days.map(str::to_owned),
            recurrence_end_date: end_date,
            recurrence_count: None,
        };
        matches_recurrence(date, start_date, &recurrence)
    }

    #[test]
    fn test_match_daily_same_date() {
        let d = NaiveDate::from_ymd_opt(2024, 1, 1).unwrap();
        assert!(match_daily(d, d, None));
    }

    #[test]
    fn test_match_daily_next_day() {
        let event = NaiveDate::from_ymd_opt(2024, 1, 1).unwrap();
        let date = NaiveDate::from_ymd_opt(2024, 1, 2).unwrap();
        assert!(match_daily(event, date, None));
    }

    #[test]
    fn test_match_daily_next_year_count_limited_not_exceeded() {
        let event = NaiveDate::from_ymd_opt(2024, 1, 1).unwrap();
        let date = NaiveDate::from_ymd_opt(2025, 1, 1).unwrap();
        assert!(match_daily(event, date, Some(367)));
    }

    #[test]
    fn test_match_daily_next_year_count_exceeded() {
        let event = NaiveDate::from_ymd_opt(2024, 1, 1).unwrap();
        let date = NaiveDate::from_ymd_opt(2025, 1, 1).unwrap();
        assert!(!match_daily(event, date, Some(365)));
    }

    #[test]
    fn test_match_weekly_plus_7_days() {
        let event = NaiveDate::from_ymd_opt(2024, 1, 1).unwrap();
        let date = NaiveDate::from_ymd_opt(2024, 1, 8).unwrap();
        assert!(match_weekly(event, date, None));
    }

    #[test]
    fn test_match_weekly_plus_8_days() {
        let event = NaiveDate::from_ymd_opt(2024, 1, 1).unwrap();
        let date = NaiveDate::from_ymd_opt(2024, 1, 9).unwrap();
        assert!(!match_weekly(event, date, None));
    }

    #[test]
    fn test_match_weekly_count_limited() {
        let event = NaiveDate::from_ymd_opt(2024, 1, 1).unwrap();
        let date = NaiveDate::from_ymd_opt(2024, 1, 22).unwrap();
        assert!(match_weekly(event, date, Some(4)));
        assert!(!match_weekly(event, date, Some(3)));
    }

    #[test]
    fn test_match_every_n_days_interval_3_correct() {
        let event = NaiveDate::from_ymd_opt(2024, 1, 1).unwrap();
        let date = NaiveDate::from_ymd_opt(2024, 1, 4).unwrap();
        assert!(match_every_n_days(event, date, 3, None));
    }

    #[test]
    fn test_match_every_n_days_interval_3_incorrect() {
        let event = NaiveDate::from_ymd_opt(2024, 1, 1).unwrap();
        let date = NaiveDate::from_ymd_opt(2024, 1, 5).unwrap();
        assert!(!match_every_n_days(event, date, 3, None));
    }

    #[test]
    fn test_match_every_n_days_interval_1() {
        let event = NaiveDate::from_ymd_opt(2024, 1, 1).unwrap();
        let date = NaiveDate::from_ymd_opt(2024, 1, 2).unwrap();
        assert!(match_every_n_days(event, date, 1, None));
    }

    #[test]
    #[should_panic]
    fn test_match_every_n_days_interval_0() {
        let event = NaiveDate::from_ymd_opt(2024, 1, 1).unwrap();
        let date = NaiveDate::from_ymd_opt(2024, 1, 2).unwrap();
        match_every_n_days(event, date, 0, None);
    }

    #[test]
    fn test_match_biweekly_plus_14_days() {
        let event = NaiveDate::from_ymd_opt(2024, 1, 1).unwrap();
        let date = NaiveDate::from_ymd_opt(2024, 1, 15).unwrap();
        assert!(match_biweekly(event, date, None));
    }

    #[test]
    fn test_match_biweekly_plus_21_days() {
        let event = NaiveDate::from_ymd_opt(2024, 1, 1).unwrap();
        let date = NaiveDate::from_ymd_opt(2024, 1, 22).unwrap();
        assert!(!match_biweekly(event, date, None));
    }

    #[test]
    fn test_match_biweekly_with_count() {
        let event = NaiveDate::from_ymd_opt(2024, 1, 1).unwrap();
        let date = NaiveDate::from_ymd_opt(2024, 1, 29).unwrap();
        assert!(match_biweekly(event, date, Some(3)));
        assert!(!match_biweekly(event, date, Some(2)));
    }

    #[test]
    fn test_match_monthly_same_day() {
        let event = NaiveDate::from_ymd_opt(2024, 1, 15).unwrap();
        let date = NaiveDate::from_ymd_opt(2024, 2, 15).unwrap();
        assert!(match_monthly(event, date, None));
    }

    #[test]
    fn test_match_monthly_different_day() {
        let event = NaiveDate::from_ymd_opt(2024, 1, 15).unwrap();
        let date = NaiveDate::from_ymd_opt(2024, 2, 14).unwrap();
        assert!(!match_monthly(event, date, None));
    }

    #[test]
    fn test_match_monthly_dec_jan_transition() {
        let event = NaiveDate::from_ymd_opt(2024, 12, 31).unwrap();
        let date = NaiveDate::from_ymd_opt(2025, 1, 31).unwrap();
        assert!(match_monthly(event, date, None));
    }

    #[test]
    fn test_match_monthly_feb_to_mar() {
        let event = NaiveDate::from_ymd_opt(2024, 2, 28).unwrap();
        let date = NaiveDate::from_ymd_opt(2024, 3, 28).unwrap();
        assert!(match_monthly(event, date, None));
    }

    /// The dates of the first ten years an event takes place on.
    fn dates(start: (i32, u32, u32), recurrence_type: RecurrenceType, count: i32) -> Vec<String> {
        let start = NaiveDate::from_ymd_opt(start.0, start.1, start.2).unwrap();
        let recurrence = Recurrence {
            recurrence_type,
            recurrence_interval: None,
            recurrence_days: None,
            recurrence_end_date: None,
            recurrence_count: Some(count),
        };
        start
            .iter_days()
            .take(3653)
            .filter(|date| matches_recurrence(*date, start, &recurrence))
            .map(|date| date.to_string())
            .collect()
    }

    #[test]
    fn months_without_the_day_do_not_use_up_the_count() {
        let monthly = |start, count| dates(start, RecurrenceType::Monthly, count);
        assert_eq!(monthly((2026, 1, 31), 3), ["2026-01-31", "2026-03-31", "2026-05-31"]);
        assert_eq!(monthly((2026, 11, 30), 4), ["2026-11-30", "2026-12-30", "2027-01-30", "2027-03-30"]);
        // Only leap years have 29 February.
        assert_eq!(monthly((2027, 12, 29), 3), ["2027-12-29", "2028-01-29", "2028-02-29"]);
        assert_eq!(monthly((2026, 12, 29), 3), ["2026-12-29", "2027-01-29", "2027-03-29"]);
        assert_eq!(monthly((2026, 1, 15), 2), ["2026-01-15", "2026-02-15"]);
    }

    #[test]
    fn counted_days_go_on_over_new_year_and_leap_days() {
        assert_eq!(
            dates((2026, 12, 30), RecurrenceType::Daily, 3),
            ["2026-12-30", "2026-12-31", "2027-01-01"]
        );
        assert_eq!(dates((2028, 2, 22), RecurrenceType::Weekly, 2), ["2028-02-22", "2028-02-29"]);
    }

    #[test]
    fn test_match_custom_days_string() {
        let mon = NaiveDate::from_ymd_opt(2025, 6, 2).unwrap();
        let wed = NaiveDate::from_ymd_opt(2025, 6, 4).unwrap();
        let fri = NaiveDate::from_ymd_opt(2025, 6, 6).unwrap();
        let tue = NaiveDate::from_ymd_opt(2025, 6, 3).unwrap();
        assert!(match_custom_days(mon, Some("0,2,4")));
        assert!(match_custom_days(wed, Some("0,2,4")));
        assert!(match_custom_days(fri, Some("0,2,4")));
        assert!(!match_custom_days(tue, Some("0,2,4")));
    }

    #[test]
    fn test_match_custom_days_empty_string() {
        let d = NaiveDate::from_ymd_opt(2025, 6, 2).unwrap();
        assert!(!match_custom_days(d, Some("")));
    }

    #[test]
    fn test_match_custom_days_none() {
        let d = NaiveDate::from_ymd_opt(2025, 6, 2).unwrap();
        assert!(!match_custom_days(d, None));
    }

    #[test]
    fn test_matches_recurrence_none() {
        let d = NaiveDate::from_ymd_opt(2024, 6, 15).unwrap();
        assert!(matches(d, d, RecurrenceType::None, None, None, None));
        let next = NaiveDate::from_ymd_opt(2024, 6, 16).unwrap();
        assert!(!matches(next, d, RecurrenceType::None, None, None, None));
    }

    #[test]
    fn test_matches_recurrence_daily() {
        let start = NaiveDate::from_ymd_opt(2024, 6, 1).unwrap();
        let d = NaiveDate::from_ymd_opt(2024, 6, 5).unwrap();
        assert!(matches(d, start, RecurrenceType::Daily, None, None, None));
    }

    #[test]
    fn test_matches_recurrence_before_start() {
        let start = NaiveDate::from_ymd_opt(2024, 6, 10).unwrap();
        let d = NaiveDate::from_ymd_opt(2024, 6, 5).unwrap();
        assert!(!matches(d, start, RecurrenceType::Daily, None, None, None));
    }

    #[test]
    fn test_matches_recurrence_after_end_date() {
        let start = NaiveDate::from_ymd_opt(2024, 6, 1).unwrap();
        let end = NaiveDate::from_ymd_opt(2024, 6, 10).unwrap();
        let d = NaiveDate::from_ymd_opt(2024, 6, 15).unwrap();
        assert!(!matches(d, start, RecurrenceType::Daily, None, None, Some(end)));
    }

    #[test]
    fn test_matches_recurrence_weekly() {
        let start = NaiveDate::from_ymd_opt(2024, 1, 1).unwrap();
        let d = NaiveDate::from_ymd_opt(2024, 1, 8).unwrap();
        assert!(matches(d, start, RecurrenceType::Weekly, None, None, None));
    }

    #[test]
    fn test_matches_recurrence_biweekly() {
        let start = NaiveDate::from_ymd_opt(2024, 1, 1).unwrap();
        let d = NaiveDate::from_ymd_opt(2024, 1, 15).unwrap();
        assert!(matches(d, start, RecurrenceType::Biweekly, None, None, None));
    }

    #[test]
    fn test_matches_recurrence_monthly() {
        let start = NaiveDate::from_ymd_opt(2024, 1, 15).unwrap();
        let d = NaiveDate::from_ymd_opt(2024, 3, 15).unwrap();
        assert!(matches(d, start, RecurrenceType::Monthly, None, None, None));
    }

    #[test]
    fn test_matches_recurrence_every_n_days() {
        let start = NaiveDate::from_ymd_opt(2024, 1, 1).unwrap();
        let d = NaiveDate::from_ymd_opt(2024, 1, 4).unwrap();
        assert!(matches(d, start, RecurrenceType::EveryNDays, Some(3), None, None));
        let wrong = NaiveDate::from_ymd_opt(2024, 1, 5).unwrap();
        assert!(!matches(wrong, start, RecurrenceType::EveryNDays, Some(3), None, None));
    }

    #[test]
    fn test_matches_recurrence_custom_days() {
        let start = NaiveDate::from_ymd_opt(2024, 1, 1).unwrap();
        let mon = NaiveDate::from_ymd_opt(2024, 1, 1).unwrap();
        assert!(matches(mon, start, RecurrenceType::CustomDays, None, Some("0"), None));
    }
}
