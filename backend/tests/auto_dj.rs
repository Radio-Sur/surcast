//! What AutoDJ, clocks, rotations and separation put into the queue.
use chrono::{Datelike, Local, NaiveTime};
use sqlx::PgPool;
use surcast_backend::scheduling::service::fill_queue_from_schedule;
use uuid::Uuid;

struct Station {
    db: PgPool,
    id: Uuid,
    user: Uuid,
}

impl Station {
    async fn new(db: PgPool, songs_ahead: i32) -> Self {
        let user: Uuid = sqlx::query_scalar("INSERT INTO users (username, password_hash) VALUES ('dj', 'hash') RETURNING id")
            .fetch_one(&db)
            .await
            .unwrap();
        let id: Uuid = sqlx::query_scalar("INSERT INTO stations (name, created_by) VALUES ('AutoDJ', $1) RETURNING id")
            .bind(user)
            .fetch_one(&db)
            .await
            .unwrap();
        sqlx::query("INSERT INTO station_auto_fill (station_id, songs_ahead) VALUES ($1, $2)")
            .bind(id)
            .bind(songs_ahead)
            .execute(&db)
            .await
            .unwrap();
        Self { db, id, user }
    }

    /// Changes a column of the AutoDJ settings.
    async fn set(&self, assignment: &str) {
        sqlx::query(&format!("UPDATE station_auto_fill SET {assignment} WHERE station_id = $1"))
            .bind(self.id)
            .execute(&self.db)
            .await
            .unwrap();
    }

    /// A song of ten minutes, titled `title`.
    async fn song(&self, title: &str, artist: &str) -> Uuid {
        sqlx::query_scalar("INSERT INTO songs (title, artist, duration, file_path) VALUES ($1, $2, 600, $1) RETURNING id")
            .bind(title)
            .bind(artist)
            .fetch_one(&self.db)
            .await
            .unwrap()
    }

    /// A song of the library with a list of artists.
    async fn credited(&self, title: &str, artists: &[&str]) {
        sqlx::query(
            "WITH song AS (
                 INSERT INTO songs (title, artist, artists, artists_source, duration, file_path)
                 VALUES ($1, array_to_string($2::text[], ' / '), $2::text[], 'manual', 600, $1) RETURNING id)
             INSERT INTO station_songs (station_id, song_id) SELECT $3, id FROM song",
        )
        .bind(title)
        .bind(artists)
        .bind(self.id)
        .execute(&self.db)
        .await
        .unwrap();
    }

    async fn library(&self, titles: &str) {
        for title in titles.split_whitespace() {
            let song = self.song(title, "").await;
            sqlx::query("INSERT INTO station_songs (station_id, song_id) VALUES ($1, $2)")
                .bind(self.id)
                .bind(song)
                .execute(&self.db)
                .await
                .unwrap();
        }
    }

    /// Songs with `past` at the end of their title played until yesterday,
    /// those with `future` will from next month on.
    async fn date_songs(&self) {
        sqlx::query(
            "UPDATE songs SET valid_until = CASE WHEN title LIKE '%past' THEN $1::date - 1 END,
                              valid_from = CASE WHEN title LIKE '%future' THEN $1::date + 30 END",
        )
        .bind(Local::now().date_naive())
        .execute(&self.db)
        .await
        .unwrap();
    }

    async fn queued(&self) -> Vec<String> {
        sqlx::query_scalar(
            "SELECT s.title FROM station_queue sq JOIN songs s ON s.id = sq.song_id WHERE sq.station_id = $1 ORDER BY sq.position",
        )
        .bind(self.id)
        .fetch_all(&self.db)
        .await
        .unwrap()
    }

    async fn playlist(&self, mode: &str, titles: &str) -> Uuid {
        let id: Uuid = sqlx::query_scalar("INSERT INTO playlists (name, created_by, mode) VALUES ('List', $1, $2) RETURNING id")
            .bind(self.user)
            .bind(mode)
            .fetch_one(&self.db)
            .await
            .unwrap();
        for (position, title) in titles.split_whitespace().enumerate() {
            let song = self.song(title, "").await;
            sqlx::query("INSERT INTO playlist_songs (playlist_id, song_id, position) VALUES ($1, $2, $3)")
                .bind(id)
                .bind(song)
                .bind(position as i32)
                .execute(&self.db)
                .await
                .unwrap();
        }
        id
    }

    /// Items as (playlist or `None` for the station library, count, mode).
    async fn clock(&self, items: &[(Option<Uuid>, i32, &str)]) -> Uuid {
        let id: Uuid = sqlx::query_scalar("INSERT INTO station_clocks (station_id, name) VALUES ($1, 'Clock') RETURNING id")
            .bind(self.id)
            .fetch_one(&self.db)
            .await
            .unwrap();
        for (position, (playlist, count, mode)) in items.iter().enumerate() {
            sqlx::query(
                "INSERT INTO station_clock_items (clock_id, position, source_type, playlist_id, count, mode)
                 VALUES ($1, $2, CASE WHEN $3::uuid IS NULL THEN 'station_library' ELSE 'playlist' END, $3, $4, $5)",
            )
            .bind(id)
            .bind(position as i32)
            .bind(playlist)
            .bind(count)
            .bind(mode)
            .execute(&self.db)
            .await
            .unwrap();
        }
        id
    }

    async fn rotation(&self, playlist: Uuid, position: i32, every: i32) {
        sqlx::query(
            "INSERT INTO station_rotations (station_id, playlist_id, position, pace, every, mode) VALUES ($1, $2, $3, 'songs', $4, 'sequential')",
        )
        .bind(self.id)
        .bind(playlist)
        .bind(position)
        .bind(every)
        .execute(&self.db)
        .await
        .unwrap();
    }

    /// A slot that lasts all day.
    async fn slot(&self, source_type: &str, playlist: Option<Uuid>, clock: Option<Uuid>, mode: Option<&str>) {
        sqlx::query(
            "INSERT INTO station_schedules (station_id, day_of_week, start_time, end_time, source_type, playlist_id, clock_id, auto_dj_mode, auto_dj_songs_ahead)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 2)",
        )
        .bind(self.id)
        .bind(Local::now().weekday().num_days_from_monday() as i16)
        .bind(NaiveTime::MIN)
        .bind(NaiveTime::from_hms_micro_opt(23, 59, 59, 999_999).unwrap())
        .bind(source_type)
        .bind(playlist)
        .bind(clock)
        .bind(mode)
        .execute(&self.db)
        .await
        .unwrap();
    }

    async fn fill(&self) {
        fill_queue_from_schedule(&self.db, self.id, "/tmp").await.unwrap();
    }

    /// Plays songs the way the streamer does: refill, play, trim the row.
    async fn play(&self, count: usize) -> Vec<String> {
        let mut played = Vec::new();
        for _ in 0..count {
            self.fill().await;
            let title: String = sqlx::query_scalar(
                "WITH played AS (
                     DELETE FROM station_queue WHERE id = (SELECT id FROM station_queue WHERE station_id = $1 ORDER BY position LIMIT 1)
                     RETURNING song_id)
                 SELECT s.title FROM played JOIN songs s ON s.id = played.song_id",
            )
            .bind(self.id)
            .fetch_one(&self.db)
            .await
            .unwrap();
            played.push(title);
            sqlx::query(
                "UPDATE stations SET current_queue_cursor_format = 1,
                     current_queue_item_id = (SELECT id FROM station_queue WHERE station_id = $1 ORDER BY position LIMIT 1)
                 WHERE id = $1",
            )
            .bind(self.id)
            .execute(&self.db)
            .await
            .unwrap();
        }
        played
    }
}

fn sorted(titles: &[String]) -> Vec<&str> {
    let mut titles: Vec<&str> = titles.iter().map(String::as_str).collect();
    titles.sort_unstable();
    titles
}

#[sqlx::test(migrations = "./migrations")]
async fn shuffle_plays_everything_before_it_repeats_anything(db: PgPool) {
    let station = Station::new(db.clone(), 2).await;
    station.library("a b c d e f").await;
    station.set("mode = 'shuffle'").await;

    let played = station.play(18).await;
    for cycle in played.chunks(6) {
        assert_eq!(sorted(cycle), ["a", "b", "c", "d", "e", "f"], "{played:?}");
    }
    assert!(played.windows(2).all(|pair| pair[0] != pair[1]), "{played:?}");

    // Two songs of the fourth round are chosen by now: the queue is ahead.
    station.library("new").await;
    sqlx::query("DELETE FROM station_songs WHERE song_id = (SELECT id FROM songs WHERE title = 'a')")
        .execute(&db)
        .await
        .unwrap();
    let mut round = station.play(7).await;
    round.truncate(if round[..6].contains(&"a".to_owned()) { 7 } else { 6 });
    round.retain(|title| title != "a");
    assert_eq!(sorted(&round), ["b", "c", "d", "e", "f", "new"]);
}

#[sqlx::test(migrations = "./migrations")]
async fn oldest_goes_by_the_play_history(db: PgPool) {
    let station = Station::new(db.clone(), 0).await;
    station.library("never yesterday today").await;
    station.set("mode = 'oldest'").await;
    for (title, hours) in [("yesterday", 24), ("today", 2)] {
        sqlx::query(
            "INSERT INTO play_history (station_id, kind, song_id, title, started_at, ended_at)
             SELECT $1, 'song', id, title, NOW() - $3 * INTERVAL '1 hour', NOW() FROM songs WHERE title = $2",
        )
        .bind(station.id)
        .bind(title)
        .bind(f64::from(hours))
        .execute(&db)
        .await
        .unwrap();
    }
    station.set("songs_ahead = 2").await;
    assert_eq!(station.play(3).await, ["never", "yesterday", "today"]);
}

#[sqlx::test(migrations = "./migrations")]
async fn ordered_modes_keep_their_place_when_played_rows_are_gone(db: PgPool) {
    let station = Station::new(db.clone(), 1).await;
    let playlist = station.playlist("standard", "1 2 3 4 5").await;
    station.set("source_type = 'playlist'").await;
    sqlx::query("UPDATE station_auto_fill SET source_playlist_id = $1")
        .bind(playlist)
        .execute(&db)
        .await
        .unwrap();
    station.set("mode = 'sequential'").await;
    assert_eq!(station.play(7).await, ["1", "2", "3", "4", "5", "1", "2"]);

    // The queue still holds 3; the direction changes behind it.
    station.set("mode = 'reverse'").await;
    assert_eq!(station.play(7).await, ["3", "5", "4", "3", "2", "1", "5"]);

    // Everything was cleared by hand; 4 and 3 had been chosen.
    sqlx::query("DELETE FROM station_queue").execute(&db).await.unwrap();
    let next = station.play(1).await;
    assert_eq!(next, ["3"]);
}

#[sqlx::test(migrations = "./migrations")]
async fn a_playlist_slot_plays_the_whole_playlist(db: PgPool) {
    let station = Station::new(db.clone(), 2).await;
    let playlist = station.playlist("standard", "1 2 3 4 5").await;
    let power = station.playlist("standard", "power").await;
    station.rotation(power, 0, 1).await;
    station.slot("playlist", Some(playlist), None, None).await;
    // In its own order, without the rotation, and over again.
    assert_eq!(station.play(8).await, ["1", "2", "3", "4", "5", "1", "2", "3"]);
}

#[sqlx::test(migrations = "./migrations")]
async fn artists_are_kept_apart_in_the_queue(db: PgPool) {
    let station = Station::new(db.clone(), 3).await;
    for artist in ["A", "B", "C"] {
        for number in 1..=3 {
            let song = station.song(&format!("{artist}{number}"), artist).await;
            sqlx::query("INSERT INTO station_songs (station_id, song_id) VALUES ($1, $2)")
                .bind(station.id)
                .bind(song)
                .execute(&db)
                .await
                .unwrap();
        }
    }
    // Two songs of ten minutes fit between two of the same artist.
    station
        .set("artist_separation_minutes = 30, song_separation_minutes = 60, mode = 'random'")
        .await;
    let played = station.play(30).await;
    for window in played.windows(3) {
        let mut artists: Vec<&str> = window.iter().map(|title| &title[..1]).collect();
        artists.sort_unstable();
        assert_eq!(artists, ["A", "B", "C"], "{played:?}");
    }

    // Impossible to keep, but the station plays on.
    station.set("artist_separation_minutes = 600, song_separation_minutes = 600").await;
    station.play(20).await;
}

#[sqlx::test(migrations = "./migrations")]
async fn neighbours_never_share_an_artist_while_another_song_is_left(db: PgPool) {
    let station = Station::new(db.clone(), 2).await;
    // Next to each of them fit at least two others.
    let songs: [(&str, &[&str]); 7] = [
        ("1", &["Oliver Heldens", "Hi-Lo"]),
        ("2", &["Hi-Lo"]),
        ("3", &["HI-LO", "Reinier Zonneveld"]),
        ("4", &["Oliver Heldens"]),
        ("5", &["Becky Hill", "oliver heldens "]),
        ("6", &["Reinier Zonneveld"]),
        ("7", &["Becky Hill"]),
    ];
    for (title, artists) in songs {
        station.credited(title, artists).await;
    }
    let artists = |title: &str| -> Vec<String> {
        let (_, artists) = songs.iter().find(|(other, _)| *other == title).unwrap();
        artists.iter().map(|artist| artist.trim().to_lowercase()).collect()
    };
    for rule in [
        // Longer than one song, shorter than two.
        "artist_separation_minutes = 15, avoid_artist_repeat = false",
        "artist_separation_minutes = 0, avoid_artist_repeat = true, min_song_gap = 1",
    ] {
        for mode in ["random", "oldest", "sequential", "reverse"] {
            sqlx::query("DELETE FROM station_queue").execute(&db).await.unwrap();
            station.set(&format!("{rule}, mode = '{mode}'")).await;
            let played = station.play(12).await;
            for pair in played.windows(2) {
                let before = artists(&pair[0]);
                let shared = artists(&pair[1]).into_iter().any(|artist| before.contains(&artist));
                assert!(!shared, "{rule} {mode}: {played:?}");
            }
        }

        // A round comes first: they only meet when nothing else is left of it.
        sqlx::query("DELETE FROM station_queue").execute(&db).await.unwrap();
        sqlx::query("DELETE FROM station_shuffle_played").execute(&db).await.unwrap();
        station.set(&format!("{rule}, mode = 'shuffle'")).await;
        let played = station.play(songs.len()).await;
        assert_eq!(sorted(&played), ["1", "2", "3", "4", "5", "6", "7"]);
        for turn in 1..played.len() {
            let before = artists(&played[turn - 1]);
            let shares = |title: &String| artists(title).iter().any(|artist| before.contains(artist));
            assert!(
                !shares(&played[turn]) || played[turn..].iter().all(shares),
                "{rule}, turn {turn}: {played:?}"
            );
        }
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn the_main_artist_is_kept_apart_longest_also_from_old_history(db: PgPool) {
    let station = Station::new(db.clone(), 1).await;
    station.credited("first", &["Ana", "Zed"]).await;
    station.credited("second", &["Zed", "Ana"]).await;
    station.credited("third", &["Zed", "Bob", "Ana"]).await;
    // From before there were lists.
    sqlx::query(
        "INSERT INTO play_history (station_id, kind, title, artist, started_at, ended_at)
         VALUES ($1, 'song', 'Old', 'ANA', NOW() - INTERVAL '50 minutes', NOW())",
    )
    .bind(station.id)
    .execute(&db)
    .await
    .unwrap();
    station.set("artist_separation_minutes = 600").await;
    for expected in ["third", "second", "first"] {
        for mode in ["random", "shuffle", "oldest", "sequential", "reverse"] {
            sqlx::query("DELETE FROM station_queue").execute(&db).await.unwrap();
            sqlx::query("DELETE FROM station_shuffle_played").execute(&db).await.unwrap();
            station.set(&format!("mode = '{mode}'")).await;
            assert_eq!(station.play(1).await, [expected], "{mode}");
        }
        sqlx::query("DELETE FROM station_songs WHERE song_id = (SELECT id FROM songs WHERE title = $1)")
            .bind(expected)
            .execute(&db)
            .await
            .unwrap();
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn the_play_history_counts_with_all_artists_in_any_order(db: PgPool) {
    let station = Station::new(db.clone(), 1).await;
    station.credited("hello ", &["BOB", "Ana"]).await;
    station.credited("z", &["Cid"]).await;
    sqlx::query(
        "INSERT INTO play_history (station_id, kind, title, artist, artists, started_at, ended_at)
         VALUES ($1, 'song', 'Hello', 'Ana / Bob', ARRAY['Ana', 'Bob'], NOW() - INTERVAL '50 minutes', NOW())",
    )
    .bind(station.id)
    .execute(&db)
    .await
    .unwrap();
    // It is the same song.
    station.set("song_separation_minutes = 55, mode = 'sequential'").await;
    assert_eq!(station.play(1).await, ["z"]);

    // Another one, by the second artist alone.
    station.credited("a", &["Bob"]).await;
    station.set("song_separation_minutes = 0, artist_separation_minutes = 55").await;
    sqlx::query("DELETE FROM station_queue").execute(&db).await.unwrap();
    assert_eq!(station.play(1).await, ["z"]);
}

#[sqlx::test(migrations = "./migrations")]
async fn the_play_history_keeps_a_song_away_whatever_its_file(db: PgPool) {
    let station = Station::new(db.clone(), 1).await;
    // Two files of one song, written differently.
    for (title, artist) in [("Hello", "Ana"), ("hello ", "ANA"), ("Other", "Bob")] {
        let song = station.song(title, artist).await;
        sqlx::query("INSERT INTO station_songs (station_id, song_id) VALUES ($1, $2)")
            .bind(station.id)
            .bind(song)
            .execute(&db)
            .await
            .unwrap();
    }
    sqlx::query(
        "INSERT INTO play_history (station_id, kind, song_id, title, artist, started_at, ended_at)
         SELECT $1, 'song', id, title, artist, NOW() - INTERVAL '50 minutes', NOW() FROM songs WHERE title = 'Hello'",
    )
    .bind(station.id)
    .execute(&db)
    .await
    .unwrap();
    station.set("song_separation_minutes = 55").await;
    // The second one airs ten minutes from now, when the hour is almost over.
    let played = station.play(2).await;
    assert_eq!(played[0], "Other");
    assert_eq!(played[1].trim().to_lowercase(), "hello");
}

#[sqlx::test(migrations = "./migrations")]
async fn a_clock_goes_round_and_passes_over_what_cannot_be_played(db: PgPool) {
    let station = Station::new(db.clone(), 2).await;
    station.library("lib").await;
    let hits = station.playlist("standard", "h1 h2 h3").await;
    let chart = station.playlist("chart", "c1 c2").await;
    let empty = station.playlist("standard", "").await;
    let clock = station
        .clock(&[
            (Some(hits), 2, "sequential"),
            (Some(empty), 3, "random"),
            (Some(chart), 1, "random"),
            (None, 1, "shuffle"),
        ])
        .await;
    let set: Uuid = sqlx::query_scalar("INSERT INTO station_jingle_sets (station_id, name) VALUES ($1, 'Empty') RETURNING id")
        .bind(station.id)
        .fetch_one(&db)
        .await
        .unwrap();
    sqlx::query("INSERT INTO station_clock_items (clock_id, position, source_type, jingle_set_id) VALUES ($1, 4, 'jingle_set', $2)")
        .bind(clock)
        .bind(set)
        .execute(&db)
        .await
        .unwrap();
    sqlx::query("UPDATE station_auto_fill SET source_type = 'clock', clock_id = $1")
        .bind(clock)
        .execute(&db)
        .await
        .unwrap();
    assert_eq!(
        station.play(10).await,
        ["h1", "h2", "c1", "lib", "h3", "h1", "c2", "lib", "h2", "h3"]
    );
}

#[sqlx::test(migrations = "./migrations")]
async fn a_clock_without_songs_leaves_its_slot_to_auto_dj(db: PgPool) {
    let station = Station::new(db.clone(), 2).await;
    station.library("x y z").await;
    let empty = station.playlist("standard", "").await;
    let clock = station.clock(&[(Some(empty), 3, "random")]).await;
    station.slot("clock", None, Some(clock), None).await;
    assert_eq!(sorted(&station.play(3).await), ["x", "y", "z"]);

    // Even when AutoDJ would be the same clock.
    sqlx::query("UPDATE station_auto_fill SET source_type = 'clock', clock_id = $1")
        .bind(clock)
        .execute(&db)
        .await
        .unwrap();
    assert_eq!(station.play(4).await.len(), 4);

    // All its items may be gone as well.
    sqlx::query("DELETE FROM playlists WHERE id = $1")
        .bind(empty)
        .execute(&db)
        .await
        .unwrap();
    assert_eq!(station.play(4).await.len(), 4);
}

#[sqlx::test(migrations = "./migrations")]
async fn a_clock_starts_over_with_every_slot(db: PgPool) {
    let station = Station::new(db.clone(), 0).await;
    let list = station.playlist("chart", "1 2 3 4 5 6 7 8").await;
    let other = station.playlist("chart", "x y z").await;
    let clock = station.clock(&[(Some(list), 3, "random"), (Some(other), 1, "random")]).await;
    station.slot("clock", None, Some(clock), None).await;
    assert_eq!(station.play(2).await, ["1", "2"]);
    // Pretend the songs above, and the two still queued, aired last week.
    sqlx::query("UPDATE station_clock_progress SET run_key = 'schedule:earlier'")
        .execute(&db)
        .await
        .unwrap();
    assert_eq!(station.play(6).await, ["3", "x", "4", "5", "6", "y"]);
}

#[sqlx::test(migrations = "./migrations")]
async fn rotations_mix_into_the_regular_songs(db: PgPool) {
    let station = Station::new(db.clone(), 3).await;
    station.library("song").await;
    let first = station.playlist("standard", "p1 p2").await;
    let second = station.playlist("standard", "q1 q2").await;
    let empty = station.playlist("standard", "").await;
    station.rotation(empty, 0, 1).await;
    station.rotation(second, 2, 4).await;
    station.rotation(first, 1, 2).await;
    let song = "song";
    assert_eq!(
        station.play(12).await,
        [song, song, "p1", song, song, "p2", "q1", song, song, "p1", song, song]
    );
}

#[sqlx::test(migrations = "./migrations")]
async fn rotations_leave_the_run_of_a_slot_alone(db: PgPool) {
    let station = Station::new(db.clone(), 3).await;
    let news = station.playlist("standard", "n1 n2 n3 n4 n5").await;
    let power = station.playlist("standard", "p1 p2").await;
    let top = station.playlist("chart", "t1 t2").await;
    station.rotation(power, 0, 1).await;
    station.rotation(top, 1, 2).await;
    station.slot("playlist", Some(news), None, Some("sequential")).await;
    sqlx::query("UPDATE station_schedules SET auto_dj_songs_ahead = 5")
        .execute(&db)
        .await
        .unwrap();
    station.fill().await;

    let rows: Vec<(String, Option<Uuid>, bool, bool)> = sqlx::query_as(
        "SELECT s.title, sq.origin_playlist_id, sq.playlist_first, sq.playlist_last
         FROM station_queue sq JOIN songs s ON s.id = sq.song_id WHERE sq.station_id = $1 ORDER BY sq.position LIMIT 6",
    )
    .bind(station.id)
    .fetch_all(&db)
    .await
    .unwrap();
    let row = |title: &str, playlist, first| (title.to_owned(), Some(playlist), first, false);
    assert_eq!(
        rows,
        [
            row("n1", news, true),
            row("p1", power, false),
            row("n2", news, false),
            row("p2", power, false),
            row("t1", top, false),
            row("n3", news, false),
        ]
    );
}

#[sqlx::test(migrations = "./migrations")]
async fn songs_outside_their_dates_are_never_chosen_in_any_mode(db: PgPool) {
    let station = Station::new(db.clone(), 2).await;
    station.library("a1 a-past a2 a-future").await;
    let list = station.playlist("standard", "b-past b1 b-future b2").await;
    station.date_songs().await;
    sqlx::query("INSERT INTO station_auto_fill_playlists (station_id, playlist_id, weight) VALUES ($1, $2, 1)")
        .bind(station.id)
        .bind(list)
        .execute(&db)
        .await
        .unwrap();
    // Too long to be kept with two songs, so every rule is relaxed.
    station
        .set(&format!("song_separation_minutes = 600, source_playlist_id = '{list}'"))
        .await;
    for (source, songs) in [
        ("station_library", vec!["a1", "a2"]),
        ("playlist", vec!["b1", "b2"]),
        ("weighted_playlists", vec!["b1", "b2"]),
        ("global_library", vec!["a1", "a2", "b1", "b2"]),
    ] {
        for mode in ["random", "shuffle", "oldest", "sequential", "reverse"] {
            sqlx::query("DELETE FROM station_queue").execute(&db).await.unwrap();
            station.set(&format!("source_type = '{source}', mode = '{mode}'")).await;
            let mut played = station.play(8).await;
            played.sort_unstable();
            played.dedup();
            assert!(
                played.iter().all(|title| songs.contains(&title.as_str())),
                "{source} {mode}: {played:?}"
            );
            // The others may leave a song out for longer than this.
            if !matches!(mode, "random" | "oldest") {
                assert_eq!(played, songs, "{source} {mode}");
            }
        }
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn a_source_with_nothing_but_old_songs_is_silent(db: PgPool) {
    let station = Station::new(db.clone(), 2).await;
    station.library("past future").await;
    station.date_songs().await;
    station.fill().await;
    assert!(station.queued().await.is_empty());

    // Neither does a slot play them.
    let list = station.playlist("standard", "l-past").await;
    station.date_songs().await;
    station.slot("playlist", Some(list), None, None).await;
    station.fill().await;
    assert!(station.queued().await.is_empty());
}

#[sqlx::test(migrations = "./migrations")]
async fn charts_and_slots_pass_over_songs_outside_their_dates(db: PgPool) {
    let station = Station::new(db.clone(), 1).await;
    let chart = station.playlist("chart", "c1 c-past c2 c3 c-future").await;
    station.date_songs().await;
    station
        .set(&format!("source_type = 'playlist', source_playlist_id = '{chart}'"))
        .await;
    assert_eq!(station.play(5).await, ["c1", "c2", "c3", "c1", "c2"]);

    sqlx::query("DELETE FROM station_queue").execute(&db).await.unwrap();
    let list = station.playlist("standard", "l-future l1 l-past l2").await;
    station.date_songs().await;
    station.slot("playlist", Some(list), None, None).await;
    assert_eq!(station.play(4).await, ["l1", "l2", "l1", "l2"]);
}

#[sqlx::test(migrations = "./migrations")]
async fn clocks_and_rotations_pass_over_songs_outside_their_dates(db: PgPool) {
    let station = Station::new(db.clone(), 2).await;
    station.library("lib lib-past").await;
    let hits = station.playlist("standard", "h1 h-past h2").await;
    let old = station.playlist("standard", "o-past o-future").await;
    let chart = station.playlist("chart", "c-past c1 c2").await;
    station.date_songs().await;
    let clock = station
        .clock(&[
            (Some(hits), 2, "sequential"),
            (Some(old), 2, "random"),
            (Some(chart), 1, "random"),
            (None, 1, "random"),
        ])
        .await;
    station.set(&format!("source_type = 'clock', clock_id = '{clock}'")).await;
    assert_eq!(station.play(8).await, ["h1", "h2", "c1", "lib", "h1", "h2", "c2", "lib"]);

    sqlx::query("DELETE FROM station_queue").execute(&db).await.unwrap();
    station.set("source_type = 'station_library', clock_id = NULL").await;
    let power = station.playlist("standard", "p-future p1").await;
    station.date_songs().await;
    station.rotation(old, 0, 1).await;
    station.rotation(power, 1, 2).await;
    assert_eq!(station.play(6).await, ["lib", "lib", "p1", "lib", "lib", "p1"]);
}

#[sqlx::test(migrations = "./migrations")]
async fn queued_songs_leave_when_their_dates_end_unless_a_person_queued_them(db: PgPool) {
    let station = Station::new(db.clone(), 3).await;
    let chart = station.playlist("chart", "1 2-past 3 4 5").await;
    station
        .set(&format!("source_type = 'playlist', source_playlist_id = '{chart}'"))
        .await;
    station.fill().await;
    assert_eq!(station.queued().await, ["1", "2-past", "3", "4"]);
    let wish = station.song("wish-past", "").await;
    sqlx::query("INSERT INTO station_queue (station_id, song_id, position) VALUES ($1, $2, 9)")
        .bind(station.id)
        .bind(wish)
        .execute(&db)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE stations SET current_queue_cursor_format = 1,
             current_queue_item_id = (SELECT id FROM station_queue ORDER BY position LIMIT 1)",
    )
    .execute(&db)
    .await
    .unwrap();
    station.date_songs().await;
    // What is on air plays to its end.
    sqlx::query("UPDATE songs SET valid_until = '2000-01-01' WHERE title = '1'")
        .execute(&db)
        .await
        .unwrap();
    station.fill().await;
    // The chart went back to its place, and lost nothing but the old song.
    assert_eq!(station.queued().await, ["1", "wish-past", "3", "4"]);
}
