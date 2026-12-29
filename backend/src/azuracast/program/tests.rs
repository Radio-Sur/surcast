use chrono::{Datelike, NaiveDateTime};

use super::super::source::{GroupMember, Streamer};
use super::super::testsupport::{playlist, station};
use super::*;
use crate::scheduling::models::{DateLimits, Recurrence, RecurrenceType};
use crate::scheduling::service::{matches_recurrence, Series, WeeklyHours};

const MONDAY: i16 = 0;
const TUESDAY: i16 = 1;
const FRIDAY: i16 = 4;
const SUNDAY: i16 = 6;

fn date(text: &str) -> NaiveDate {
    text.parse().unwrap()
}

fn time(text: &str) -> NaiveTime {
    NaiveTime::parse_from_str(text, "%H:%M").unwrap()
}

/// A Monday.
fn today() -> NaiveDate {
    date("2026-01-05")
}

fn item(start: &str, end: &str, days: &[i16]) -> ScheduleItem {
    ScheduleItem {
        start: time(start),
        end: time(end),
        start_date: None,
        end_date: None,
        days: days.to_vec(),
        loop_once: false,
        restarts: false,
        only_in_groups: false,
    }
}

/// An empty date is no limit.
fn dated(from: &str, until: &str, item: ScheduleItem) -> ScheduleItem {
    let limit = |text: &str| (!text.is_empty()).then(|| date(text));
    ScheduleItem {
        start_date: limit(from),
        end_date: limit(until),
        ..item
    }
}

/// Named after its number, with two songs.
fn songs(id: i64, weight: i32, schedule: Vec<ScheduleItem>) -> Playlist {
    Playlist {
        weight,
        schedule,
        media: vec![1, 2],
        ..playlist(id, &id.to_string())
    }
}

fn jingles(id: i64, kind: PlaylistType, schedule: Vec<ScheduleItem>) -> Playlist {
    Playlist {
        kind,
        is_jingle: true,
        ..songs(id, 3, schedule)
    }
}

/// Plays its members in turn, one song each.
fn group(id: i64, members: &[i64], schedule: Vec<ScheduleItem>) -> Playlist {
    let member = |id: &i64| GroupMember {
        playlist_id: *id,
        count: 1,
        full_cycle: false,
    };
    Playlist {
        source: PlaylistSource::Playlists,
        order: Order::Sequential,
        media: Vec::new(),
        members: members.iter().map(member).collect(),
        ..songs(id, 3, schedule)
    }
}

fn radio(playlists: Vec<Playlist>) -> Station {
    Station {
        playlists,
        ..station(1, "Radio")
    }
}

/// The plan for all playlists, after checking that Surcast would accept it.
fn plan_all(station: &Station) -> Plan<'_> {
    let ids: Vec<i64> = station.playlists.iter().map(|playlist| playlist.id).collect();
    let plan = plan(station, &ids, today());
    check(&plan);
    plan
}

fn check(plan: &Plan<'_>) {
    let hours = |slot: &WeeklySlot| WeeklyHours {
        day_of_week: slot.day_of_week,
        start_time: slot.start_time,
        end_time: slot.end_time,
        holiday_rule: HolidayRule::Any,
    };
    for (index, (_, slot)) in plan.slots.iter().enumerate() {
        assert!(slot.excluded_dates.len() <= 400);
        for (_, other) in &plan.slots[..index] {
            assert!(!hours(slot).overlaps(hours(other)), "{slot:?} {other:?}");
        }
    }
    let limits = DateLimits::default();
    for (index, (_, event)) in plan.events.iter().enumerate() {
        for (_, other) in &plan.events[..index] {
            let [one, two] = [event, other].map(|event| Series {
                start_date: event.start_date,
                start_time: event.start_time,
                end_time: event.end_time,
                recurrence: &event.recurrence,
                limits: &limits,
            });
            assert_eq!(one.first_overlap(&two), None, "{event:?} {other:?}");
        }
    }
    // Surcast does not compare slots with events, but slots would win.
    let mut all: Vec<_> = today()
        .iter_days()
        .take(500)
        .flat_map(|date| beginning_on(plan, date))
        .map(|(_, start, end)| (start, end))
        .collect();
    all.sort_unstable();
    for pair in all.windows(2) {
        assert!(pair[0].1 <= pair[1].0, "{pair:?}");
    }
    for set in &plan.jingle_sets {
        for rule in &set.rules {
            rule.clone().normalize().unwrap();
        }
    }
}

/// Everything that begins on `date`, with its start and end.
fn beginning_on(plan: &Plan<'_>, date: NaiveDate) -> Vec<(i64, NaiveDateTime, NaiveDateTime)> {
    let span = |airing: &Airing, start: NaiveTime, end: NaiveTime| {
        let (AiringProgram::Playlist(id) | AiringProgram::Clock(id)) = airing.program;
        let last = if end > start { date } else { date + Days::new(1) };
        (id, date.and_time(start), last.and_time(end))
    };
    let weekday = date.weekday().num_days_from_monday() as i16;
    let slots = plan
        .slots
        .iter()
        .filter(|(_, slot)| slot.day_of_week == weekday && !slot.excluded_dates.contains(&date))
        .map(|(airing, slot)| span(airing, slot.start_time, slot.end_time));
    let events = plan
        .events
        .iter()
        .filter(|(_, event)| matches_recurrence(date, event.start_date, &event.recurrence))
        .map(|(airing, event)| span(airing, event.start_time, event.end_time));
    slots.chain(events).collect()
}

/// The number of the playlist that is on, 0 for AutoDJ.
fn on_air(plan: &Plan<'_>, at: &str) -> i64 {
    let at = NaiveDateTime::parse_from_str(at, "%Y-%m-%d %H:%M").unwrap();
    [at.date() - Days::new(1), at.date()]
        .into_iter()
        .flat_map(|date| beginning_on(plan, date))
        .find(|(_, start, end)| *start <= at && at < *end)
        .map_or(0, |(id, ..)| id)
}

/// Slots as `playlist day start-end`.
fn slots(plan: &Plan<'_>) -> Vec<String> {
    let mut slots: Vec<String> = plan
        .slots
        .iter()
        .map(|(airing, slot)| {
            let (start, end) = (slot.start_time.format("%H:%M"), slot.end_time.format("%H:%M"));
            format!("{} {} {start}-{end}", airing.name, slot.day_of_week)
        })
        .collect();
    slots.sort_unstable();
    slots
}

/// Notices with this code: names and counts.
fn noted(plan: &Plan<'_>, code: NoticeCode) -> Vec<(String, u64)> {
    let notices = plan.notices.iter().filter(|notice| notice.code == code);
    notices
        .map(|notice| (notice.name.clone().unwrap_or_default(), notice.count.unwrap_or(0)))
        .collect()
}

fn names(names: &[&str]) -> Vec<(String, u64)> {
    names.iter().map(|name| ((*name).to_owned(), 0)).collect()
}

fn counted(name: &str, count: u64) -> Vec<(String, u64)> {
    vec![(name.to_owned(), count)]
}

#[test]
fn the_first_of_equal_playlists_keeps_its_time() {
    let station = radio(vec![
        songs(1, 3, vec![item("10:00", "12:00", &[MONDAY])]),
        songs(2, 3, vec![item("11:00", "13:00", &[MONDAY, TUESDAY])]),
    ]);
    let plan = plan_all(&station);
    assert_eq!(slots(&plan), ["1 0 10:00-12:00", "2 0 12:00-13:00", "2 1 11:00-13:00"]);
    assert_eq!(noted(&plan, NoticeCode::ScheduleOverlap), counted("2", 1));
}

#[test]
fn a_heavier_playlist_cuts_a_lighter_one_in_two() {
    let station = radio(vec![
        songs(1, 2, vec![item("08:00", "20:00", &[])]),
        songs(2, 5, vec![item("12:00", "13:00", &[FRIDAY])]),
    ]);
    let plan = plan_all(&station);
    assert_eq!(plan.slots.len(), 9);
    assert!(slots(&plan).contains(&"1 4 08:00-12:00".to_owned()));
    assert!(slots(&plan).contains(&"1 4 13:00-20:00".to_owned()));
    assert_eq!(noted(&plan, NoticeCode::ScheduleOverlap), counted("1", 1));
}

#[test]
fn rests_of_less_than_five_minutes_are_dropped() {
    let station = radio(vec![
        songs(1, 9, vec![item("10:00", "12:00", &[MONDAY])]),
        songs(2, 3, vec![item("09:55", "12:04", &[MONDAY])]),
        // Short, but nobody else's.
        songs(3, 3, vec![item("15:00", "15:02", &[MONDAY])]),
    ]);
    assert_eq!(
        slots(&plan_all(&station)),
        ["1 0 10:00-12:00", "2 0 09:55-10:00", "3 0 15:00-15:02"]
    );
}

#[test]
fn times_of_one_playlist_are_joined_without_a_notice() {
    let station = radio(vec![songs(
        1,
        3,
        vec![item("10:00", "12:00", &[MONDAY]), item("11:00", "13:00", &[MONDAY])],
    )]);
    let plan = plan_all(&station);
    assert_eq!(slots(&plan), ["1 0 10:00-12:00", "1 0 12:00-13:00"]);
    assert!(plan.notices.is_empty());
}

#[test]
fn nights_reach_into_the_next_day_and_week() {
    let station = radio(vec![
        songs(1, 9, vec![item("22:00", "02:00", &[MONDAY, SUNDAY])]),
        songs(2, 3, vec![item("01:00", "04:00", &[MONDAY, TUESDAY])]),
    ]);
    assert_eq!(
        slots(&plan_all(&station)),
        ["1 0 22:00-02:00", "1 6 22:00-02:00", "2 0 02:00-04:00", "2 1 02:00-04:00"]
    );
    // The night is the one that is cut.
    let station = radio(vec![
        songs(1, 9, vec![item("00:00", "01:00", &[MONDAY])]),
        songs(2, 3, vec![item("22:00", "03:00", &[SUNDAY])]),
    ]);
    assert_eq!(
        slots(&plan_all(&station)),
        ["1 0 00:00-01:00", "2 0 01:00-03:00", "2 6 22:00-00:00"]
    );
}

#[test]
fn a_date_comes_before_a_heavier_weekly_playlist() {
    let station = radio(vec![
        songs(1, 9, vec![item("10:00", "14:00", &[FRIDAY])]),
        songs(2, 1, vec![dated("2026-01-06", "2026-01-16", item("12:00", "13:00", &[]))]),
    ]);
    let plan = plan_all(&station);
    assert_eq!(slots(&plan), ["1 4 10:00-14:00"]);
    assert_eq!(plan.slots[0].1.excluded_dates, [date("2026-01-09"), date("2026-01-16")]);
    for day in ["2026-01-09", "2026-01-16"] {
        let hours = ["11:59", "12:00", "12:59", "13:00", "14:00"];
        assert_eq!(hours.map(|hour| on_air(&plan, &format!("{day} {hour}"))), [1, 2, 2, 1, 0]);
    }
    assert_eq!(on_air(&plan, "2026-01-08 12:30"), 2);
    assert_eq!(on_air(&plan, "2026-01-23 12:30"), 1);
    assert_eq!(noted(&plan, NoticeCode::ScheduleOverlap), counted("1", 1));
}

#[test]
fn a_date_in_the_middle_of_a_night_leaves_both_ends() {
    let station = radio(vec![
        songs(1, 9, vec![item("22:00", "04:00", &[SUNDAY])]),
        songs(2, 1, vec![dated("2026-01-12", "2026-01-12", item("02:00", "03:00", &[]))]),
    ]);
    let plan = plan_all(&station);
    assert_eq!(plan.slots[0].1.excluded_dates, [date("2026-01-11")]);
    let on = [
        "2026-01-11 23:00",
        "2026-01-12 01:59",
        "2026-01-12 02:30",
        "2026-01-12 03:30",
        "2026-01-12 04:00",
    ];
    assert_eq!(on.map(|at| on_air(&plan, at)), [1, 1, 2, 1, 0]);
    // Before and after it nothing changes.
    assert_eq!(on_air(&plan, "2026-01-05 02:30"), 1);
    assert_eq!(on_air(&plan, "2026-01-19 02:30"), 1);
}

#[test]
fn dates_without_an_end_are_compared_by_weight() {
    let weekly = |weight| songs(1, weight, vec![item("10:00", "14:00", &[FRIDAY])]);
    let endless = |weight| songs(2, weight, vec![dated("2026-03-02", "", item("12:00", "15:00", &[]))]);
    let hours = |plan: &Plan<'_>, day: &str| ["11:00", "12:30", "14:30"].map(|hour| on_air(plan, &format!("{day} {hour}")));

    let station = radio(vec![endless(9), weekly(3)]);
    let plan = plan_all(&station);
    assert_eq!(hours(&plan, "2026-02-27"), [1, 1, 0]);
    assert_eq!(hours(&plan, "2026-03-06"), [1, 2, 2]);
    assert_eq!(hours(&plan, "2027-03-05"), [1, 2, 2]);

    let station = radio(vec![weekly(9), endless(3)]);
    let plan = plan_all(&station);
    assert_eq!(slots(&plan), ["1 4 10:00-14:00"]);
    assert_eq!(hours(&plan, "2026-02-27"), [1, 1, 0]);
    assert_eq!(hours(&plan, "2026-03-06"), [1, 1, 2]);
    assert_eq!(hours(&plan, "2026-03-07"), [0, 2, 2]);
}

#[test]
fn dates_are_compared_with_each_other_only_where_both_take_place() {
    let station = radio(vec![
        songs(1, 9, vec![dated("2026-02-03", "2026-02-05", item("10:00", "12:00", &[]))]),
        songs(2, 3, vec![dated("2026-02-01", "2026-02-10", item("11:00", "13:00", &[]))]),
        songs(3, 3, vec![item("11:00", "13:00", &[])]),
    ]);
    let plan = plan_all(&station);
    let hours = |day: &str| ["10:30", "11:30", "12:30"].map(|hour| on_air(&plan, &format!("{day} {hour}")));
    assert_eq!(hours("2026-01-31"), [0, 3, 3]);
    assert_eq!(hours("2026-02-02"), [0, 2, 2]);
    assert_eq!(hours("2026-02-04"), [1, 1, 2]);
    assert_eq!(hours("2026-02-10"), [0, 2, 2]);
    assert_eq!(hours("2026-02-11"), [0, 3, 3]);
}

#[test]
fn dates_become_the_simplest_recurrence() {
    let event = |item: ScheduleItem| {
        let station = radio(vec![songs(1, 3, vec![item])]);
        let plan = plan_all(&station);
        assert!(plan.slots.is_empty());
        let [(_, event)] = &plan.events[..] else {
            panic!("one event expected: {:?}", plan.events);
        };
        let Recurrence {
            recurrence_type,
            recurrence_days,
            recurrence_end_date,
            ..
        } = event.recurrence.clone();
        (
            event.start_date.to_string(),
            recurrence_type,
            recurrence_days,
            recurrence_end_date.map(|date| date.to_string()),
        )
    };
    let hours = |days: &[i16]| item("08:00", "10:00", days);
    let text = |text: &str| Some(text.to_owned());
    assert_eq!(
        event(dated("2027-12-24", "2027-12-24", hours(&[]))),
        ("2027-12-24".into(), RecurrenceType::None, None, None)
    );
    // Shorter than a week, from Friday to Sunday.
    assert_eq!(
        event(dated("2027-12-24", "2027-12-26", hours(&[]))),
        ("2027-12-24".into(), RecurrenceType::Daily, None, text("2027-12-26"))
    );
    // The last Wednesday counts, not the last date.
    assert_eq!(
        event(dated("", "2026-01-30", hours(&[2, 0]))),
        ("2026-01-05".into(), RecurrenceType::CustomDays, text("0,2"), text("2026-01-28"))
    );
    // Already running: from the next one on.
    assert_eq!(
        event(dated("2020-01-01", "", hours(&[3]))),
        ("2026-01-08".into(), RecurrenceType::CustomDays, text("3"), None)
    );
}

#[test]
fn what_is_over_is_left_out_and_counted() {
    let station = radio(vec![songs(
        1,
        3,
        vec![
            dated("2020-12-24", "2020-12-26", item("08:00", "10:00", &[])),
            // Until today, but on Sundays.
            dated("", "2026-01-05", item("08:00", "10:00", &[SUNDAY])),
            dated("2020-12-24", "2026-01-05", item("08:00", "10:00", &[])),
        ],
    )]);
    let plan = plan_all(&station);
    assert_eq!(noted(&plan, NoticeCode::ScheduleExpired), counted("1", 2));
    assert_eq!(plan.events.len(), 1);
    assert_eq!(on_air(&plan, "2026-01-05 09:00"), 1);
    // It had times, so it does not play all day instead.
    assert_eq!(plan.auto_dj, None);
}

#[test]
fn the_same_start_and_end_are_a_quarter_of_an_hour() {
    let station = radio(vec![songs(1, 3, vec![item("23:50", "23:50", &[MONDAY])])]);
    assert_eq!(slots(&plan_all(&station)), ["1 0 23:50-00:05"]);
}

#[test]
fn slots_begin_and_mix_like_their_playlist() {
    let mut interrupting = songs(1, 3, vec![item("10:00", "11:00", &[MONDAY])]);
    interrupting.interrupts = true;
    let mut sequential = songs(2, 3, vec![item("12:00", "13:00", &[MONDAY])]);
    sequential.order = Order::Sequential;
    let station = radio(vec![interrupting, sequential]);
    let plan = plan_all(&station);
    let airings: Vec<_> = plan.slots.iter().map(|(airing, _)| (airing.start_mode, airing.mode)).collect();
    assert_eq!(
        airings,
        [
            (StartMode::Exact, Some(AutoDjMode::Shuffle)),
            (StartMode::Next, Some(AutoDjMode::Sequential))
        ]
    );
}

#[test]
fn only_a_sequential_playlist_plays_once() {
    let once = |start, end| ScheduleItem {
        loop_once: true,
        ..item(start, end, &[MONDAY])
    };
    let in_order = |id, schedule| Playlist {
        order: Order::Sequential,
        ..songs(id, 3, schedule)
    };
    let station = radio(vec![
        in_order(1, vec![once("10:00", "11:00"), once("12:00", "13:00")]),
        in_order(2, vec![once("14:00", "15:00"), item("16:00", "17:00", &[MONDAY])]),
        songs(3, 3, vec![once("18:00", "19:00")]),
        in_order(4, vec![item("20:00", "21:00", &[MONDAY])]),
    ]);
    let plan = plan_all(&station);
    let modes: Vec<PlaylistMode> = plan.playlists.iter().map(|playlist| playlist.mode).collect();
    use PlaylistMode::{Chart, Standard};
    assert_eq!(modes, [Chart, Standard, Standard, Standard]);
    assert_eq!(noted(&plan, NoticeCode::ScheduleLoopOnce), names(&["2", "3"]));
}

#[test]
fn a_playlist_that_plays_once_is_noted_when_it_is_split() {
    let once = |start, end| {
        let schedule = vec![ScheduleItem {
            loop_once: true,
            ..item(start, end, &[FRIDAY])
        }];
        Playlist {
            order: Order::Sequential,
            ..songs(1, 3, schedule)
        }
    };
    let weekly = || songs(2, 9, vec![item("12:00", "13:00", &[FRIDAY])]);
    let on_a_date = || songs(2, 9, vec![dated("2026-01-09", "2026-01-09", item("12:00", "13:00", &[]))]);
    for (other, end, noted_names) in [
        (weekly(), "14:00", names(&["1"])),
        (on_a_date(), "14:00", names(&["1"])),
        // One part is left.
        (weekly(), "13:00", names(&[])),
    ] {
        let station = radio(vec![once("10:00", end), other]);
        let plan = plan_all(&station);
        assert_eq!(plan.playlists[0].mode, PlaylistMode::Chart);
        assert_eq!(noted(&plan, NoticeCode::ScheduleLoopOnce), noted_names);
    }
}

#[test]
fn auto_dj_plays_what_has_no_times() {
    let mut random = songs(1, 3, Vec::new());
    random.order = Order::Random;
    let station = radio(vec![random.clone(), songs(2, 3, vec![item("10:00", "11:00", &[])])]);
    let mode = AutoDjMode::Random;
    assert_eq!(plan_all(&station).auto_dj, Some(AutoDj::Playlist { id: 1, mode }));

    let mut heavy = songs(2, 25, Vec::new());
    heavy.order = Order::Random;
    let playlists = vec![(2, 25), (1, 3)];
    let station = radio(vec![heavy, random.clone()]);
    let plan = plan_all(&station);
    assert_eq!(plan.auto_dj, Some(AutoDj::Weighted { playlists, mode }));
    assert!(plan.notices.is_empty());

    let station = radio(vec![random, songs(2, 3, Vec::new())]);
    let plan = plan_all(&station);
    assert!(matches!(
        plan.auto_dj,
        Some(AutoDj::Weighted {
            mode: AutoDjMode::Shuffle,
            ..
        })
    ));
    assert_eq!(noted(&plan, NoticeCode::OrdersMixed), names(&[""]));
}

#[test]
fn only_chosen_playlists_are_planned() {
    let station = radio(vec![songs(1, 3, Vec::new()), songs(2, 3, Vec::new())]);
    let plan = plan(&station, &[2, 7], today());
    let mode = AutoDjMode::Shuffle;
    assert_eq!(plan.auto_dj, Some(AutoDj::Playlist { id: 2, mode }));
    assert_eq!(plan.playlists.len(), 1);
}

#[test]
fn settings_of_auto_dj_stay_within_the_limits() {
    let mut playback = Playback {
        has_auto_dj: true,
        queue_length: 0,
        duplicate_minutes: 90,
        ..Playback::default()
    };
    let mut config = StationAutoFill::default();
    apply_playback(&playback, true, &mut config);
    assert_eq!((config.enabled, config.songs_ahead), (true, 1));
    assert_eq!((config.song_separation_minutes, config.artist_separation_minutes), (90, 90));

    playback.queue_length = 9999;
    playback.duplicate_artist_minutes = Some(99_999);
    apply_playback(&playback, false, &mut config);
    assert_eq!(
        (config.enabled, config.songs_ahead, config.artist_separation_minutes),
        (false, 500, 10_080)
    );
}

#[test]
fn what_nothing_can_play_is_only_noted() {
    let schedule = || vec![item("10:00", "11:00", &[])];
    let mut disabled = songs(1, 3, schedule());
    disabled.enabled = false;
    let mut advanced = songs(2, 3, schedule());
    advanced.kind = PlaylistType::Advanced;
    let mut remote = songs(3, 9, schedule());
    remote.source = PlaylistSource::Remote;
    let mut requests = songs(4, 9, Vec::new());
    requests.source = PlaylistSource::Requests;
    let mut disabled_rotation = songs(5, 3, Vec::new());
    disabled_rotation.enabled = false;
    disabled_rotation.kind = PlaylistType::EverySongs(3);
    let station = radio(vec![disabled, advanced, remote, requests, disabled_rotation]);
    let plan = plan_all(&station);
    assert_eq!(plan.playlists.iter().map(|playlist| playlist.id).collect::<Vec<_>>(), [1, 2, 5]);
    assert!(plan.slots.is_empty() && plan.rotations.is_empty() && plan.auto_dj.is_none());
    assert_eq!(noted(&plan, NoticeCode::PlaylistDisabled), names(&["1", "5"]));
    assert_eq!(noted(&plan, NoticeCode::PlaylistAdvanced), names(&["2"]));
    assert_eq!(noted(&plan, NoticeCode::PlaylistRemote), names(&["3"]));
    assert_eq!(noted(&plan, NoticeCode::PlaylistRequests), names(&["4"]));
}

#[test]
fn regular_playlists_become_rotations() {
    let every = |id, kind, schedule| Playlist {
        kind,
        ..songs(id, 3, schedule)
    };
    let station = radio(vec![
        every(1, PlaylistType::EveryMinutes(9999), Vec::new()),
        every(
            2,
            PlaylistType::EverySongs(0),
            vec![
                dated("2026-06-01", "", item("22:00", "02:00", &[SUNDAY])),
                item("12:00", "12:00", &[]),
                dated("2020-01-01", "2020-01-02", item("08:00", "09:00", &[])),
            ],
        ),
        every(3, PlaylistType::Hourly(15), Vec::new()),
        // All of its times are over.
        every(
            4,
            PlaylistType::Hourly(15),
            vec![dated("", "2020-01-02", item("08:00", "09:00", &[]))],
        ),
    ]);
    let plan = plan_all(&station);
    let rotations: Vec<_> = plan
        .rotations
        .iter()
        .map(|one| (one.playlist, one.pace, one.every, one.minute_of_hour, one.days.clone(), one.window))
        .collect();
    assert_eq!(
        rotations,
        [
            (3, Pace::Hourly, 1, 15, vec![], None),
            (2, Pace::Songs, 1, 0, vec![SUNDAY], Some((time("22:00"), time("02:00")))),
            (2, Pace::Songs, 1, 0, vec![], Some((time("12:00"), time("12:15")))),
            (1, Pace::Minutes, 1440, 0, vec![], None),
        ]
    );
    assert_eq!(noted(&plan, NoticeCode::ScheduleDatesDropped), names(&["2"]));
    assert_eq!(
        noted(&plan, NoticeCode::ScheduleExpired),
        [counted("2", 1), counted("4", 1)].concat()
    );
    assert_eq!(plan.auto_dj, None);
}

/// The rules of the only jingle playlist, next to one with songs of weight 6.
fn rules(kind: PlaylistType, schedule: Vec<ScheduleItem>) -> Vec<RuleSettings> {
    let station = radio(vec![songs(1, 6, Vec::new()), jingles(2, kind, schedule)]);
    let mut plan = plan_all(&station);
    assert_eq!(plan.playlists.len(), 1);
    plan.jingle_sets.remove(0).rules
}

fn only_rule(kind: PlaylistType, schedule: Vec<ScheduleItem>) -> RuleSettings {
    let mut rules = rules(kind, schedule);
    assert_eq!(rules.len(), 1);
    rules.remove(0)
}

#[test]
fn jingles_come_by_rules() {
    let rule = only_rule(PlaylistType::EverySongs(4), Vec::new());
    assert_eq!((rule.trigger, rule.every_n, rule.enabled), (Trigger::Song, 4, true));

    // Days are those the window opens on.
    let rule = only_rule(PlaylistType::EveryMinutes(20), vec![item("22:00", "02:00", &[FRIDAY])]);
    assert_eq!((rule.trigger, rule.every_minutes), (Trigger::Interval, 20));
    assert_eq!((rule.window_start, rule.window_end), (Some(time("22:00")), Some(time("02:00"))));
    assert_eq!(rule.days, [FRIDAY]);

    let window = dated("2026-02-01", "2026-02-28", item("22:00", "00:00", &[FRIDAY]));
    let rule = only_rule(PlaylistType::EveryMinutes(20), vec![window]);
    assert_eq!((rule.window_start, rule.window_end), (Some(time("22:00")), Some(time("00:00"))));
    assert_eq!(
        (rule.validity.valid_from, rule.validity.valid_until),
        (Some(date("2026-02-01")), Some(date("2026-02-28")))
    );

    // Once at this time, whatever its kind.
    for kind in [PlaylistType::EverySongs(4), PlaylistType::Hourly(30), PlaylistType::Standard] {
        let rule = only_rule(kind, vec![item("12:00", "12:00", &[])]);
        assert_eq!((rule.trigger, &rule.times[..]), (Trigger::Schedule, &[time("12:00")][..]));
        assert_eq!(rule.window_start, None);
    }
    assert!(rules(PlaylistType::Advanced, Vec::new()).is_empty());
}

#[test]
fn a_dated_night_of_jingles_goes_on_after_midnight() {
    // A Thursday.
    let night = dated("2026-12-31", "2026-12-31", item("22:00", "02:00", &[3]));
    let rules = rules(PlaylistType::EverySongs(4), vec![night]);
    let parts: Vec<_> = rules
        .iter()
        .map(|rule| (rule.window_start, rule.window_end, rule.days.clone(), rule.validity))
        .collect();
    let on = |day: &str| Validity {
        valid_from: Some(date(day)),
        valid_until: Some(date(day)),
    };
    assert_eq!(
        parts,
        [
            (Some(time("22:00")), Some(time("00:00")), vec![3], on("2026-12-31")),
            (Some(time("00:00")), Some(time("02:00")), vec![FRIDAY], on("2027-01-01")),
        ]
    );
    assert!(rules.iter().all(|rule| (rule.trigger, rule.every_n) == (Trigger::Song, 4)));
}

#[test]
fn hourly_jingles_have_their_times_within_the_window() {
    let hourly = |schedule| rules(PlaylistType::Hourly(30), schedule);
    let times = |rule: &RuleSettings| rule.times.iter().map(|time| time.format("%H:%M").to_string()).collect::<Vec<_>>();
    let all_day = hourly(Vec::new());
    assert_eq!(
        (all_day.len(), all_day[0].times.len(), all_day[0].times[23]),
        (1, 24, time("23:30"))
    );
    assert_eq!(times(&hourly(vec![item("10:00", "12:30", &[MONDAY])])[0]), ["10:30", "11:30"]);
    // Every night is the same.
    let nights = hourly(vec![item("22:45", "01:00", &[])]);
    assert_eq!((nights.len(), times(&nights[0])), (1, vec!["00:30".to_owned(), "23:30".to_owned()]));
    // After midnight it is the next day.
    let night = hourly(vec![dated("2026-01-11", "2026-01-18", item("22:45", "01:00", &[SUNDAY]))]);
    assert_eq!((&night[0].days[..], times(&night[0])), (&[SUNDAY][..], vec!["23:30".to_owned()]));
    assert_eq!((&night[1].days[..], times(&night[1])), (&[MONDAY][..], vec!["00:30".to_owned()]));
    assert_eq!(night[1].validity.valid_from, Some(date("2026-01-12")));
    assert_eq!(night[1].validity.valid_until, Some(date("2026-01-19")));
    assert!(hourly(vec![item("10:00", "10:20", &[])]).is_empty());
}

#[test]
fn weighted_jingles_come_as_often_as_before() {
    let mut rare = jingles(3, PlaylistType::Standard, Vec::new());
    rare.weight = 1;
    let mut often = jingles(4, PlaylistType::Standard, Vec::new());
    often.weight = 25;
    let mut disabled = jingles(5, PlaylistType::Standard, Vec::new());
    disabled.enabled = false;
    let station = radio(vec![songs(1, 6, Vec::new()), songs(2, 4, Vec::new()), rare, often, disabled]);
    let plan = plan_all(&station);
    let every: Vec<(i32, bool)> = plan
        .jingle_sets
        .iter()
        .map(|set| (set.rules[0].every_n, set.rules[0].enabled))
        .collect();
    assert_eq!(every, [(10, true), (1, true), (3, false)]);
    let notices = noted(&plan, NoticeCode::JingleWeight);
    assert_eq!(notices, [counted("3", 10), counted("4", 1)].concat());
}

#[test]
fn a_group_becomes_a_clock_and_the_source_of_auto_dj() {
    let mut blok = group(5, &[], Vec::new());
    let member = |playlist_id, count, full_cycle| GroupMember {
        playlist_id,
        count,
        full_cycle,
    };
    blok.members = vec![
        member(1, 3, false),
        member(3, 1, false),
        member(2, 1, true),
        member(1, 99, false),
        // Not chosen, and one that nothing plays.
        member(77, 1, false),
        member(4, 1, false),
    ];
    let mut random = songs(1, 3, Vec::new());
    random.order = Order::Random;
    let mut disabled = songs(4, 3, Vec::new());
    disabled.enabled = false;
    // Every station has an empty one.
    let default = playlist(6, "default");
    let idents = jingles(3, PlaylistType::Standard, Vec::new());
    let station = radio(vec![random, songs(2, 3, Vec::new()), idents, disabled, blok, default]);
    let plan = plan_all(&station);

    let planned = |content, count, mode| PlannedItem { content, count, mode };
    use AutoDjMode::{Random, Shuffle};
    assert_eq!(
        plan.clocks[0].items,
        [
            planned(ItemContent::Playlist(1), 3, Random),
            planned(ItemContent::JingleSet(3), 1, Shuffle),
            planned(ItemContent::Playlist(2), 2, Shuffle),
            planned(ItemContent::Playlist(1), 50, Random),
        ]
    );
    assert_eq!(plan.auto_dj, Some(AutoDj::Clock(5)));
    // Its members play in it only.
    assert!(plan.jingle_sets[0].rules.is_empty());
    assert_eq!(plan.notices.len(), 1, "{:?}", plan.notices);
}

#[test]
fn a_group_beside_playlists_is_not_used() {
    let mut hourly = group(4, &[1], Vec::new());
    hourly.kind = PlaylistType::Hourly(0);
    let station = radio(vec![
        songs(1, 3, Vec::new()),
        songs(2, 3, Vec::new()),
        group(3, &[1], Vec::new()),
        hourly,
    ]);
    let plan = plan_all(&station);
    let mode = AutoDjMode::Shuffle;
    assert_eq!(plan.auto_dj, Some(AutoDj::Playlist { id: 2, mode }));
    let mut unused = noted(&plan, NoticeCode::GroupUnused);
    unused.sort_unstable();
    assert_eq!(unused, names(&["3", "4"]));
}

#[test]
fn a_member_with_times_plays_on_its_own_outside_of_its_group() {
    let station = radio(vec![
        songs(1, 9, vec![item("11:00", "16:00", &[MONDAY])]),
        group(2, &[1, 3], vec![item("10:00", "14:00", &[MONDAY])]),
        songs(3, 3, Vec::new()),
    ]);
    let plan = plan_all(&station);
    assert_eq!(slots(&plan), ["1 0 14:00-16:00", "2 0 10:00-14:00"]);
    let clock = plan.slots.iter().find(|(airing, _)| airing.name == "2").unwrap();
    assert_eq!((clock.0.program, clock.0.mode), (AiringProgram::Clock(2), None));
    let contents: Vec<ItemContent> = plan.clocks[0].items.iter().map(|item| item.content).collect();
    assert_eq!(contents, [ItemContent::Playlist(3)]);
    // Something still plays it.
    assert!(noted(&plan, NoticeCode::GroupMemberTimes).is_empty());
    assert_eq!(noted(&plan, NoticeCode::ScheduleOverlap), counted("1", 1));
}

#[test]
fn members_with_times_or_intervals_never_play_beside_a_group_that_is_always_on() {
    let christmas = dated("2020-12-24", "2020-12-26", item("08:00", "10:00", &[]));
    let mut interval = songs(3, 3, Vec::new());
    interval.kind = PlaylistType::EveryMinutes(30);
    let mut hourly = songs(4, 3, vec![item("08:00", "10:00", &[])]);
    hourly.kind = PlaylistType::Hourly(0);
    let mut playlists = vec![
        songs(1, 3, vec![christmas]),
        songs(2, 3, vec![item("12:00", "14:00", &[])]),
        interval,
        hourly,
        jingles(5, PlaylistType::EverySongs(3), Vec::new()),
        jingles(6, PlaylistType::EverySongs(3), vec![item("08:00", "10:00", &[])]),
        songs(7, 3, Vec::new()),
        group(8, &[1, 2, 3, 4, 5, 6, 7], Vec::new()),
    ];
    let nothing_alone = |plan: &Plan<'_>| {
        assert!(plan.slots.is_empty() && plan.events.is_empty() && plan.rotations.is_empty());
        assert!(plan.jingle_sets.iter().all(|set| set.rules.is_empty()));
        assert_eq!(noted(plan, NoticeCode::GroupMemberTimes), names(&["1", "2", "3", "4", "5", "6"]));
    };
    let station = radio(playlists.clone());
    let plan = plan_all(&station);
    nothing_alone(&plan);
    assert_eq!(plan.clocks[0].items.len(), 1);
    assert_eq!(plan.auto_dj, Some(AutoDj::Clock(8)));

    // Nothing is left for a clock.
    playlists.retain(|playlist| playlist.id != 7);
    let station = radio(playlists);
    let plan = plan_all(&station);
    nothing_alone(&plan);
    assert!(plan.clocks.is_empty() && plan.auto_dj.is_none());
}

#[test]
fn a_group_that_divides_the_day_becomes_slots() {
    let in_group = |start, end| ScheduleItem {
        only_in_groups: true,
        ..item(start, end, &[MONDAY])
    };
    let plan_with = |night: ScheduleItem, group: Playlist| {
        let station = radio(vec![
            songs(1, 3, vec![item("06:00", "12:00", &[MONDAY])]),
            songs(2, 3, vec![in_group("12:00", "22:00")]),
            songs(3, 3, vec![night]),
            group,
        ]);
        let plan = plan_all(&station);
        assert!(plan.clocks.is_empty() && plan.auto_dj.is_none());
        let notices: Vec<_> = plan.notices.iter().map(|notice| (notice.code, notice.count)).collect();
        (slots(&plan), notices, plan.slots[0].0.start_mode)
    };
    let members = [1, 2, 3];
    let night = in_group("22:00", "06:00");
    let all_day = group(4, &members, Vec::new());

    let (slots, notices, start_mode) = plan_with(night.clone(), all_day.clone());
    assert_eq!(slots, ["1 0 06:00-12:00", "2 0 12:00-22:00", "3 0 22:00-06:00"]);
    assert!(notices.is_empty());
    assert_eq!(start_mode, StartMode::Next);

    let (slots, notices, _) = plan_with(dated("", "2020-12-26", night.clone()), all_day.clone());
    assert_eq!(slots, ["1 0 06:00-12:00", "2 0 12:00-22:00"]);
    assert_eq!(notices, [(NoticeCode::ScheduleExpired, Some(1))]);

    // The first one also plays without the group.
    let mut evening = group(4, &members, vec![item("20:00", "23:00", &[])]);
    evening.interrupts = true;
    let (slots, notices, start_mode) = plan_with(night, evening);
    assert_eq!(slots, ["1 0 06:00-12:00", "2 0 20:00-22:00", "3 0 22:00-23:00"]);
    assert!(notices.is_empty());
    assert_eq!(start_mode, StartMode::Exact);
}

#[test]
fn shows_come_before_a_group_that_divides_the_day() {
    let in_group = |item: ScheduleItem| ScheduleItem {
        only_in_groups: true,
        ..item
    };
    let radio_with = |group_times| {
        radio(vec![
            songs(1, 3, vec![item("06:00", "22:00", &[])]),
            songs(2, 3, vec![in_group(item("22:00", "06:00", &[]))]),
            songs(3, 3, vec![in_group(dated("2026-01-09", "2026-01-09", item("20:00", "22:00", &[])))]),
            group(4, &[1, 2, 3], group_times),
            songs(5, 3, vec![item("21:00", "23:00", &[FRIDAY])]),
        ])
    };
    let hours =
        |plan: &Plan<'_>, day: &str| ["19:30", "20:30", "21:30", "22:30", "23:30"].map(|hour| on_air(plan, &format!("{day} {hour}")));
    let station = radio_with(Vec::new());
    let plan = plan_all(&station);
    assert_eq!(hours(&plan, "2026-01-08"), [1, 1, 1, 2, 2]);
    assert_eq!(hours(&plan, "2026-01-09"), [1, 3, 5, 5, 2]);
    assert_eq!(hours(&plan, "2026-01-16"), [1, 1, 5, 5, 2]);

    // With times the group is a show itself, and its members come first.
    let station = radio_with(vec![item("18:00", "23:59", &[])]);
    assert_eq!(hours(&plan_all(&station), "2026-01-16"), [1, 1, 1, 2, 2]);
}

#[test]
fn members_play_alone_only_at_their_own_times_without_their_group() {
    let in_groups = ScheduleItem {
        only_in_groups: true,
        ..item("08:00", "10:00", &[MONDAY])
    };
    let own = item("12:00", "14:00", &[MONDAY]);
    let mut interval = songs(5, 3, Vec::new());
    interval.kind = PlaylistType::EveryMinutes(30);
    let playlists = |is_enabled| {
        let members = [1, 2, 3, 4, 5, 6];
        vec![
            songs(1, 3, vec![in_groups.clone()]),
            songs(2, 3, Vec::new()),
            jingles(3, PlaylistType::EverySongs(3), vec![in_groups.clone()]),
            jingles(4, PlaylistType::EverySongs(3), Vec::new()),
            interval.clone(),
            songs(6, 3, vec![in_groups.clone(), own.clone()]),
            Playlist {
                enabled: is_enabled,
                ..group(7, &members, Vec::new())
            },
        ]
    };
    let only_own_times = |plan: &Plan<'_>| {
        check(plan);
        assert_eq!(slots(plan), ["6 0 12:00-14:00"]);
        assert_eq!(plan.auto_dj, None);
        assert!(plan.rotations.is_empty());
        assert!(plan.jingle_sets.iter().all(|set| set.rules.is_empty()));
    };
    // Not chosen, and switched off.
    let station = radio(playlists(true));
    only_own_times(&plan(&station, &[1, 2, 3, 4, 5, 6], today()));
    let station = radio(playlists(false));
    only_own_times(&plan_all(&station));
    assert!(!has_times(&station, &[1, 3], false));
}

#[test]
fn rotations_and_rules_pause_while_a_group_plays() {
    let regular = |schedule| {
        let mut interval = songs(1, 3, vec![item("12:00", "16:00", &[])]);
        interval.kind = PlaylistType::EveryMinutes(30);
        radio(vec![
            interval,
            jingles(2, PlaylistType::EveryMinutes(30), vec![item("12:00", "16:00", &[MONDAY])]),
            songs(3, 3, Vec::new()),
            group(4, &[1, 2, 3], vec![schedule]),
        ])
    };
    let window = |start, end| Some((time(start), time(end)));

    let station = regular(item("10:00", "14:00", &[MONDAY]));
    let plan = plan_all(&station);
    let rotations: Vec<_> = plan.rotations.iter().map(|one| (one.days.clone(), one.window)).collect();
    assert_eq!(
        rotations,
        [
            (vec![MONDAY], window("14:00", "16:00")),
            (vec![1, 2, 3, 4, 5, 6], window("12:00", "16:00")),
        ]
    );
    let [rule] = &plan.jingle_sets[0].rules[..] else {
        panic!("one rule expected");
    };
    assert_eq!((rule.window_start, rule.window_end), (Some(time("14:00")), Some(time("16:00"))));
    assert!(plan.notices.is_empty(), "{:?}", plan.notices);

    // Only rules have dates.
    let station = regular(dated("2026-02-02", "2026-02-02", item("10:00", "14:00", &[])));
    let plan = plan_all(&station);
    let rules: Vec<_> = plan.jingle_sets[0]
        .rules
        .iter()
        .map(|rule| (rule.window_start, rule.validity.valid_from, rule.validity.valid_until))
        .collect();
    let day = |text: &str| Some(date(text));
    assert_eq!(
        rules,
        [
            (Some(time("12:00")), day("2026-01-05"), day("2026-01-26")),
            (Some(time("14:00")), day("2026-02-02"), day("2026-02-02")),
            (Some(time("12:00")), day("2026-02-09"), None),
        ]
    );
    assert_eq!(plan.rotations.len(), 1);
    assert_eq!(noted(&plan, NoticeCode::ScheduleDatesDropped), names(&["1"]));
}

#[test]
fn a_lighter_group_gets_the_time_its_member_gives_up() {
    let station = radio(vec![
        songs(1, 9, vec![item("10:00", "14:00", &[FRIDAY])]),
        songs(2, 3, Vec::new()),
        group(3, &[1, 2], vec![dated("2026-03-02", "", item("12:00", "15:00", &[]))]),
    ]);
    let plan = plan_all(&station);
    let hours = |day: &str| ["11:00", "12:30", "14:30"].map(|hour| on_air(&plan, &format!("{day} {hour}")));
    assert_eq!(hours("2026-02-27"), [1, 1, 0]);
    assert_eq!(hours("2026-03-06"), [1, 3, 3]);
}

#[test]
fn a_group_within_a_group_is_on_only_while_both_are() {
    let station = radio(vec![
        songs(1, 9, vec![item("10:00", "14:00", &[MONDAY])]),
        songs(2, 3, Vec::new()),
        group(3, &[4, 2], vec![item("10:00", "12:00", &[MONDAY])]),
        group(4, &[1, 5], vec![item("11:00", "14:00", &[MONDAY])]),
        songs(5, 3, Vec::new()),
    ]);
    let plan = plan_all(&station);
    assert_eq!(slots(&plan), ["1 0 10:00-11:00", "1 0 12:00-14:00", "3 0 11:00-12:00"]);
}

#[test]
fn sequential_playlists_go_on_unless_they_start_over() {
    let mut sequential = songs(1, 3, vec![item("10:00", "11:00", &[MONDAY])]);
    sequential.order = Order::Sequential;
    sequential.schedule.push(ScheduleItem {
        restarts: true,
        ..dated("2026-01-06", "2026-01-06", item("12:00", "13:00", &[]))
    });
    let mut chart = sequential.clone();
    chart.id = 2;
    chart.schedule = vec![ScheduleItem {
        loop_once: true,
        ..item("14:00", "15:00", &[MONDAY])
    }];
    let station = radio(vec![sequential, chart]);
    let plan = plan_all(&station);
    let modes: Vec<_> = plan.slots.iter().map(|(airing, _)| (airing.program, airing.mode)).collect();
    let expected = [
        (AiringProgram::Playlist(1), Some(AutoDjMode::Sequential)),
        (AiringProgram::Playlist(2), None),
    ];
    assert_eq!(modes, expected);
    assert_eq!(plan.events[0].0.mode, None);
}

#[test]
fn interrupting_playlists_are_noted_where_they_wait() {
    let interrupting = |playlist: Playlist| Playlist {
        interrupts: true,
        ..playlist
    };
    let mut rotation = songs(1, 3, Vec::new());
    rotation.kind = PlaylistType::Hourly(0);
    let mut disabled = jingles(4, PlaylistType::EverySongs(3), Vec::new());
    disabled.enabled = false;
    let playlists = vec![
        rotation,
        jingles(2, PlaylistType::EverySongs(3), Vec::new()),
        songs(3, 3, vec![item("10:00", "11:00", &[])]),
        disabled,
    ];
    let station = radio(playlists.into_iter().map(interrupting).collect());
    let mut notices = noted(&plan_all(&station), NoticeCode::PlaylistInterrupts);
    notices.sort_unstable();
    assert_eq!(notices, names(&["1", "2"]));
}

#[test]
fn merged_playlists_are_noted_when_something_plays_them() {
    let mut disabled = songs(1, 3, Vec::new());
    disabled.enabled = false;
    let mut one_file = songs(2, 3, Vec::new());
    one_file.media = vec![1];
    let mut rotation = songs(3, 3, Vec::new());
    rotation.kind = PlaylistType::EverySongs(3);
    let playlists = vec![
        disabled,
        one_file,
        rotation,
        songs(4, 3, Vec::new()),
        songs(5, 3, vec![item("10:00", "11:00", &[])]),
        jingles(6, PlaylistType::EverySongs(3), Vec::new()),
        songs(7, 3, Vec::new()),
        group(8, &[7], vec![item("12:00", "13:00", &[])]),
    ];
    let merged = playlists.into_iter().map(|playlist| Playlist {
        is_merged: true,
        ..playlist
    });
    let station = radio(merged.collect());
    let notices = noted(&plan_all(&station), NoticeCode::PlaylistMerged);
    assert_eq!(notices, names(&["3", "4", "5", "6", "7", "8"]));
}

#[test]
fn groups_that_surcast_cannot_copy_are_noted() {
    let mut shuffled = group(3, &[1, 4], Vec::new());
    shuffled.order = Order::Shuffle;
    let station = radio(vec![
        songs(1, 3, Vec::new()),
        songs(2, 3, Vec::new()),
        // A part of the next one.
        group(4, &[2], Vec::new()),
        shuffled,
        // Nothing is left of these.
        group(5, &[4], Vec::new()),
        group(6, &[7], Vec::new()),
        jingles(7, PlaylistType::EverySongs(3), Vec::new()),
    ]);
    let plan = plan_all(&station);
    assert_eq!(plan.clocks.iter().map(|clock| clock.id).collect::<Vec<_>>(), [4, 3]);
    assert_eq!(noted(&plan, NoticeCode::GroupOrder), names(&["3"]));
    assert_eq!(noted(&plan, NoticeCode::GroupNested), names(&["3", "5"]));
    // The outer one is the program.
    assert_eq!(plan.auto_dj, Some(AutoDj::Clock(3)));
    assert_eq!(noted(&plan, NoticeCode::GroupUnused), names(&["4"]));
    assert_eq!(noted(&plan, NoticeCode::GroupMemberTimes), names(&["7"]));
    assert!(plan.jingle_sets[0].rules.is_empty());
}

#[test]
fn names_are_cut_and_unique_for_sets_and_clocks() {
    let long = "ż".repeat(300);
    let named = |id, name: &str| Playlist {
        name: name.to_owned(),
        ..jingles(id, PlaylistType::Advanced, Vec::new())
    };
    let station = radio(vec![named(1, &long), named(2, &long), named(3, "\n"), named(4, "a\u{0}b")]);
    let plan = plan_all(&station);
    let names: Vec<&str> = plan.jingle_sets.iter().map(|set| set.name.as_str()).collect();
    assert_eq!(names[0], "ż".repeat(255));
    assert_eq!(names[1], "ż".repeat(251) + " (2)");
    assert_eq!(names[2..], ["Playlist 3", "a b"]);
}

#[test]
fn zones_matter_only_with_times() {
    let mut station = radio(vec![songs(1, 3, Vec::new()), songs(2, 3, vec![item("10:00", "11:00", &[])])]);
    assert!(!has_times(&station, &[1], true));
    assert!(has_times(&station, &[1, 2], false));
    station.streamers.push(Streamer {
        id: 1,
        username: "dj".into(),
        password_hash: String::new(),
        display_name: String::new(),
        comments: String::new(),
        is_active: true,
        enforce_schedule: true,
        schedule: vec![item("10:00", "11:00", &[])],
    });
    assert!(has_times(&station, &[1], true));
    assert!(!has_times(&station, &[1], false));

    assert!(is_same_zone("UTC", "Etc/UTC"));
    assert!(!is_same_zone("Europe/Warsaw", "Etc/UTC"));
}
