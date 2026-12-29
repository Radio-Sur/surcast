//! Saves the playlists of the new stations and what plays them, as planned by
//! [`super::program`].

use std::collections::{HashMap, HashSet};

use chrono::{Local, NaiveDate};
use sqlx::PgConnection;
use uuid::Uuid;

use super::error::ImportError;
use super::job::{Files, Job, Saved};
use super::models::NoticeCode;
use super::program::{self, Airing, AiringProgram, AutoDj, ItemContent, Plan};
use super::source::Playback;
use crate::errors::DbResult;
use crate::jingles::models::{SaveRuleRequest, SaveSetRequest};
use crate::jingles::repository as jingles;
use crate::playlists::repository as playlists;
use crate::scheduling::models::{
    AutoDjMode, ClockSource, DateLimits, EventInput, SaveClockItem, SaveRotationRequest, ScheduleInput, SlotProgram, SourceType,
};
use crate::scheduling::repository as scheduling;
use crate::stations::handlers::nowplaying::TIME_ZONE;
use crate::util::slugify;

pub(super) async fn save(conn: &mut PgConnection, job: &Job, files: &Files, saved: &mut Saved) -> Result<(), ImportError> {
    save_from(conn, job, files, saved, Local::now().date_naive()).await
}

/// `today` decides what is in the past.
async fn save_from(conn: &mut PgConnection, job: &Job, files: &Files, saved: &mut Saved, today: NaiveDate) -> Result<(), ImportError> {
    for (station, choice, station_id) in job.stations() {
        job.monitor.check()?;
        let name = saved.station_names.get(&station.id).unwrap_or(&station.name).clone();
        let has_times = program::has_times(station, &choice.playlists, choice.streamers);
        if has_times && !program::is_same_zone(&station.timezone, &TIME_ZONE) {
            job.monitor
                .notice(Some(&name), NoticeCode::ScheduleTimezone, Some(&station.timezone));
        }
        let plan = program::plan(station, &choice.playlists, today);
        for notice in &plan.notices {
            match notice.count {
                Some(count) => job.monitor.notice_count(Some(&name), notice.code, notice.name.as_deref(), count),
                None => job.monitor.notice(Some(&name), notice.code, notice.name.as_deref()),
            }
        }

        let mut target = Target {
            job,
            station_id,
            playlists: HashMap::new(),
            jingle_sets: HashMap::new(),
            clocks: HashMap::new(),
        };
        target.save_playlists(&mut *conn, &plan, files).await?;
        target.save_jingles(&mut *conn, &plan, files).await?;
        target.save_clocks(&mut *conn, &plan).await?;
        let playback = choice.settings.then_some(&station.playback);
        target.save_auto_dj(&mut *conn, &plan, playback).await?;
        target.save_schedule(&mut *conn, &plan).await?;
        target.save_rotations(&mut *conn, &plan).await?;
        saved.playlists.extend(target.playlists);
    }
    Ok(())
}

/// A new station with what it has so far, by the numbers of the playlists.
struct Target<'a> {
    job: &'a Job,
    station_id: Uuid,
    playlists: HashMap<i64, Uuid>,
    jingle_sets: HashMap<i64, Uuid>,
    clocks: HashMap<i64, Uuid>,
}

impl Target<'_> {
    fn count_program(&self, count: usize) {
        self.job.monitor.count(|counts| counts.program += count as u64);
    }

    async fn save_playlists(&mut self, conn: &mut PgConnection, plan: &Plan<'_>, files: &Files) -> Result<(), ImportError> {
        for playlist in &plan.playlists {
            self.job.monitor.check()?;
            let id = Uuid::new_v4();
            let (name, slug) = (&playlist.name, slugify(&playlist.name));
            playlists::insert_playlist(&mut *conn, id, name, &playlist.description, &slug, self.job.user_id, playlist.mode).await?;
            // Two files can be the same song.
            let mut seen = HashSet::new();
            let songs: Vec<Uuid> = playlist
                .media
                .iter()
                .filter_map(|media| files.songs.get(media).copied())
                .filter(|song| seen.insert(*song))
                .collect();
            sqlx::query(
                "INSERT INTO playlist_songs (playlist_id, song_id, position)
                 SELECT $1, song, place::int - 1 FROM UNNEST($2::uuid[]) WITH ORDINALITY AS songs(song, place)",
            )
            .bind(id)
            .bind(&songs)
            .execute(&mut *conn)
            .await
            .db_error("failed to fill an imported playlist")?;
            self.playlists.insert(playlist.id, id);
            self.job.monitor.count(|counts| counts.playlists += 1);
        }
        Ok(())
    }

    async fn save_jingles(&mut self, conn: &mut PgConnection, plan: &Plan<'_>, files: &Files) -> Result<(), ImportError> {
        for set in &plan.jingle_sets {
            self.job.monitor.check()?;
            let request = SaveSetRequest {
                name: set.name.clone(),
                playback_order: set.order,
                show_title: false,
                keep_in_recordings: false,
            };
            let set_id = jingles::insert_set(&mut *conn, self.station_id, &request).await?;
            let clips = files.jingles.get(&set.id).map(Vec::as_slice).unwrap_or_default();
            for jingle in clips {
                jingles::insert_jingle_in(&mut *conn, self.station_id, set_id, jingle).await?;
            }
            for rule in &set.rules {
                let request = SaveRuleRequest {
                    set_id,
                    settings: rule.clone(),
                };
                jingles::insert_rule(&mut *conn, self.station_id, &request).await?;
            }
            self.jingle_sets.insert(set.id, set_id);
            self.job.monitor.count(|counts| counts.jingles += clips.len() as u64);
            self.count_program(set.rules.len());
        }
        Ok(())
    }

    async fn save_clocks(&mut self, conn: &mut PgConnection, plan: &Plan<'_>) -> Result<(), ImportError> {
        for clock in &plan.clocks {
            let Some(row) = scheduling::insert_clock(&mut *conn, self.station_id, &clock.name).await? else {
                return Err(ImportError::Failed(format!("The clock {} exists already", clock.name)));
            };
            let items: Vec<SaveClockItem> = clock
                .items
                .iter()
                .map(|item| {
                    let (source_type, playlist_id, jingle_set_id) = match item.content {
                        ItemContent::Playlist(id) => (ClockSource::Playlist, Some(self.playlists[&id]), None),
                        ItemContent::JingleSet(id) => (ClockSource::JingleSet, None, Some(self.jingle_sets[&id])),
                    };
                    SaveClockItem {
                        source_type,
                        playlist_id,
                        jingle_set_id,
                        count: item.count,
                        mode: item.mode,
                    }
                })
                .collect();
            scheduling::replace_clock_items(&mut *conn, row.id, &items).await?;
            self.clocks.insert(clock.id, row.id);
        }
        self.count_program(plan.clocks.len());
        Ok(())
    }

    /// Without `playback` the station keeps the settings of a new one.
    async fn save_auto_dj(&self, conn: &mut PgConnection, plan: &Plan<'_>, playback: Option<&Playback>) -> Result<(), ImportError> {
        let mut config = scheduling::find_auto_fill_config(&mut *conn, self.station_id)
            .await?
            .unwrap_or_default();
        match &plan.auto_dj {
            None => {}
            Some(AutoDj::Playlist { id, mode }) => {
                config.source_type = SourceType::Playlist;
                config.source_playlist_id = Some(self.playlists[id]);
                config.mode = *mode;
            }
            Some(AutoDj::Weighted { playlists, mode }) => {
                config.source_type = SourceType::WeightedPlaylists;
                config.mode = *mode;
                for (id, weight) in playlists {
                    scheduling::insert_auto_fill_playlist(&mut *conn, self.station_id, self.playlists[id], *weight).await?;
                }
            }
            Some(AutoDj::Clock(id)) => {
                config.source_type = SourceType::Clock;
                config.clock_id = Some(self.clocks[id]);
                config.mode = AutoDjMode::Shuffle;
            }
        }
        if let Some(playback) = playback {
            program::apply_playback(playback, plan.auto_dj.is_some(), &mut config);
        }
        scheduling::upsert_auto_fill_config(conn, self.station_id, &config).await?;
        Ok(())
    }

    async fn save_schedule(&self, conn: &mut PgConnection, plan: &Plan<'_>) -> Result<(), ImportError> {
        for (airing, slot) in &plan.slots {
            let schedule = ScheduleInput {
                day_of_week: slot.day_of_week,
                start_time: slot.start_time,
                end_time: slot.end_time,
                program: self.slot_program(airing),
                limits: DateLimits {
                    excluded_dates: slot.excluded_dates.clone(),
                    ..DateLimits::default()
                },
            };
            scheduling::insert_schedule(&mut *conn, self.station_id, &schedule).await?;
        }
        self.job.monitor.check()?;
        for (airing, event) in &plan.events {
            let event = EventInput {
                title: Some(airing.name.clone()),
                start_date: event.start_date,
                start_time: event.start_time,
                end_time: event.end_time,
                program: self.slot_program(airing),
                recurrence: event.recurrence.clone(),
                limits: DateLimits::default(),
            };
            scheduling::insert_event(&mut *conn, self.station_id, &event).await?;
        }
        self.count_program(plan.slots.len() + plan.events.len());
        Ok(())
    }

    fn slot_program(&self, airing: &Airing) -> SlotProgram {
        let (source_type, playlist_id, clock_id) = match airing.program {
            AiringProgram::Playlist(id) => (SourceType::Playlist, Some(self.playlists[&id]), None),
            AiringProgram::Clock(id) => (SourceType::Clock, None, Some(self.clocks[&id])),
        };
        SlotProgram {
            source_type,
            playlist_id,
            clock_id,
            start_mode: airing.start_mode,
            auto_dj_mode: airing.mode,
            ..SlotProgram::default()
        }
    }

    async fn save_rotations(&self, conn: &mut PgConnection, plan: &Plan<'_>) -> Result<(), ImportError> {
        for rotation in &plan.rotations {
            let request = SaveRotationRequest {
                playlist_id: self.playlists[&rotation.playlist],
                name: rotation.name.clone(),
                enabled: true,
                pace: rotation.pace,
                every: rotation.every,
                minute_of_hour: rotation.minute_of_hour,
                mode: rotation.mode,
                days: rotation.days.clone(),
                window_start: rotation.window.map(|(start, _)| start),
                window_end: rotation.window.map(|(_, end)| end),
            };
            scheduling::insert_rotation(&mut *conn, self.station_id, &request).await?;
        }
        self.count_program(plan.rotations.len());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use chrono::NaiveTime;

    use super::super::source::{GroupMember, Order, PlaylistSource, PlaylistType, ScheduleItem};
    use super::super::testsupport;
    use super::*;
    use crate::blocks::models::Trigger;
    use crate::jingles::repository::NewJingle;
    use crate::playlists::models::PlaylistMode;
    use crate::scheduling::models::{Pace, RecurrenceType, StartMode};
    use crate::scheduling::service::{Series, WeeklyHours};
    use crate::test_db::run_with_test_db;

    fn date(text: &str) -> NaiveDate {
        text.parse().unwrap()
    }

    fn time(text: &str) -> NaiveTime {
        NaiveTime::parse_from_str(text, "%H:%M").unwrap()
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

    fn jingle(name: &str) -> NewJingle {
        NewJingle {
            id: Uuid::new_v4(),
            name: name.into(),
            file_path: format!("/jingles/{name}.mp3"),
            file_size: 1,
            mime_type: "audio/mpeg",
            duration_ms: 4000,
            cue_in: 0.0,
            cue_out: 0.0,
            loudness: None,
            true_peak_db: None,
        }
    }

    #[tokio::test]
    async fn a_whole_program_is_saved_and_read_back() {
        run_with_test_db(async |db| {
            let user: Uuid =
                sqlx::query_scalar("INSERT INTO users (username, password_hash, role) VALUES ('importer', 'x', 'admin') RETURNING id")
                    .fetch_one(&**db)
                    .await
                    .unwrap();
            let mut files = Files::default();
            for media in 1..=3 {
                let song: Uuid = sqlx::query_scalar("INSERT INTO songs (title, file_path) VALUES ($1::text, $1::text) RETURNING id")
                    .bind(format!("song {media}"))
                    .fetch_one(&**db)
                    .await
                    .unwrap();
                files.songs.insert(media, song);
            }
            // The same song in another file.
            files.songs.insert(4, files.songs[&1]);
            files.jingles.insert(5, vec![jingle("one"), jingle("two")]);

            let mut station = testsupport::station(1, "Radio");
            station.timezone = "Mars/Olympus".into();
            station.playback.has_auto_dj = true;
            station.playback.queue_length = 7;
            station.playback.duplicate_minutes = 120;
            station.playback.duplicate_artist_minutes = Some(20_000);

            let mut rock = testsupport::playlist(1, "  Rock\u{0} & Pop ");
            rock.description = "All\nof it\u{0}".into();
            rock.media = vec![3, 1, 4, 99, 2];
            rock.weight = 5;
            let mut classic = testsupport::playlist(2, "Classic");
            classic.media = vec![2];
            let mut night = testsupport::playlist(3, "Night");
            night.media = vec![1, 2];
            night.weight = 9;
            night.interrupts = true;
            night.order = Order::Sequential;
            night.schedule = vec![ScheduleItem {
                loop_once: true,
                ..item("22:00", "02:00", &[6])
            }];
            let mut holidays = testsupport::playlist(4, "Holidays");
            holidays.media = vec![1];
            holidays.schedule = vec![ScheduleItem {
                start_date: Some(date("2026-02-01")),
                end_date: Some(date("2026-02-03")),
                ..item("21:00", "23:00", &[])
            }];
            let mut idents = testsupport::playlist(5, "Idents");
            idents.is_jingle = true;
            let mut block = testsupport::playlist(8, "Block songs");
            block.media = vec![2, 3];
            let mut power = testsupport::playlist(6, "Power");
            power.media = vec![3];
            power.kind = PlaylistType::EveryMinutes(45);
            let mut group = testsupport::playlist(7, "Block");
            group.source = PlaylistSource::Playlists;
            group.order = Order::Sequential;
            group.schedule = vec![item("10:00", "12:00", &[2])];
            group.members = [8, 5]
                .map(|playlist_id| GroupMember {
                    playlist_id,
                    count: 2,
                    full_cycle: false,
                })
                .to_vec();
            station.playlists = vec![night, rock, classic, holidays, idents, power, group, block];

            let source = testsupport::source(vec![station], Vec::new());
            let selection = testsupport::everything(&source);
            let job = testsupport::job(source, selection, testsupport::config(Path::new("/nowhere")), user);
            let station_id = job.station_ids[&1];
            sqlx::query(
                "WITH s AS (INSERT INTO stations (id, name, created_by) VALUES ($1, 'Radio (2)', $2) RETURNING id)
                         INSERT INTO station_auto_fill (station_id) SELECT id FROM s",
            )
            .bind(station_id)
            .bind(user)
            .execute(&**db)
            .await
            .unwrap();
            let mut saved = Saved::default();
            saved.station_names.insert(1, "Radio (2)".into());

            let mut tx = db.begin().await.unwrap();
            save_from(&mut tx, &job, &files, &mut saved, date("2026-01-05")).await.unwrap();
            tx.commit().await.unwrap();

            let id = |number: i64| saved.playlists[&number];
            let mut numbers: Vec<i64> = saved.playlists.keys().copied().collect();
            numbers.sort_unstable();
            assert_eq!(numbers, [1, 2, 3, 4, 6, 8]);
            let rock = playlists::find_playlist_by_id(db, id(1)).await.unwrap().unwrap();
            assert_eq!((rock.name.as_str(), rock.slug.as_deref()), ("Rock  & Pop", Some("rock-pop")));
            assert_eq!((rock.description.as_str(), rock.created_by), ("All\nof it", user));
            let songs = playlists::find_playlist_song_ids(db, id(1)).await.unwrap();
            assert_eq!(songs, [3, 1, 2].map(|media| files.songs[&media]));
            let night = playlists::find_playlist_by_id(db, id(3)).await.unwrap().unwrap();
            assert_eq!(night.mode, PlaylistMode::Chart);

            let auto_dj = scheduling::find_auto_fill_config(&**db, station_id).await.unwrap().unwrap();
            assert!(auto_dj.enabled);
            assert_eq!(
                (auto_dj.source_type, auto_dj.mode),
                (SourceType::WeightedPlaylists, AutoDjMode::Shuffle)
            );
            assert_eq!(auto_dj.songs_ahead, 7);
            assert_eq!((auto_dj.song_separation_minutes, auto_dj.artist_separation_minutes), (120, 10_080));
            let weighted = scheduling::find_auto_fill_playlists(db, station_id).await.unwrap();
            let weighted: Vec<(Uuid, i32)> = weighted.iter().map(|entry| (entry.playlist_id, entry.weight)).collect();
            assert_eq!(weighted, [(id(1), 5), (id(2), 3)]);

            let sets = jingles::list_sets(db, station_id).await.unwrap();
            let names: Vec<&str> = sets[0].jingles.iter().map(|jingle| jingle.name.as_str()).collect();
            assert_eq!((sets.len(), sets[0].name.as_str(), names), (1, "Idents", vec!["one", "two"]));
            let clocks = scheduling::list_clocks(db, station_id).await.unwrap();
            let items: Vec<_> = clocks[0]
                .items
                .iter()
                .map(|item| (item.playlist_id, item.jingle_set_id, item.count))
                .collect();
            assert_eq!(items, [(Some(id(8)), None, 2), (None, Some(sets[0].id), 2)]);
            // The jingles play in the group only.
            assert!(jingles::list_rules(db, station_id).await.unwrap().is_empty());

            let slots = scheduling::find_schedules_for_station(&**db, station_id).await.unwrap();
            let clock_slot = slots.iter().find(|slot| slot.program.source_type == SourceType::Clock).unwrap();
            assert_eq!((clock_slot.day_of_week, clock_slot.program.clock_id), (2, Some(clocks[0].clock.id)));
            let night_slot = slots.iter().find(|slot| slot.program.playlist_id == Some(id(3))).unwrap();
            assert_eq!(
                (night_slot.day_of_week, night_slot.start_time, night_slot.end_time),
                (6, time("22:00"), time("02:00"))
            );
            assert_eq!(
                (night_slot.program.start_mode, night_slot.program.auto_dj_mode),
                (StartMode::Exact, None)
            );
            assert_eq!(night_slot.limits.excluded_dates, [date("2026-02-01")]);
            assert_eq!(slots.len(), 2);
            assert!(!WeeklyHours::from(&slots[0]).overlaps(WeeklyHours::from(&slots[1])));

            let events = scheduling::find_events_for_station(&**db, station_id).await.unwrap();
            assert_eq!(events.len(), 2);
            assert_eq!(events[0].title.as_deref(), Some("Holidays"));
            assert_eq!(events[0].program.auto_dj_mode, Some(AutoDjMode::Shuffle));
            assert_eq!(events[0].recurrence.recurrence_type, RecurrenceType::Daily);
            assert_eq!(events[0].recurrence.recurrence_end_date, Some(date("2026-02-03")));
            assert_eq!((events[1].start_date, events[1].start_time), (date("2026-02-01"), time("23:00")));
            assert_eq!(Series::from(&events[0]).first_overlap(&Series::from(&events[1])), None);

            let rotations = scheduling::list_rotations(&**db, station_id).await.unwrap();
            let rotations: Vec<_> = rotations.iter().map(|one| (one.playlist_id, one.pace, one.every)).collect();
            assert_eq!(rotations, [(id(6), Pace::Minutes, 45)]);

            let counts = job.monitor.counts();
            assert_eq!((counts.playlists, counts.jingles, counts.program), (6, 2, 6));
            let zone = job
                .monitor
                .notices()
                .into_iter()
                .find(|notice| notice.code == NoticeCode::ScheduleTimezone)
                .unwrap();
            assert_eq!(
                (zone.station.as_deref(), zone.name.as_deref()),
                (Some("Radio (2)"), Some("Mars/Olympus"))
            );
        })
        .await;
    }

    #[tokio::test]
    async fn without_the_settings_auto_dj_only_gets_its_source() {
        run_with_test_db(async |db| {
            let user: Uuid =
                sqlx::query_scalar("INSERT INTO users (username, password_hash, role) VALUES ('importer', 'x', 'admin') RETURNING id")
                    .fetch_one(&**db)
                    .await
                    .unwrap();
            let mut station = testsupport::station(1, "Radio");
            station.playback.queue_length = 7;
            let mut rock = testsupport::playlist(1, "Rock");
            rock.order = Order::Random;
            let mut idents = testsupport::playlist(2, "Idents");
            idents.is_jingle = true;
            idents.kind = PlaylistType::Hourly(30);
            idents.schedule = vec![ScheduleItem {
                end_date: Some(date("2026-06-30")),
                ..item("22:00", "01:00", &[0])
            }];
            station.playlists = vec![rock, idents];
            let source = testsupport::source(vec![station], Vec::new());
            let mut selection = testsupport::everything(&source);
            selection.stations[0].settings = false;
            let job = testsupport::job(source, selection, testsupport::config(Path::new("/nowhere")), user);
            let station_id = job.station_ids[&1];
            sqlx::query("INSERT INTO stations (id, name, created_by) VALUES ($1, 'Radio', $2)")
                .bind(station_id)
                .bind(user)
                .execute(&**db)
                .await
                .unwrap();
            let mut saved = Saved::default();
            let mut tx = db.begin().await.unwrap();
            save_from(&mut tx, &job, &Files::default(), &mut saved, date("2026-01-05"))
                .await
                .unwrap();
            tx.commit().await.unwrap();

            let auto_dj = scheduling::find_auto_fill_config(&**db, station_id).await.unwrap().unwrap();
            assert_eq!(
                (auto_dj.source_playlist_id, auto_dj.mode),
                (Some(saved.playlists[&1]), AutoDjMode::Random)
            );
            assert_eq!(
                (auto_dj.enabled, auto_dj.songs_ahead, auto_dj.song_separation_minutes),
                (true, 4, 0)
            );

            let mut rules = jingles::list_rules(db, station_id).await.unwrap();
            rules.sort_by_key(|rule| rule.settings.days.clone());
            let rules: Vec<_> = rules.iter().map(|rule| &rule.settings).collect();
            assert!(rules.iter().all(|rule| rule.trigger == Trigger::Schedule));
            assert_eq!((&rules[0].days, &rules[0].times), (&vec![0], &vec![time("22:30"), time("23:30")]));
            assert_eq!((&rules[1].days, &rules[1].times), (&vec![1], &vec![time("00:30")]));
            assert_eq!(rules[1].validity.valid_until, Some(date("2026-07-01")));
        })
        .await;
    }
}
