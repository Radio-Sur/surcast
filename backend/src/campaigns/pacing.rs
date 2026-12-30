//! When breaks are due and which spots they get. Everything here follows from
//! its arguments; what was heard and what waits in the queue is counted by the
//! caller, so nothing is remembered that a restart could lose.

use std::collections::HashSet;

use chrono::{DateTime, Datelike, Local, NaiveDate, NaiveTime, TimeDelta, TimeZone, Timelike, Utc};
use uuid::Uuid;

use super::models::{AdBreak, CampaignSettings};

/// How late a break may still come after its time, e.g. after a station start.
const GRACE: TimeDelta = TimeDelta::minutes(2);
const DAY_SECONDS: f64 = 86_400.0;
/// Keeps a play that is due exactly now from being late by a rounding error.
const ROUNDING: f64 = 1e-9;

/// The hours of a day. An end before the start leaves out the time between.
type Window = Option<(NaiveTime, NaiveTime)>;

fn on_day(days: &[i16], date: NaiveDate) -> bool {
    days.is_empty() || days.contains(&(date.weekday().num_days_from_monday() as i16))
}

fn is_open(window: Window, at: NaiveTime) -> bool {
    match window {
        None => true,
        Some((start, end)) if start < end => (start..end).contains(&at),
        Some((start, end)) => at >= start || at < end,
    }
}

/// The share of the open hours of a day that is over at `at`, 0 to 1.
fn passed_share(window: Window, at: NaiveTime) -> f64 {
    let seconds = |time: NaiveTime| f64::from(time.num_seconds_from_midnight());
    let parts = match window {
        None => [(0.0, DAY_SECONDS), (0.0, 0.0)],
        Some((start, end)) if start < end => [(seconds(start), seconds(end)), (0.0, 0.0)],
        Some((start, end)) => [(0.0, seconds(end)), (seconds(start), DAY_SECONDS)],
    };
    let at = seconds(at);
    let passed: f64 = parts.iter().map(|(from, until)| (at.min(*until) - from).max(0.0)).sum();
    let open: f64 = parts.iter().map(|(from, until)| until - from).sum();
    passed / open
}

/// How often a campaign has to be heard on `day`. `aired_before` counts its
/// plays on earlier days.
pub(super) fn planned(settings: &CampaignSettings, created_on: NaiveDate, day: NaiveDate, aired_before: i64) -> i64 {
    let runs = settings.enabled && (settings.starts_on.max(created_on)..=settings.ends_on).contains(&day) && on_day(&settings.days, day);
    if !runs {
        return 0;
    }
    let per_day = i64::from(settings.plays_per_day);
    settings
        .total_plays
        .map_or(per_day, |total| per_day.min((i64::from(total) - aired_before).max(0)))
}

/// Whether a campaign may be heard at this moment, as far as its settings say.
pub(super) fn may_air(settings: &CampaignSettings, at: DateTime<Local>) -> bool {
    planned(settings, NaiveDate::MIN, at.date_naive(), 0) > 0 && is_open(settings.window(), at.time())
}

impl AdBreak {
    /// When the break is due if it can begin at `until`, the end of what
    /// plays. Several times that passed at once make one break.
    pub(super) fn due(&self, now: DateTime<Local>, until: DateTime<Local>) -> Option<DateTime<Utc>> {
        let settings = &self.settings;
        if let Some(minutes) = settings.every_minutes {
            let is_due = until >= self.last_fired_at + TimeDelta::minutes(minutes.into()) && on_day(&settings.days, until.date_naive());
            return is_due.then(|| until.to_utc());
        }
        let earliest = now - GRACE;
        earliest
            .date_naive()
            .iter_days()
            .take_while(|date| *date <= until.date_naive())
            .filter(|date| on_day(&settings.days, *date))
            .flat_map(|date| {
                let times = settings.times.iter();
                times.filter_map(move |time| Local.from_local_datetime(&date.and_time(*time)).earliest())
            })
            .filter(|at| *at >= earliest && *at <= until && *at > self.last_fired_at)
            .max()
            .map(|at| at.to_utc())
    }

    /// The times at which it will come again on the same day.
    pub(super) fn later(&self, after: DateTime<Local>) -> Vec<NaiveTime> {
        let settings = &self.settings;
        if !on_day(&settings.days, after.date_naive()) {
            return Vec::new();
        }
        match settings.every_minutes {
            Some(minutes) => {
                let pause = TimeDelta::minutes(minutes.max(1).into());
                std::iter::successors(Some(after + pause), |at| Some(*at + pause))
                    .take_while(|at| at.date_naive() == after.date_naive())
                    .map(|at| at.time())
                    .collect()
            }
            None => settings.times.iter().copied().filter(|time| *time > after.time()).collect(),
        }
    }
}

/// A campaign that wants to be in a break.
#[derive(Debug, Clone)]
pub(super) struct Contender {
    pub id: Uuid,
    pub advertiser: String,
    pub window: Window,
    /// Plays for this day.
    pub planned: i64,
    /// Plays that were heard on this day or still wait in the queue.
    pub committed: i64,
    pub spots: Vec<Spot>,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Spot {
    pub id: Uuid,
    pub duration_ms: i32,
    pub weight: i32,
    pub in_last_break: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Pick {
    pub campaign_id: Uuid,
    pub spot_id: Uuid,
    pub duration_ms: i32,
}

impl Contender {
    /// How far the campaign is behind its plan at `at`, as a share of the
    /// day's plays. `None` when it has no play due: the plays are spread evenly
    /// over its hours. `later` are the breaks still to come on this day; when
    /// they are too few for what is owed, nothing waits for its time.
    fn behind(&self, at: NaiveTime, later: &[NaiveTime]) -> Option<f64> {
        let owed = self.planned - self.committed;
        if owed <= 0 || !is_open(self.window, at) {
            return None;
        }
        let share = passed_share(self.window, at);
        let is_due = self.committed as f64 <= share * self.planned as f64 + ROUNDING;
        let chances = later.iter().filter(|time| is_open(self.window, **time)).count() as i64;
        (is_due || owed > chances).then_some(share - self.committed as f64 / self.planned as f64)
    }
}

/// Fills a break that begins at `at` with at most `budget_ms` of spots.
///
/// The campaigns furthest behind come first, one spot for each advertiser. A
/// spot of the break before is only repeated in time that nothing else fills.
/// `draw(n)` gives a random number below `n`.
pub(super) fn fill(
    contenders: &[Contender],
    at: NaiveTime,
    later: &[NaiveTime],
    mut budget_ms: i64,
    mut draw: impl FnMut(u32) -> u32,
) -> Vec<Pick> {
    let mut owing: Vec<(f64, &Contender)> = contenders
        .iter()
        .filter_map(|contender| Some((contender.behind(at, later)?, contender)))
        .collect();
    owing.sort_by(|(a, first), (b, second)| b.total_cmp(a).then_with(|| first.id.cmp(&second.id)));

    let mut picks = Vec::new();
    let mut advertisers = HashSet::new();
    for repeated in [false, true] {
        for (_, contender) in &owing {
            let advertiser = contender.advertiser.trim().to_lowercase();
            if advertisers.contains(&advertiser) {
                continue;
            }
            let fits = |spot: &&Spot| spot.in_last_break == repeated && i64::from(spot.duration_ms) <= budget_ms;
            let fitting: Vec<&Spot> = contender.spots.iter().filter(fits).collect();
            let Some(spot) = choose(&fitting, &mut draw) else {
                continue;
            };
            budget_ms -= i64::from(spot.duration_ms);
            advertisers.insert(advertiser);
            picks.push(Pick {
                campaign_id: contender.id,
                spot_id: spot.id,
                duration_ms: spot.duration_ms,
            });
        }
    }
    picks
}

/// A random spot; one of twice the weight comes twice as often.
fn choose<'a>(spots: &[&'a Spot], draw: &mut impl FnMut(u32) -> u32) -> Option<&'a Spot> {
    let weight = |spot: &Spot| u32::try_from(spot.weight).unwrap_or(0).max(1);
    let total: u32 = spots.iter().map(|spot| weight(spot)).sum();
    if total == 0 {
        return None;
    }
    let mut ticket = draw(total);
    spots.iter().copied().find(|spot| {
        let hit = ticket < weight(spot);
        ticket = ticket.saturating_sub(weight(spot));
        hit
    })
}

#[cfg(test)]
mod tests {
    use super::super::models::BreakSettings;
    use super::*;

    fn time(hour: u32, minute: u32) -> NaiveTime {
        NaiveTime::from_hms_opt(hour, minute, 0).unwrap()
    }

    /// 2026-12-26 is a Saturday.
    fn at(hour: u32, minute: u32) -> DateTime<Local> {
        Local.with_ymd_and_hms(2026, 12, 26, hour, minute, 0).unwrap()
    }

    fn date(day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 12, day).unwrap()
    }

    fn contender(id: u128, planned: i64, spots: usize) -> Contender {
        let spot = |index: usize| Spot {
            id: Uuid::from_u128(id * 100 + index as u128),
            duration_ms: 30_000,
            weight: 1,
            in_last_break: false,
        };
        Contender {
            id: Uuid::from_u128(id),
            advertiser: format!("Advertiser {id}"),
            window: None,
            planned,
            committed: 0,
            spots: (0..spots).map(spot).collect(),
        }
    }

    fn campaigns(picks: &[Pick]) -> Vec<u128> {
        picks.iter().map(|pick| pick.campaign_id.as_u128()).collect()
    }

    /// Runs a day with a break at each of the times and returns when the
    /// campaigns were heard. A break in `lost` is not heard.
    fn run_day(contenders: &mut [Contender], times: &[NaiveTime], budget_ms: i64, lost: &[NaiveTime]) -> Vec<(NaiveTime, Vec<u128>)> {
        let mut heard = Vec::new();
        for (index, &at) in times.iter().enumerate() {
            let picks = fill(contenders, at, &times[index + 1..], budget_ms, |_| 0);
            for contender in contenders.iter_mut() {
                let own: Vec<&Pick> = picks.iter().filter(|pick| pick.campaign_id == contender.id).collect();
                for spot in &mut contender.spots {
                    spot.in_last_break = own.iter().any(|pick| pick.spot_id == spot.id);
                }
                if !lost.contains(&at) {
                    contender.committed += own.len() as i64;
                }
            }
            if !picks.is_empty() && !lost.contains(&at) {
                heard.push((at, campaigns(&picks)));
            }
        }
        heard
    }

    fn hourly() -> Vec<NaiveTime> {
        (0..24).map(|hour| time(hour, 0)).collect()
    }

    fn hours(heard: &[(NaiveTime, Vec<u128>)], id: u128) -> Vec<u32> {
        let with_it = heard.iter().filter(|(_, campaigns)| campaigns.contains(&id));
        with_it.map(|(at, _)| at.hour()).collect()
    }

    #[test]
    fn plays_are_spread_evenly_over_the_hours_of_a_campaign() {
        let heard = run_day(&mut [contender(1, 4, 1)], &hourly(), 60_000, &[]);
        assert_eq!(hours(&heard, 1), [0, 6, 12, 18]);

        let mut daytime = contender(1, 4, 1);
        daytime.window = Some((time(8, 0), time(20, 0)));
        let heard = run_day(&mut [daytime.clone()], &hourly(), 60_000, &[]);
        assert_eq!(hours(&heard, 1), [8, 11, 14, 17]);

        // The hours that are over at midnight belong to the evening before.
        daytime.window = Some((time(22, 0), time(2, 0)));
        let heard = run_day(&mut [daytime], &hourly(), 60_000, &[]);
        assert_eq!(hours(&heard, 1), [0, 1, 22, 23]);
    }

    #[test]
    fn a_lost_play_is_made_up_in_the_next_breaks() {
        let lost = [time(6, 0), time(7, 0)];
        let heard = run_day(&mut [contender(1, 4, 2)], &hourly(), 60_000, &lost);
        assert_eq!(hours(&heard, 1), [0, 8, 12, 18]);

        // A show until the afternoon.
        let lost: Vec<NaiveTime> = (0..15).map(|hour| time(hour, 0)).collect();
        let heard = run_day(&mut [contender(1, 4, 2)], &hourly(), 60_000, &lost);
        assert_eq!(hours(&heard, 1), [15, 16, 17, 18]);
    }

    #[test]
    fn plays_do_not_wait_when_few_breaks_are_left() {
        let morning = [time(6, 0), time(7, 0), time(8, 0), time(9, 0)];
        let heard = run_day(&mut [contender(1, 4, 1)], &morning, 60_000, &[]);
        assert_eq!(hours(&heard, 1), [6, 7, 8, 9]);
        // Breaks outside of its hours are no chance.
        let times = [time(6, 0), time(6, 30), time(7, 0), time(10, 0)];
        let mut early = contender(1, 3, 1);
        early.window = Some((time(6, 0), time(9, 0)));
        let heard = run_day(&mut [early], &times, 60_000, &[]);
        assert_eq!(hours(&heard, 1), [6, 6, 7]);
    }

    #[test]
    fn the_campaign_furthest_behind_comes_first() {
        let mut contenders = [contender(1, 10, 1), contender(2, 10, 1), contender(3, 100, 1)];
        contenders[0].committed = 4;
        contenders[1].committed = 2;
        contenders[2].committed = 45;
        assert_eq!(campaigns(&fill(&contenders, time(12, 0), &hourly(), 90_000, |_| 0)), [2, 1, 3]);
        assert_eq!(campaigns(&fill(&contenders, time(12, 0), &hourly(), 30_000, |_| 0)), [2]);
    }

    #[test]
    fn a_break_has_one_spot_of_each_advertiser() {
        let mut contenders = [contender(1, 10, 3), contender(2, 10, 3), contender(3, 10, 3)];
        contenders[0].advertiser = "Acme".into();
        contenders[1].advertiser = " ACME ".into();
        let picks = fill(&contenders, time(12, 0), &[], 600_000, |_| 0);
        assert_eq!(campaigns(&picks), [1, 3]);
    }

    #[test]
    fn a_spot_is_not_repeated_in_the_next_break_while_there_is_another() {
        let mut one = contender(1, 24, 2);
        one.spots[0].in_last_break = true;
        for ticket in [0, 1] {
            let picks = fill(&[one.clone()], time(12, 0), &hourly(), 60_000, |total| ticket.min(total - 1));
            assert_eq!(picks[0].spot_id, one.spots[1].id);
        }
        // Another campaign goes before a repetition, even one less behind.
        one.spots.truncate(1);
        let mut other = contender(2, 24, 1);
        other.committed = 10;
        let both = [one, other];
        assert_eq!(campaigns(&fill(&both, time(12, 0), &hourly(), 30_000, |_| 0)), [2]);
        assert_eq!(campaigns(&fill(&both, time(12, 0), &hourly(), 60_000, |_| 0)), [2, 1]);
        assert_eq!(campaigns(&fill(&both[..1], time(12, 0), &hourly(), 60_000, |_| 0)), [1]);
    }

    #[test]
    fn a_break_is_never_longer_than_its_maximum() {
        let mut contenders = [contender(1, 10, 1), contender(2, 9, 1), contender(3, 8, 2)];
        contenders[0].spots[0].duration_ms = 40_000;
        contenders[1].spots[0].duration_ms = 25_000;
        contenders[2].spots[0].duration_ms = 20_001;
        contenders[2].spots[1].duration_ms = 20_000;
        // The second one does not fit any more, but a shorter one does.
        let picks = fill(&contenders, time(12, 0), &[], 60_000, |_| 0);
        assert_eq!(campaigns(&picks), [1, 3]);
        assert_eq!(picks[1].spot_id, contenders[2].spots[1].id);
        assert!(picks.iter().map(|pick| i64::from(pick.duration_ms)).sum::<i64>() <= 60_000);
        assert!(fill(&contenders, time(12, 0), &[], 19_999, |_| 0).is_empty());
        assert!(fill(&contenders, time(12, 0), &[], -5_000, |_| 0).is_empty());
    }

    #[test]
    fn spots_are_chosen_by_weight() {
        let mut campaign = contender(1, 10, 3);
        campaign.spots[1].weight = 3;
        let chosen: Vec<u128> = (0..5)
            .map(|ticket| {
                let picks = fill(&[campaign.clone()], time(12, 0), &[], 60_000, |total| {
                    assert_eq!(total, 5);
                    ticket
                });
                picks[0].spot_id.as_u128() - 100
            })
            .collect();
        assert_eq!(chosen, [0, 1, 1, 1, 2]);
    }

    #[test]
    fn nothing_to_play_leaves_a_break_empty() {
        let done = Contender {
            committed: 4,
            ..contender(1, 4, 1)
        };
        let not_today = contender(2, 0, 1);
        let without_spots = contender(3, 4, 0);
        let closed = Contender {
            window: Some((time(14, 0), time(16, 0))),
            ..contender(4, 4, 1)
        };
        let early = Contender {
            committed: 3,
            ..contender(5, 4, 1)
        };
        assert!(fill(&[], time(12, 0), &[], 60_000, |_| 0).is_empty());
        let contenders = [done, not_today, without_spots, closed, early];
        assert!(fill(&contenders, time(12, 0), &hourly(), 60_000, |_| 0).is_empty());
    }

    fn settings() -> CampaignSettings {
        CampaignSettings {
            name: "Spring".into(),
            advertiser: "Acme".into(),
            enabled: true,
            starts_on: date(21),
            ends_on: date(31),
            plays_per_day: 10,
            days: Vec::new(),
            window_start: None,
            window_end: None,
            total_plays: None,
        }
    }

    #[test]
    fn a_day_is_planned_by_dates_weekdays_and_the_total() {
        let campaign = settings();
        let created = date(1);
        for (day, plays) in [(20, 0), (21, 10), (31, 10)] {
            assert_eq!(planned(&campaign, created, date(day), 0), plays, "day {day}");
        }
        assert_eq!(planned(&campaign, date(25), date(24), 0), 0, "it did not exist yet");

        let limited = CampaignSettings {
            total_plays: Some(25),
            ..campaign.clone()
        };
        for (aired, plays) in [(0, 10), (15, 10), (20, 5), (25, 0), (27, 0)] {
            assert_eq!(planned(&limited, created, date(24), aired), plays, "{aired} plays before");
        }
        let weekend = CampaignSettings {
            days: vec![5, 6],
            ..campaign.clone()
        };
        assert_eq!(planned(&weekend, created, date(25), 0), 0);
        assert_eq!(planned(&weekend, created, date(26), 0), 10);
        let paused = CampaignSettings {
            enabled: false,
            ..campaign
        };
        assert_eq!(planned(&paused, created, date(26), 0), 0);
    }

    #[test]
    fn the_total_ends_a_campaign_within_a_day() {
        let limited = CampaignSettings {
            total_plays: Some(12),
            ..settings()
        };
        let mut last_day = contender(1, planned(&limited, date(1), date(22), 10), 1);
        assert_eq!(run_day(std::slice::from_mut(&mut last_day), &hourly(), 60_000, &[]).len(), 2);
    }

    fn ad_break(times: &[NaiveTime], every_minutes: Option<i32>) -> AdBreak {
        AdBreak {
            id: Uuid::new_v4(),
            station_id: Uuid::nil(),
            settings: BreakSettings {
                name: String::new(),
                enabled: true,
                times: times.to_vec(),
                every_minutes,
                days: Vec::new(),
                max_seconds: 120,
                opening_set_id: None,
                opening_template_id: None,
                closing_template_id: None,
                closing_set_id: None,
            },
            last_fired_at: at(8, 0).to_utc(),
            created_at: at(8, 0).to_utc(),
            updated_at: at(8, 0).to_utc(),
        }
    }

    #[test]
    fn a_break_at_fixed_times_is_due_once_behind_the_song_of_that_time() {
        let mut news = ad_break(&[time(12, 0), time(12, 1), time(18, 0)], None);
        assert_eq!(news.due(at(11, 50), at(11, 59)), None);
        assert_eq!(news.due(at(11, 58), at(12, 0)), Some(at(12, 0).to_utc()));
        assert_eq!(news.due(at(11, 58), at(12, 3)), Some(at(12, 1).to_utc()), "one break for both");
        news.last_fired_at = at(12, 1).to_utc();
        assert_eq!(news.due(at(12, 0), at(12, 3)), None);
        // Nobody wants the break of six o'clock at ten past.
        assert_eq!(news.due(at(18, 10), at(18, 13)), None);
        // Over midnight.
        news.settings.times = vec![time(0, 0)];
        assert_eq!(
            news.due(at(23, 58), at(23, 58) + TimeDelta::minutes(4)),
            Some((at(23, 58) + TimeDelta::minutes(2)).to_utc())
        );
        news.settings.days = vec![5];
        assert_eq!(news.due(at(23, 58), at(23, 58) + TimeDelta::minutes(4)), None, "Sunday has begun");
    }

    #[test]
    fn a_break_in_intervals_counts_from_the_last_one() {
        let mut every_half_hour = ad_break(&[], Some(30));
        assert_eq!(every_half_hour.due(at(8, 25), at(8, 29)), None);
        assert_eq!(every_half_hour.due(at(8, 25), at(8, 31)), Some(at(8, 31).to_utc()));
        every_half_hour.settings.days = vec![0];
        assert_eq!(every_half_hour.due(at(8, 25), at(8, 31)), None);
    }

    #[test]
    fn the_breaks_to_come_end_with_the_day() {
        let news = ad_break(&[time(6, 0), time(12, 0), time(18, 0)], None);
        assert_eq!(news.later(at(12, 0)), [time(18, 0)]);
        assert_eq!(ad_break(&[], Some(45)).later(at(22, 0)), [time(22, 45), time(23, 30)]);
        let mut sundays = news;
        sundays.settings.days = vec![6];
        assert!(sundays.later(at(5, 0)).is_empty());
    }
}
