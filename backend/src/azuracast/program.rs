//! Plans the program of a new station from the playlists of an old one. No
//! I/O; [`super::programming`] saves the plan.
//!
//! In AzuraCast a playlist decides itself when it plays. Here a standard one
//! without times becomes a source of AutoDJ and one with times a slot, one
//! that comes every so often becomes a rotation, a group a clock, and one of
//! jingles a set with rules.

mod timetable;

#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};

use chrono::{Days, NaiveDate, NaiveTime};

use self::timetable::{end_of, next_date, outside, DatedEvent, Owner, Rank, WeeklySlot, Wish};
use super::models::NoticeCode;
use super::source::{Order, Playback, Playlist, PlaylistSource, PlaylistType, ScheduleItem, Station};
use super::stations::{one_line, paragraphs};
use crate::blocks::models::{Placement, PlaySettings, RuleSettings, Trigger, MAX_NAME_CHARS};
use crate::jingles::models::PlaybackOrder;
use crate::playlists::models::PlaylistMode;
use crate::scheduling::handlers::auto_fill::{MAX_SEPARATION_MINUTES, MAX_WEIGHT};
use crate::scheduling::handlers::MAX_SONGS_AHEAD;
use crate::scheduling::holidays::HolidayRule;
use crate::scheduling::models::{AutoDjMode, Pace, StartMode, StationAutoFill};
use crate::scheduling::validity::Validity;

/// Limits of rotations, clocks and rules.
const MAX_EVERY: i32 = 1440;
const MAX_EVERY_SONGS: i32 = 1000;
const MAX_CLOCK_COUNT: i32 = 50;
const MAX_CLOCK_ITEMS: usize = 100;

/// What to create for a station. All numbers are those of the playlists in
/// AzuraCast, and all of them belong to something in the plan.
#[derive(Debug, Default)]
pub(super) struct Plan<'a> {
    pub playlists: Vec<PlannedPlaylist<'a>>,
    pub jingle_sets: Vec<PlannedSet>,
    pub clocks: Vec<PlannedClock>,
    /// `None` when nothing plays while nothing is scheduled.
    pub auto_dj: Option<AutoDj>,
    pub slots: Vec<(Airing, WeeklySlot)>,
    pub events: Vec<(Airing, DatedEvent)>,
    /// In the order in which they are asked.
    pub rotations: Vec<PlannedRotation>,
    pub notices: Vec<PlanNotice>,
}

#[derive(Debug)]
pub(super) struct PlannedPlaylist<'a> {
    pub id: i64,
    pub name: String,
    pub description: String,
    pub mode: PlaylistMode,
    pub media: &'a [i64],
}

#[derive(Debug)]
pub(super) struct PlannedSet {
    pub id: i64,
    pub name: String,
    pub order: PlaybackOrder,
    pub rules: Vec<RuleSettings>,
}

#[derive(Debug)]
pub(super) struct PlannedClock {
    pub id: i64,
    pub name: String,
    pub items: Vec<PlannedItem>,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct PlannedItem {
    pub content: ItemContent,
    pub count: i32,
    pub mode: AutoDjMode,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ItemContent {
    Playlist(i64),
    JingleSet(i64),
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum AutoDj {
    Playlist {
        id: i64,
        mode: AutoDjMode,
    },
    /// Numbers and weights.
    Weighted {
        playlists: Vec<(i64, i32)>,
        mode: AutoDjMode,
    },
    Clock(i64),
}

/// What a slot or an event plays, and how it begins.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Airing {
    pub program: AiringProgram,
    pub name: String,
    pub start_mode: StartMode,
    /// `None`: the playlist or the clock as it is.
    pub mode: Option<AutoDjMode>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum AiringProgram {
    Playlist(i64),
    Clock(i64),
}

#[derive(Debug)]
pub(super) struct PlannedRotation {
    pub playlist: i64,
    pub name: String,
    pub pace: Pace,
    pub every: i32,
    pub minute_of_hour: i16,
    pub mode: AutoDjMode,
    pub days: Vec<i16>,
    pub window: Option<(NaiveTime, NaiveTime)>,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct PlanNotice {
    pub code: NoticeCode,
    pub name: Option<String>,
    pub count: Option<u64>,
}

pub(super) fn plan<'a>(station: &'a Station, chosen: &[i64], today: NaiveDate) -> Plan<'a> {
    let chosen: HashSet<i64> = chosen.iter().copied().collect();
    let playlists: Vec<&Playlist> = station.playlists.iter().filter(|playlist| chosen.contains(&playlist.id)).collect();
    let mut planner = Planner {
        today,
        station,
        groups: playlists.iter().copied().filter(|playlist| is_group(playlist)).collect(),
        dayparts: playlists
            .iter()
            .filter(|group| has_dayparts(group, &playlists))
            .map(|group| group.id)
            .collect(),
        left_out: Vec::new(),
        plan: Plan::default(),
    };
    planner.note_states(&playlists);
    planner.add_clocks(&playlists);
    let songs_weight = planner.add_auto_dj(&playlists);
    planner.add_jingles(&playlists, songs_weight);
    let charts = planner.add_slots(&playlists);
    planner.add_playlists(&playlists, &charts);
    planner.add_rotations(&playlists);
    planner.note_played(&playlists);
    planner.plan
}

/// Takes over what the station says about its AutoDJ, within the limits of
/// Surcast.
pub(super) fn apply_playback(playback: &Playback, has_source: bool, config: &mut StationAutoFill) {
    let separation = |minutes: i32| minutes.clamp(0, MAX_SEPARATION_MINUTES);
    config.enabled = playback.has_auto_dj && has_source;
    config.songs_ahead = playback.queue_length.clamp(1, MAX_SONGS_AHEAD);
    config.song_separation_minutes = separation(playback.duplicate_minutes);
    config.artist_separation_minutes = separation(playback.duplicate_artist_minutes.unwrap_or(playback.duplicate_minutes));
}

/// Whether anything that is imported has times in the zone of the station.
pub(super) fn has_times(station: &Station, chosen: &[i64], with_streamers: bool) -> bool {
    let is_chosen = |playlist: &Playlist| chosen.contains(&playlist.id);
    let is_imported =
        |playlist: &Playlist| is_chosen(playlist) && matches!(playlist.source, PlaylistSource::Songs | PlaylistSource::Playlists);
    let is_in_group = |playlist: &Playlist| {
        station
            .playlists
            .iter()
            .any(|group| is_chosen(group) && has_member(group, playlist))
    };
    station.playlists.iter().any(|playlist| {
        let has_items = own_times(playlist).next().is_some() || is_in_group(playlist) && !playlist.schedule.is_empty();
        is_imported(playlist) && has_items
    }) || with_streamers && station.streamers.iter().any(|streamer| !streamer.schedule.is_empty())
}

/// Servers and AzuraCast often have different names for UTC.
pub(super) fn is_same_zone(a: &str, b: &str) -> bool {
    fn known(zone: &str) -> &str {
        match zone.trim_start_matches("Etc/") {
            "" | "UTC" | "UCT" | "GMT" | "Universal" | "Zulu" | "Greenwich" => "UTC",
            _ => zone,
        }
    }
    known(a) == known(b)
}

struct Planner<'a> {
    today: NaiveDate,
    station: &'a Station,
    /// Those that were chosen.
    groups: Vec<&'a Playlist>,
    /// Those that only divide the day between their members, see
    /// [`has_dayparts`].
    dayparts: HashSet<i64>,
    /// Members that are in no clock because of their times or intervals.
    left_out: Vec<&'a Playlist>,
    plan: Plan<'a>,
}

/// When a playlist plays other than as a member of a group.
enum Turns {
    Never,
    Always,
    /// At these times, but not at those of `covers`, when a group with it is
    /// on.
    Scheduled {
        items: Vec<ScheduleItem>,
        covers: Vec<ScheduleItem>,
        /// They are only a part of a group that is always on, which AzuraCast
        /// asks after everything with times.
        in_background: bool,
    },
}

/// When the groups with a playlist are on.
#[derive(Default)]
struct Cover {
    always: bool,
    times: Vec<ScheduleItem>,
}

impl Cover {
    fn add(&mut self, other: Self) {
        self.always |= other.always;
        self.times.extend(other.times);
    }
}

impl<'a> Planner<'a> {
    fn note(&mut self, code: NoticeCode, playlist: &Playlist) {
        self.plan.notices.push(PlanNotice {
            code,
            name: Some(name_of(playlist)),
            count: None,
        });
    }

    fn note_count(&mut self, code: NoticeCode, playlist: &Playlist, count: usize) {
        if count > 0 {
            self.plan.notices.push(PlanNotice {
                code,
                name: Some(name_of(playlist)),
                count: Some(count as u64),
            });
        }
    }

    fn note_states(&mut self, playlists: &[&Playlist]) {
        for playlist in playlists {
            match playlist.source {
                PlaylistSource::Remote => self.note(NoticeCode::PlaylistRemote, playlist),
                PlaylistSource::Requests => self.note(NoticeCode::PlaylistRequests, playlist),
                // Without members it becomes nothing.
                PlaylistSource::Playlists => {}
                PlaylistSource::Songs if !playlist.enabled => self.note(NoticeCode::PlaylistDisabled, playlist),
                PlaylistSource::Songs if playlist.kind == PlaylistType::Advanced => self.note(NoticeCode::PlaylistAdvanced, playlist),
                PlaylistSource::Songs => {}
            }
        }
    }

    fn add_clocks(&mut self, playlists: &[&'a Playlist]) {
        let mut names = Names::default();
        for group in self.groups.clone() {
            let is_nested = |playlist: &Playlist| is_group(playlist) && has_member(group, playlist);
            if self.station.playlists.iter().any(is_nested) {
                self.note(NoticeCode::GroupNested, group);
            }
            let (limited, members): (Vec<_>, Vec<_>) = group
                .members
                .iter()
                .filter_map(|member| {
                    let playlist = playlists.iter().find(|playlist| playlist.id == member.playlist_id)?;
                    (playlist.source == PlaylistSource::Songs && airs(playlist)).then_some((*member, *playlist))
                })
                // A clock would play it at any time.
                .partition(|(_, playlist)| playlist.kind != PlaylistType::Standard || !playlist.schedule.is_empty());
            for (_, playlist) in limited {
                if !self.is_daypart(playlist) && self.left_out.iter().all(|other| other.id != playlist.id) {
                    self.left_out.push(playlist);
                }
            }
            let items: Vec<PlannedItem> = members
                .into_iter()
                .map(|(member, playlist)| {
                    let content = if playlist.is_jingle {
                        ItemContent::JingleSet(playlist.id)
                    } else {
                        ItemContent::Playlist(playlist.id)
                    };
                    let count = if member.full_cycle {
                        i32::try_from(playlist.media.len()).unwrap_or(MAX_CLOCK_COUNT)
                    } else {
                        member.count
                    };
                    PlannedItem {
                        content,
                        count: count.clamp(1, MAX_CLOCK_COUNT),
                        mode: mode(playlist.order),
                    }
                })
                .take(MAX_CLOCK_ITEMS)
                .collect();
            // Jingles alone do not fill the queue.
            if !items.iter().any(|item| matches!(item.content, ItemContent::Playlist(_))) {
                continue;
            }

            if !group.enabled {
                self.note(NoticeCode::PlaylistDisabled, group);
            } else if group.kind != PlaylistType::Standard {
                self.note(NoticeCode::GroupUnused, group);
            }
            if group.order != Order::Sequential {
                self.note(NoticeCode::GroupOrder, group);
            }
            self.plan.clocks.push(PlannedClock {
                id: group.id,
                name: names.free(&name_of(group)),
                items,
            });
        }
    }

    fn has_clock(&self, group: &Playlist) -> bool {
        self.plan.clocks.iter().any(|clock| clock.id == group.id)
    }

    fn turns(&self, playlist: &Playlist) -> Turns {
        if self.is_daypart(playlist) {
            // Its group plays nothing else then, so the times stay whole.
            let group_times = self.cover(playlist, |group| self.dayparts.contains(&group.id));
            let mut items = Vec::new();
            for item in &playlist.schedule {
                if !item.only_in_groups || group_times.always {
                    items.push(item.clone());
                } else {
                    items.extend(self.common(item, &group_times.times));
                }
            }
            return Turns::Scheduled {
                items,
                covers: Vec::new(),
                in_background: group_times.always,
            };
        }
        if own_times(playlist).next().is_some() {
            // Groups are left out of clocks. A group without one takes the
            // place of none of them.
            let cover = self.cover(playlist, |group| !is_group(playlist) || self.has_clock(group));
            return if cover.always {
                Turns::Never
            } else {
                Turns::Scheduled {
                    items: own_times(playlist).cloned().collect(),
                    covers: cover.times,
                    in_background: false,
                }
            };
        }
        // Also in groups that are switched off or were not chosen.
        let is_member = self.station.playlists.iter().any(|group| has_member(group, playlist));
        // One that is left out of the clock around it can still be a program.
        let is_nested = is_group(playlist) && playlist.schedule.is_empty() && self.groups.iter().any(|group| has_member(group, playlist));
        if is_member && !is_nested {
            Turns::Never
        } else {
            Turns::Always
        }
    }

    /// Whether it is on because of a group that cuts off the song on air.
    fn is_cut_in(&self, playlist: &Playlist) -> bool {
        let mut groups = self.groups.iter().filter(|group| self.dayparts.contains(&group.id));
        groups.any(|group| group.interrupts && has_member(group, playlist))
    }

    /// Whether the playlist has a part of the day of its own in a group.
    fn is_daypart(&self, playlist: &Playlist) -> bool {
        self.groups
            .iter()
            .any(|group| self.dayparts.contains(&group.id) && has_member(group, playlist) && !is_group(playlist))
    }

    /// When those of the chosen groups with the playlist are on that `counts`
    /// accepts.
    fn cover(&self, playlist: &Playlist, counts: impl Fn(&Playlist) -> bool) -> Cover {
        let mut cover = Cover::default();
        for group in self.groups.iter().filter(|group| has_member(group, playlist) && counts(group)) {
            cover.add(self.group_times(group, &mut Vec::new()));
        }
        cover
    }

    /// When the group is on. One within others is on only while one of them
    /// is, too. `path` has the groups that led to it.
    fn group_times(&self, group: &Playlist, path: &mut Vec<i64>) -> Cover {
        if !group.enabled || path.contains(&group.id) {
            return Cover::default();
        }
        path.push(group.id);
        let mut is_member = false;
        let mut outer = Cover::default();
        for other in self.groups.iter().filter(|other| has_member(other, group)) {
            is_member = true;
            outer.add(self.group_times(other, path));
        }
        path.pop();
        if group.schedule.is_empty() {
            outer.always |= !is_member;
            return outer;
        }
        let times = if !is_member || outer.always {
            group.schedule.clone()
        } else {
            group.schedule.iter().flat_map(|item| self.common(item, &outer.times)).collect()
        };
        Cover { always: false, times }
    }

    /// The part of an item that is within other times.
    fn common(&self, item: &ScheduleItem, others: &[ScheduleItem]) -> Vec<ScheduleItem> {
        outside(item, &outside(item, others, self.today), self.today)
    }

    /// Returns the weight of everything with songs that AzuraCast mixes.
    fn add_auto_dj(&mut self, playlists: &[&Playlist]) -> i64 {
        let (always, never): (Vec<&Playlist>, Vec<&Playlist>) = playlists
            .iter()
            .copied()
            .filter(|playlist| airs(playlist) && playlist.kind == PlaylistType::Standard && own_times(playlist).next().is_none())
            .partition(|playlist| matches!(self.turns(playlist), Turns::Always));
        let mut songs: Vec<&Playlist> = always.iter().copied().filter(|playlist| is_songs(playlist)).collect();
        let groups: Vec<&Playlist> = always.iter().copied().filter(|group| self.has_clock(group)).collect();
        // Every station has a playlist from the start, which many leave empty.
        if !groups.is_empty() || songs.iter().any(|playlist| !playlist.media.is_empty()) {
            songs.retain(|playlist| !playlist.media.is_empty());
        }

        let mut unused = groups.clone();
        unused.extend(never.into_iter().filter(|group| self.has_clock(group)));
        self.plan.auto_dj = match songs[..] {
            [] if groups.is_empty() => None,
            [] => {
                // One within another group is only a part of the program.
                let is_member = |group: &Playlist| self.groups.iter().any(|other| has_member(other, group));
                let index = groups.iter().position(|group| !is_member(group)).unwrap_or(0);
                Some(AutoDj::Clock(unused.remove(index).id))
            }
            [playlist] => Some(AutoDj::Playlist {
                id: playlist.id,
                mode: mode(playlist.order),
            }),
            [first, ..] => {
                let same_order = songs.iter().all(|playlist| playlist.order == first.order);
                if !same_order {
                    self.plan.notices.push(PlanNotice {
                        code: NoticeCode::OrdersMixed,
                        name: None,
                        count: None,
                    });
                }
                Some(AutoDj::Weighted {
                    playlists: songs
                        .iter()
                        .map(|playlist| (playlist.id, playlist.weight.clamp(1, MAX_WEIGHT)))
                        .collect(),
                    mode: if same_order { mode(first.order) } else { AutoDjMode::Shuffle },
                })
            }
        };
        for group in unused {
            self.note(NoticeCode::GroupUnused, group);
        }
        songs.iter().chain(&groups).map(|playlist| i64::from(playlist.weight.max(1))).sum()
    }

    fn add_jingles(&mut self, playlists: &[&Playlist], songs_weight: i64) {
        let mut names = Names::default();
        for playlist in playlists.iter().filter(|playlist| is_jingles(playlist)) {
            let rules = match self.turns(playlist) {
                _ if playlist.kind == PlaylistType::Advanced => Vec::new(),
                Turns::Never => Vec::new(),
                Turns::Always => self.rules(playlist, None, songs_weight),
                Turns::Scheduled { items, covers, .. } => {
                    let items = self.upcoming(playlist, &items);
                    let items = items.into_iter().flat_map(|item| outside(item, &covers, self.today)).collect();
                    self.rules(playlist, Some(items), songs_weight)
                }
            };
            if playlist.enabled && !rules.is_empty() {
                self.note_interrupting(playlist);
            }
            self.plan.jingle_sets.push(PlannedSet {
                id: playlist.id,
                name: names.free(&name_of(playlist)),
                order: match playlist.order {
                    Order::Shuffle => PlaybackOrder::Shuffle,
                    Order::Random => PlaybackOrder::Random,
                    Order::Sequential => PlaybackOrder::Sequential,
                },
                rules,
            });
        }
    }

    /// Without `items` it plays at all times.
    fn rules(&mut self, playlist: &Playlist, items: Option<Vec<ScheduleItem>>, songs_weight: i64) -> Vec<RuleSettings> {
        let weight = i64::from(playlist.weight.max(1));
        let songs_between = ((2 * songs_weight + weight) / (2 * weight)).clamp(1, MAX_EVERY_SONGS.into()) as i32;
        let base = RuleSettings {
            name: String::new(),
            enabled: playlist.enabled,
            trigger: Trigger::Song,
            placement: Placement::After,
            playlist_id: None,
            match_title: String::new(),
            match_artist: String::new(),
            match_album: String::new(),
            every_n: 1,
            every_minutes: 60,
            days: Vec::new(),
            times: Vec::new(),
            window_start: None,
            window_end: None,
            holiday_rule: HolidayRule::Any,
            validity: Validity::default(),
            play: PlaySettings::default(),
        };
        let every = match playlist.kind {
            PlaylistType::EverySongs(songs) => RuleSettings {
                every_n: songs.clamp(1, MAX_EVERY_SONGS),
                ..base
            },
            PlaylistType::EveryMinutes(minutes) => RuleSettings {
                trigger: Trigger::Interval,
                every_minutes: minutes.clamp(1, MAX_EVERY),
                ..base
            },
            PlaylistType::Hourly(minute) => RuleSettings {
                trigger: Trigger::Schedule,
                times: (0..24)
                    .filter_map(|hour| NaiveTime::from_hms_opt(hour, minute_of_hour(minute), 0))
                    .collect(),
                ..base
            },
            PlaylistType::Standard | PlaylistType::Advanced => RuleSettings {
                every_n: songs_between,
                ..base
            },
        };
        let has_no_times = items.is_none();
        let items = items.unwrap_or_default();
        let rules = if has_no_times {
            vec![every]
        } else {
            items.iter().flat_map(|item| scheduled_rules(&every, item)).collect()
        };
        if playlist.enabled {
            if playlist.kind == PlaylistType::Standard && rules.iter().any(|rule| rule.trigger == Trigger::Song) {
                self.note_count(NoticeCode::JingleWeight, playlist, songs_between as usize);
            }
            if items.iter().any(|item| item.loop_once && item.start != item.end) {
                self.note(NoticeCode::ScheduleLoopOnce, playlist);
            }
        }
        rules
    }

    /// The times that are still to come.
    fn upcoming<'i>(&mut self, playlist: &Playlist, items: &'i [ScheduleItem]) -> Vec<&'i ScheduleItem> {
        let upcoming: Vec<&ScheduleItem> = items.iter().filter(|item| next_date(item, self.today).is_some()).collect();
        self.note_count(NoticeCode::ScheduleExpired, playlist, items.len() - upcoming.len());
        upcoming
    }

    /// Returns the playlists that have to be charts, to play once in a slot.
    fn add_slots(&mut self, playlists: &[&Playlist]) -> HashSet<i64> {
        let mut scheduled: Vec<&Playlist> = playlists
            .iter()
            .filter(|playlist| airs(playlist) && playlist.kind == PlaylistType::Standard && !playlist.schedule.is_empty())
            .filter(|playlist| is_songs(playlist) || self.has_clock(playlist))
            .copied()
            .collect();
        // The first of the heaviest keep their times.
        scheduled.sort_by_key(|playlist| std::cmp::Reverse(playlist.weight));

        let mut charts = HashSet::new();
        let mut airings = HashMap::new();
        let mut covers = HashMap::new();
        let mut times = Vec::new();
        for playlist in &scheduled {
            match self.turns(playlist) {
                Turns::Scheduled {
                    items,
                    covers: covered,
                    in_background,
                } => {
                    covers.insert(playlist.id, covered);
                    let rank = if is_songs(playlist) && playlist.media.is_empty() {
                        Rank::Empty
                    } else if in_background {
                        Rank::Background
                    } else {
                        Rank::Show
                    };
                    times.push((*playlist, items, rank));
                }
                // Without times of its own it was noted with AutoDJ.
                _ if is_group(playlist) && own_times(playlist).next().is_some() => self.note(NoticeCode::GroupUnused, playlist),
                _ => {}
            }
        }
        let mut wishes = Vec::new();
        for (playlist, items, rank) in &times {
            let items = self.upcoming(playlist, items);
            if items.is_empty() {
                continue;
            }
            let is_clock = !is_songs(playlist);
            let one_song = playlist.media.len() <= 1;
            let once_through = items.iter().all(|item| item.loop_once) && (one_song || playlist.order == Order::Sequential);
            if !is_clock && (once_through || playlist.single_track && one_song) {
                charts.insert(playlist.id);
            } else if playlist.single_track || items.iter().any(|item| item.loop_once) {
                self.note(NoticeCode::ScheduleLoopOnce, playlist);
            }
            let airing = Airing {
                program: if is_clock {
                    AiringProgram::Clock(playlist.id)
                } else {
                    AiringProgram::Playlist(playlist.id)
                },
                name: name_of(playlist),
                start_mode: if playlist.interrupts || self.is_cut_in(playlist) {
                    StartMode::Exact
                } else {
                    StartMode::Next
                },
                mode: (!is_clock && !charts.contains(&playlist.id)).then(|| mode(playlist.order)),
            };
            airings.insert(playlist.id, airing);
            wishes.extend(items.into_iter().map(|item| Wish {
                playlist: playlist.id,
                item,
                rank: *rank,
            }));
        }

        let timetable = timetable::fit(wishes, &covers, self.today);
        for playlist in &scheduled {
            let cut = timetable.cut.get(&playlist.id).copied().unwrap_or(0);
            self.note_count(NoticeCode::ScheduleOverlap, playlist, cut as usize);
            // It starts from the top in each part.
            if charts.contains(&playlist.id) && timetable.split.contains(&playlist.id) {
                self.note(NoticeCode::ScheduleLoopOnce, playlist);
            }
        }
        let airing = |owner: Owner| {
            let airing: Airing = airings[&owner.playlist].clone();
            // As it is, a playlist begins with its first song each time.
            let mode = airing.mode.filter(|mode| !owner.restarts || *mode != AutoDjMode::Sequential);
            Airing { mode, ..airing }
        };
        self.plan.slots = timetable.slots.into_iter().map(|(owner, slot)| (airing(owner), slot)).collect();
        self.plan.events = timetable.events.into_iter().map(|(owner, event)| (airing(owner), event)).collect();
        charts
    }

    fn add_playlists(&mut self, playlists: &[&'a Playlist], charts: &HashSet<i64>) {
        let songs = playlists.iter().filter(|playlist| is_songs(playlist));
        self.plan.playlists = songs
            .map(|playlist| PlannedPlaylist {
                id: playlist.id,
                name: name_of(playlist),
                description: paragraphs(&playlist.description),
                mode: if charts.contains(&playlist.id) {
                    PlaylistMode::Chart
                } else {
                    PlaylistMode::Standard
                },
                media: &playlist.media,
            })
            .collect();
    }

    fn add_rotations(&mut self, playlists: &[&Playlist]) {
        let mut rotations = Vec::new();
        for playlist in playlists.iter().filter(|playlist| is_songs(playlist) && airs(playlist)) {
            // AzuraCast asks them in this order, those with times first.
            let (rank, pace, every, minute) = match playlist.kind {
                PlaylistType::Hourly(minute) => (0, Pace::Hourly, 1, minute_of_hour(minute) as i16),
                PlaylistType::EverySongs(songs) => (1, Pace::Songs, songs.clamp(1, MAX_EVERY), 0),
                PlaylistType::EveryMinutes(minutes) => (2, Pace::Minutes, minutes.clamp(1, MAX_EVERY), 0),
                PlaylistType::Standard | PlaylistType::Advanced => continue,
            };
            let turns = self.turns(playlist);
            let rotation = |days: Vec<i16>, window| PlannedRotation {
                playlist: playlist.id,
                name: name_of(playlist),
                pace,
                every,
                minute_of_hour: minute,
                mode: mode(playlist.order),
                days,
                window,
            };
            let (items, covers) = match turns {
                Turns::Never => continue,
                Turns::Always => {
                    self.note_interrupting(playlist);
                    rotations.push(((rank, 1), rotation(Vec::new(), None)));
                    continue;
                }
                Turns::Scheduled { items, covers, .. } => (items, covers),
            };
            // It has no dates, so only what is covered in every week is left
            // out.
            let (dated, weekly): (Vec<_>, Vec<_>) = covers.into_iter().partition(is_dated);
            let items: Vec<ScheduleItem> = self
                .upcoming(playlist, &items)
                .into_iter()
                .flat_map(|item| outside(item, &weekly, self.today))
                .collect();
            if items.is_empty() {
                continue;
            }
            self.note_interrupting(playlist);
            let is_covered = |item: &ScheduleItem| outside(item, &dated, self.today) != [item.clone()];
            if items.iter().any(|item| is_dated(item) || is_covered(item)) {
                self.note(NoticeCode::ScheduleDatesDropped, playlist);
            }
            if items.iter().any(|item| item.loop_once) {
                self.note(NoticeCode::ScheduleLoopOnce, playlist);
            }
            rotations.extend(
                items
                    .iter()
                    .map(|item| ((rank, 0), rotation(days(item), Some((item.start, end_of(item)))))),
            );
        }
        rotations.sort_by_key(|(place, _)| *place);
        self.plan.rotations = rotations.into_iter().map(|(_, rotation)| rotation).collect();
    }

    fn note_interrupting(&mut self, playlist: &Playlist) {
        if playlist.interrupts {
            self.note(NoticeCode::PlaylistInterrupts, playlist);
        }
    }

    /// Notes what depends on whether anything plays a playlist.
    fn note_played(&mut self, playlists: &[&Playlist]) {
        let played = self.played();
        for playlist in std::mem::take(&mut self.left_out) {
            if !played.contains(&playlist.id) {
                self.note(NoticeCode::GroupMemberTimes, playlist);
            }
        }
        for playlist in playlists
            .iter()
            .filter(|playlist| playlist.is_merged && played.contains(&playlist.id))
        {
            // One file is a block of its own.
            if is_group(playlist) || playlist.media.len() > 1 {
                self.note(NoticeCode::PlaylistMerged, playlist);
            }
        }
    }

    /// Everything that plays in some way.
    fn played(&self) -> HashSet<i64> {
        let plan = &self.plan;
        let mut played: HashSet<i64> = match &plan.auto_dj {
            None => HashSet::new(),
            Some(AutoDj::Playlist { id, .. } | AutoDj::Clock(id)) => HashSet::from([*id]),
            Some(AutoDj::Weighted { playlists, .. }) => playlists.iter().map(|(id, _)| *id).collect(),
        };
        let airings = plan
            .slots
            .iter()
            .map(|(airing, _)| airing)
            .chain(plan.events.iter().map(|(airing, _)| airing));
        played.extend(airings.map(|airing| match airing.program {
            AiringProgram::Playlist(id) | AiringProgram::Clock(id) => id,
        }));
        let used_clocks = plan.clocks.iter().filter(|clock| played.contains(&clock.id));
        let items: Vec<i64> = used_clocks
            .flat_map(|clock| &clock.items)
            .map(|item| match item.content {
                ItemContent::Playlist(id) | ItemContent::JingleSet(id) => id,
            })
            .collect();
        played.extend(items);
        played.extend(plan.rotations.iter().map(|rotation| rotation.playlist));
        let sets = plan.jingle_sets.iter().filter(|set| set.rules.iter().any(|rule| rule.enabled));
        played.extend(sets.map(|set| set.id));
        played
    }
}

fn is_group(playlist: &Playlist) -> bool {
    playlist.source == PlaylistSource::Playlists
}

fn has_member(group: &Playlist, playlist: &Playlist) -> bool {
    is_group(group) && group.members.iter().any(|member| member.playlist_id == playlist.id)
}

/// Whether every member that plays has times of its own. Such a group needs no
/// clock: its members play in slots.
fn has_dayparts(group: &Playlist, playlists: &[&Playlist]) -> bool {
    let is_member = |playlist: &Playlist| playlist.source == PlaylistSource::Songs && airs(playlist) && has_member(group, playlist);
    let mut members = playlists.iter().filter(|playlist| is_member(playlist)).peekable();
    group.enabled
        && group.kind == PlaylistType::Standard
        && members.peek().is_some()
        && members.all(|playlist| !playlist.schedule.is_empty())
}

/// Times at which it plays on its own, not only in its groups.
fn own_times(playlist: &Playlist) -> impl Iterator<Item = &ScheduleItem> {
    playlist.schedule.iter().filter(|item| !item.only_in_groups)
}

fn is_dated(item: &ScheduleItem) -> bool {
    item.start_date.is_some() || item.end_date.is_some()
}

fn is_songs(playlist: &Playlist) -> bool {
    playlist.source == PlaylistSource::Songs && !playlist.is_jingle
}

fn is_jingles(playlist: &Playlist) -> bool {
    playlist.source == PlaylistSource::Songs && playlist.is_jingle
}

/// Whether AzuraCast plays it at all.
fn airs(playlist: &Playlist) -> bool {
    playlist.enabled && playlist.kind != PlaylistType::Advanced
}

fn mode(order: Order) -> AutoDjMode {
    match order {
        Order::Shuffle => AutoDjMode::Shuffle,
        Order::Random => AutoDjMode::Random,
        Order::Sequential => AutoDjMode::Sequential,
    }
}

fn minute_of_hour(minute: i16) -> u32 {
    minute.clamp(0, 59).unsigned_abs().into()
}

/// Every day once; none stands for all of them.
fn days(item: &ScheduleItem) -> Vec<i16> {
    let mut days: Vec<i16> = item.days.iter().copied().filter(|day| (0..7).contains(day)).collect();
    days.sort_unstable();
    days.dedup();
    days
}

/// The rule `every` during the time of `item`. Dates, and the days of clock
/// times, are those a jingle airs on, so the part of a night after midnight
/// needs a rule of its own. Without them every night is the same.
fn scheduled_rules(every: &RuleSettings, item: &ScheduleItem) -> Vec<RuleSettings> {
    let has_times = every.trigger == Trigger::Schedule;
    let ends_next_day = item.start > item.end && item.end != NaiveTime::MIN;
    if ends_next_day && (is_dated(item) || has_times && !item.days.is_empty()) {
        let next = |date: Option<NaiveDate>| date.map(|date| date + Days::new(1));
        let before_midnight = ScheduleItem {
            end: NaiveTime::MIN,
            ..item.clone()
        };
        let after_midnight = ScheduleItem {
            start: NaiveTime::MIN,
            start_date: next(item.start_date),
            end_date: next(item.end_date),
            days: item.days.iter().map(|day| (day + 1) % 7).collect(),
            ..item.clone()
        };
        return [before_midnight, after_midnight]
            .iter()
            .flat_map(|part| scheduled_rules(every, part))
            .collect();
    }

    let rule = RuleSettings {
        days: days(item),
        validity: Validity {
            valid_from: item.start_date,
            valid_until: item.end_date,
        },
        ..every.clone()
    };
    if item.start == item.end {
        return vec![RuleSettings {
            trigger: Trigger::Schedule,
            times: vec![item.start],
            ..rule
        }];
    }
    if !has_times {
        return vec![RuleSettings {
            window_start: Some(item.start),
            window_end: Some(item.end),
            ..rule
        }];
    }
    let is_within = |time: NaiveTime| {
        if item.start < item.end {
            item.start <= time && time < item.end
        } else {
            item.start <= time || time < item.end
        }
    };
    let times: Vec<NaiveTime> = every.times.iter().copied().filter(|time| is_within(*time)).collect();
    if times.is_empty() {
        return Vec::new();
    }
    vec![RuleSettings { times, ..rule }]
}

fn name_of(playlist: &Playlist) -> String {
    match one_line(&playlist.name, MAX_NAME_CHARS) {
        name if name.is_empty() => format!("Playlist {}", playlist.id),
        name => name,
    }
}

/// Names that only one clock or jingle set of a station can have.
#[derive(Default)]
struct Names(HashSet<String>);

impl Names {
    /// The name, or the first free one with a number behind it.
    fn free(&mut self, wanted: &str) -> String {
        let mut name = wanted.to_owned();
        let mut number = 1;
        while !self.0.insert(name.clone()) {
            number += 1;
            let suffix = format!(" ({number})");
            name = one_line(wanted, MAX_NAME_CHARS - suffix.len()) + &suffix;
        }
        name
    }
}
