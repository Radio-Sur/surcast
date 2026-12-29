//! Fits the times of playlists together. In AzuraCast several can be on at
//! once, in Surcast only one: who comes first keeps the time, the others keep
//! what is left of theirs.
//!
//! Every time is looked at once for each day of the week it begins on, in
//! minutes after the midnight before it, and with the weeks it takes place in.

use std::collections::{HashMap, HashSet};

use chrono::{Datelike, Days, NaiveDate, NaiveTime, TimeDelta, Timelike};

use super::super::source::ScheduleItem;
use crate::scheduling::models::{Recurrence, RecurrenceType};

const DAY: i64 = 24 * 60;
/// How long something is on whose start and end are the same.
const ONCE: i64 = 15;
/// Shorter rests are not worth a slot.
const SHORTEST: i64 = 5;
/// Dates that a weekly slot may be left out on before it is cut in parts.
const MAX_EXCLUDED: i64 = 400;
/// More weeks than there will be.
const ALWAYS: i64 = 1 << 40;

/// Slots and events with the owner they are for.
#[derive(Debug, Default)]
pub(super) struct Timetable {
    pub slots: Vec<(Owner, WeeklySlot)>,
    pub events: Vec<(Owner, DatedEvent)>,
    /// How many times of each playlist had to make room, once for each day of the
    /// week.
    pub cut: HashMap<i64, u64>,
    /// Playlists with a time of which more than one part is left.
    pub split: HashSet<i64>,
}

#[derive(Debug, PartialEq, Eq)]
pub(in crate::azuracast) struct WeeklySlot {
    pub day_of_week: i16,
    pub start_time: NaiveTime,
    pub end_time: NaiveTime,
    pub excluded_dates: Vec<NaiveDate>,
}

#[derive(Debug, PartialEq, Eq)]
pub(in crate::azuracast) struct DatedEvent {
    pub start_date: NaiveDate,
    pub start_time: NaiveTime,
    pub end_time: NaiveTime,
    pub recurrence: Recurrence,
}

/// The first date from `today` on that the item begins on. `None` when all of
/// them are in the past, or there never was one.
pub(super) fn next_date(item: &ScheduleItem, today: NaiveDate) -> Option<NaiveDate> {
    let from = item.start_date.map_or(today, |date| date.max(today));
    from.iter_days()
        .take(7)
        .find(|date| days(item).contains(&weekday(*date)))
        .filter(|date| item.end_date.is_none_or(|end| *date <= end))
}

/// When the item ends, which is never when it starts.
pub(super) fn end_of(item: &ScheduleItem) -> NaiveTime {
    time(minutes(item.start) + length(item))
}

/// Who a time is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Owner {
    pub playlist: i64,
    /// See [`ScheduleItem::restarts`].
    pub restarts: bool,
}

/// Has no playlist: only keeps others away.
const NOBODY: Owner = Owner {
    playlist: -1,
    restarts: false,
};

/// A time at which a playlist should be on.
pub(super) struct Wish<'a> {
    pub playlist: i64,
    pub item: &'a ScheduleItem,
    pub rank: Rank,
}

/// The first one comes before all others, whatever their dates.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Rank {
    Show,
    /// Part of a program that is on whenever there is no show.
    Background,
    /// Has nothing to play.
    Empty,
}

/// Fits the times of playlists together, within a rank the most important one
/// first. Times that take place on some dates only come before weekly ones of
/// their rank, which leave out these dates. `covers` are times at which a playlist must not be on, whether
/// something else is or not.
pub(super) fn fit(mut wishes: Vec<Wish<'_>>, covers: &HashMap<i64, Vec<ScheduleItem>>, today: NaiveDate) -> Timetable {
    let mut fitting = Fitting::new(today, MAX_EXCLUDED);
    let covers: HashMap<i64, Vec<Claim>> = covers.iter().map(|(id, items)| (*id, fitting.calendar.covers(items))).collect();
    wishes.sort_by_key(|wish| (wish.rank, !is_special(wish.item, today)));
    for Wish { playlist, item, .. } in wishes {
        let owner = Owner {
            playlist,
            restarts: item.restarts,
        };
        let covers = covers.get(&playlist).map(Vec::as_slice).unwrap_or_default();
        for claim in fitting.calendar.claims(owner, item) {
            fitting.place(claim, covers);
        }
    }
    let Fitting { runs, mut timetable, .. } = fitting;
    timetable.events = join(runs);
    timetable
}

/// What is left of an item outside of other times.
pub(super) fn outside(item: &ScheduleItem, others: &[ScheduleItem], today: NaiveDate) -> Vec<ScheduleItem> {
    // An item has no dates that it is left out on.
    let mut fitting = Fitting::new(today, 0);
    let covers = fitting.calendar.covers(others);
    let owner = Owner {
        playlist: 0,
        restarts: item.restarts,
    };
    for claim in fitting.calendar.claims(owner, item) {
        fitting.place(claim, &covers);
    }
    let Fitting { runs, timetable, .. } = fitting;
    if timetable.cut.is_empty() {
        return vec![item.clone()];
    }

    let mut left: Vec<ScheduleItem> = Vec::new();
    for (_, slot) in timetable.slots {
        let same = |other: &&mut ScheduleItem| (other.start, other.end) == (slot.start_time, slot.end_time);
        match left.iter_mut().find(same) {
            Some(other) => other.days.push(slot.day_of_week),
            None => left.push(ScheduleItem {
                start: slot.start_time,
                end: slot.end_time,
                days: vec![slot.day_of_week],
                ..item.clone()
            }),
        }
    }
    for (_, event) in join(runs) {
        let Recurrence {
            recurrence_type,
            recurrence_days,
            recurrence_end_date,
            ..
        } = event.recurrence;
        let days = recurrence_days.unwrap_or_default();
        left.push(ScheduleItem {
            start: event.start_time,
            end: event.end_time,
            start_date: Some(event.start_date),
            end_date: if recurrence_type == RecurrenceType::None {
                Some(event.start_date)
            } else {
                recurrence_end_date
            },
            days: days.split(',').filter_map(|day| day.parse().ok()).collect(),
            ..item.clone()
        });
    }
    for part in &mut left {
        part.days.sort_unstable();
    }
    if item.start == item.end {
        // Something that comes once does so at its start.
        left.retain(|part| part.start == item.start);
        left.iter_mut().for_each(|part| part.end = part.start);
    }
    left
}

/// Whether the item takes place on few enough dates to leave them out of a
/// weekly slot.
fn is_special(item: &ScheduleItem, today: NaiveDate) -> bool {
    let from = item.start_date.map_or(today, |date| date.max(today));
    item.end_date.is_some_and(|end| (end - from).num_days() / 7 < MAX_EXCLUDED)
}

fn days(item: &ScheduleItem) -> Vec<i64> {
    if item.days.is_empty() {
        return (0..7).collect();
    }
    item.days
        .iter()
        .map(|day| i64::from(*day))
        .filter(|day| (0..7).contains(day))
        .collect()
}

fn weekday(date: NaiveDate) -> i64 {
    date.weekday().num_days_from_monday().into()
}

fn minutes(time: NaiveTime) -> i64 {
    i64::from(time.num_seconds_from_midnight() / 60)
}

fn time(minutes: i64) -> NaiveTime {
    NaiveTime::MIN + TimeDelta::minutes(minutes)
}

fn length(item: &ScheduleItem) -> i64 {
    match (minutes(item.end) - minutes(item.start)).rem_euclid(DAY) {
        0 => ONCE,
        length => length,
    }
}

/// Counts the weeks of each day of the week from yesterday on: a night can
/// have begun then.
#[derive(Clone, Copy)]
struct Calendar {
    today: NaiveDate,
    yesterday: NaiveDate,
}

impl Calendar {
    fn new(today: NaiveDate) -> Self {
        Self {
            today,
            yesterday: today - Days::new(1),
        }
    }

    fn date(self, weekday: i64, week: i64) -> NaiveDate {
        self.yesterday + TimeDelta::days(self.first(weekday) + 7 * week)
    }

    /// Days from yesterday to the date in week 0.
    fn first(self, day: i64) -> i64 {
        (day - weekday(self.yesterday)).rem_euclid(7)
    }

    /// The first week whose date is not before `date`.
    fn week_from(self, weekday: i64, date: NaiveDate) -> i64 {
        ((date - self.yesterday).num_days() - self.first(weekday) + 6).div_euclid(7)
    }

    fn weeks(self, item: &ScheduleItem, weekday: i64) -> Weeks {
        if item.start_date.is_none() && item.end_date.is_none() {
            return Weeks::ALL;
        }
        let from = item.start_date.map_or(self.today, |date| date.max(self.today));
        Weeks {
            from: self.week_from(weekday, from),
            until: item.end_date.map_or(ALWAYS, |end| self.week_from(weekday, end + Days::new(1))),
        }
    }

    /// The times of the item, one for each day of the week.
    fn claims(self, owner: Owner, item: &ScheduleItem) -> Vec<Claim> {
        let start = minutes(item.start);
        let span = Span {
            from: start,
            until: start + length(item),
        };
        days(item)
            .into_iter()
            .map(|weekday| Claim {
                owner,
                weekday,
                span,
                weeks: self.weeks(item, weekday),
            })
            .filter(|claim| !claim.weeks.is_empty())
            .collect()
    }

    fn covers(self, items: &[ScheduleItem]) -> Vec<Claim> {
        items.iter().flat_map(|item| self.claims(NOBODY, item)).collect()
    }
}

/// `until` is not included.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Weeks {
    from: i64,
    until: i64,
}

impl Weeks {
    const ALL: Self = Self {
        from: -ALWAYS,
        until: ALWAYS,
    };

    fn is_empty(self) -> bool {
        self.from >= self.until
    }

    fn contains(self, other: Self) -> bool {
        self.from <= other.from && other.until <= self.until
    }

    fn within(self, other: Self) -> Self {
        Self {
            from: self.from.max(other.from),
            until: self.until.min(other.until),
        }
    }

    fn moved(self, by: i64) -> Self {
        let moved = |week: i64| if week.abs() == ALWAYS { week } else { week + by };
        Self {
            from: moved(self.from),
            until: moved(self.until),
        }
    }
}

/// Minutes after the midnight before it. `until` is not included.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Span {
    from: i64,
    until: i64,
}

impl Span {
    fn overlaps(self, other: Self) -> bool {
        self.from < other.until && other.from < self.until
    }

    /// What is left of it. It may be short only when nothing is taken away.
    fn without(self, taken: &[Self]) -> Vec<Self> {
        let mut left = vec![self];
        for other in taken {
            left = left
                .into_iter()
                .flat_map(|span| {
                    let before = Self {
                        until: span.until.min(other.from),
                        ..span
                    };
                    let after = Self {
                        from: span.from.max(other.until),
                        ..span
                    };
                    [before, after]
                })
                .filter(|span| span.from < span.until)
                .collect();
        }
        left.retain(|span| *span == self || span.until - span.from >= SHORTEST);
        left
    }
}

/// A time that has its owner.
#[derive(Clone, Copy)]
struct Claim {
    owner: Owner,
    weekday: i64,
    span: Span,
    weeks: Weeks,
}

impl Claim {
    /// The same time, counted like those that begin on `weekday`. `None` when
    /// they are too far apart to meet: nothing lasts longer than a day.
    fn seen_from(self, calendar: Calendar, weekday: i64) -> Option<Self> {
        let days = match (self.weekday - weekday).rem_euclid(7) {
            6 => -1,
            days @ (0 | 1) => days,
            _ => return None,
        };
        let weeks = (calendar.first(self.weekday) - calendar.first(weekday) - days) / 7;
        Some(Self {
            weekday,
            span: Span {
                from: self.span.from + days * DAY,
                until: self.span.until + days * DAY,
            },
            weeks: self.weeks.moved(weeks),
            ..self
        })
    }
}

/// An event on one day of the week.
#[derive(Clone, Copy)]
struct Run {
    owner: Owner,
    start: i64,
    length: i64,
    weekday: i64,
    first: NaiveDate,
    /// `None`: it never ends.
    last: Option<NaiveDate>,
}

struct Fitting {
    calendar: Calendar,
    /// Dates that one weekly slot may be left out on.
    max_excluded: i64,
    claims: Vec<Claim>,
    runs: Vec<Run>,
    timetable: Timetable,
}

impl Fitting {
    fn new(today: NaiveDate, max_excluded: i64) -> Self {
        Self {
            calendar: Calendar::new(today),
            max_excluded,
            claims: Vec::new(),
            runs: Vec::new(),
            timetable: Timetable::default(),
        }
    }

    fn place(&mut self, whole: Claim, covers: &[Claim]) {
        let Claim { owner, weekday, weeks, .. } = whole;
        let calendar = self.calendar;
        let rivals: Vec<Claim> = covers
            .iter()
            .chain(&self.claims)
            .filter_map(|claim| claim.seen_from(calendar, weekday))
            .filter(|claim| claim.span.overlaps(whole.span) && !claim.weeks.within(weeks).is_empty())
            .collect();
        if rivals.iter().any(|claim| claim.owner.playlist != owner.playlist) {
            *self.timetable.cut.entry(owner.playlist).or_default() += 1;
        }

        let (always, sometimes): (Vec<Claim>, Vec<Claim>) = rivals.into_iter().partition(|claim| claim.weeks.contains(weeks));
        let taken: Vec<Span> = always.iter().map(|claim| claim.span).collect();
        let left = whole.span.without(&taken);
        if left.len() > 1 {
            self.timetable.split.insert(owner.playlist);
        }
        for span in left {
            self.save(Claim { span, ..whole }, &sometimes);
        }
    }

    /// Turns a claim into a slot or into events, without the times that belong
    /// to `rivals` in some of its weeks. The claim holds from now on.
    fn save(&mut self, claim: Claim, rivals: &[Claim]) {
        let Claim { span, weeks, .. } = claim;
        let rivals: Vec<Claim> = rivals.iter().filter(|rival| rival.span.overlaps(span)).copied().collect();
        // In the weeks between two of these it is always the same.
        let mut turns = vec![weeks.from, weeks.until];
        for rival in &rivals {
            let common = rival.weeks.within(weeks);
            turns.extend([common.from, common.until]);
        }
        turns.sort_unstable();
        turns.dedup();
        let mut parts: Vec<(Weeks, Vec<Span>)> = Vec::new();
        for turn in turns.windows(2) {
            let during = Weeks {
                from: turn[0],
                until: turn[1],
            };
            let taken: Vec<Span> = rivals
                .iter()
                .filter(|rival| rival.weeks.contains(during))
                .map(|rival| rival.span)
                .collect();
            let left = span.without(&taken);
            if left.len() > 1 {
                self.timetable.split.insert(claim.owner.playlist);
            }
            match parts.last_mut() {
                Some((weeks, spans)) if *spans == left => weeks.until = during.until,
                _ => parts.push((during, left)),
            }
        }

        if weeks == Weeks::ALL {
            let changed: Vec<_> = parts.iter().filter(|(_, left)| *left != [span]).cloned().collect();
            let excluded: i64 = changed.iter().map(|(weeks, _)| weeks.until - weeks.from).sum();
            if excluded <= self.max_excluded {
                let begins = |week| self.calendar.date(claim.weekday, week) + TimeDelta::days(span.from / DAY);
                let excluded_dates = changed.iter().flat_map(|(weeks, _)| weeks.from..weeks.until).map(begins).collect();
                let slot = WeeklySlot {
                    day_of_week: ((claim.weekday + span.from / DAY) % 7) as i16,
                    start_time: time(span.from),
                    end_time: time(span.until),
                    excluded_dates,
                };
                self.timetable.slots.push((claim.owner, slot));
                // Surcast does not let another one use the dates it is left
                // out on.
                self.claims.push(claim);
                parts = changed;
            }
        }
        for (weeks, left) in parts {
            for span in left {
                let part = Claim { span, weeks, ..claim };
                self.claims.push(part);
                self.add_run(part);
            }
        }
    }

    fn add_run(&mut self, claim: Claim) {
        let Claim {
            owner,
            weekday,
            span,
            weeks,
        } = claim;
        let from = weeks.from.max(self.calendar.week_from(weekday, self.calendar.today));
        if from >= weeks.until {
            return;
        }
        // What is left of a night can begin after midnight.
        let days = span.from / DAY;
        let begins = |week| self.calendar.date(weekday, week) + TimeDelta::days(days);
        self.runs.push(Run {
            owner,
            start: span.from % DAY,
            length: span.until - span.from,
            weekday: (weekday + days) % 7,
            first: begins(from),
            last: (weeks.until != ALWAYS).then(|| begins(weeks.until - 1)),
        });
    }
}

/// Makes one event of the same time on several days of the week, where one
/// first and one last date fit all of them.
fn join(runs: Vec<Run>) -> Vec<(Owner, DatedEvent)> {
    let mut groups: Vec<Vec<Run>> = Vec::new();
    for run in runs {
        let group = groups.iter_mut().find(|group| {
            let same = |other: &Run| (other.owner, other.start, other.length) == (run.owner, run.start, run.length);
            same(&group[0]) && fits(group, run)
        });
        match group {
            Some(group) => group.push(run),
            None => groups.push(vec![run]),
        }
    }
    groups.iter().map(|group| (group[0].owner, event(group))).collect()
}

/// The first and the last date of several runs.
fn period(runs: impl Iterator<Item = Run> + Clone) -> (Option<NaiveDate>, Option<NaiveDate>) {
    let first = runs.clone().map(|run| run.first).min();
    // `None` is the smallest one, but means the latest.
    let last = if runs.clone().any(|run| run.last.is_none()) {
        None
    } else {
        runs.filter_map(|run| run.last).max()
    };
    (first, last)
}

/// Whether the period of all of them has exactly the dates of each.
fn fits(group: &[Run], run: Run) -> bool {
    let runs = group.iter().copied().chain([run]);
    let (Some(first), last) = period(runs.clone()) else {
        return false;
    };
    runs.clone().all(|run| {
        let begins_later = (run.first - first).num_days() < 7;
        let ends_earlier = match (run.last, last) {
            (Some(ended), Some(last)) => (last - ended).num_days() < 7,
            (None, None) => true,
            _ => false,
        };
        begins_later && ends_earlier
    }) && group.iter().all(|other| other.weekday != run.weekday)
}

fn event(group: &[Run]) -> DatedEvent {
    let run = group[0];
    let (first, last) = period(group.iter().copied());
    let first = first.unwrap_or(run.first);
    let on = |day: i64| group.iter().any(|run| run.weekday == day);
    let days_in_period = first.iter_days().take(7).take_while(|date| last.is_none_or(|last| *date <= last));
    let recurrence_type = if last == Some(first) {
        RecurrenceType::None
    } else if days_in_period.map(weekday).all(on) {
        RecurrenceType::Daily
    } else {
        RecurrenceType::CustomDays
    };
    let recurrence_days = (recurrence_type == RecurrenceType::CustomDays).then(|| {
        let days: Vec<String> = (0..7).filter(|day| on(*day)).map(|day| day.to_string()).collect();
        days.join(",")
    });
    DatedEvent {
        start_date: first,
        start_time: time(run.start),
        end_time: time(run.start + run.length),
        recurrence: Recurrence {
            recurrence_end_date: last.filter(|_| recurrence_type != RecurrenceType::None),
            recurrence_type,
            recurrence_interval: None,
            recurrence_days,
            recurrence_count: None,
        },
    }
}
