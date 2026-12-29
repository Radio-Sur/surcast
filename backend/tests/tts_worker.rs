//! Rules becoming queue blocks and blocks becoming audio, against a real
//! database. The planning itself is unit-tested in `blocks::plan`.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::routing::post;
use axum::Router;
use sqlx::PgPool;
use surcast_backend::blocks::models::{BlockKind, Placement, PlaySettings};
use surcast_backend::blocks::queue::{before_items_removed, normalize, reset_rule};
use surcast_backend::blocks::worker::{Worker, WorkerContext};
use surcast_backend::listeners::ListenersState;
use surcast_backend::stations::handlers::stream::StationLifecycleLocks;
use surcast_backend::stations::{queue_repo, repository};
use surcast_backend::tts::models::{BlockText, SaveTemplateRequest, TemplateKind, Voices};
use surcast_backend::tts::{cleanup, queue, TtsService};
use uuid::Uuid;

struct Fixture {
    db: PgPool,
    user: Uuid,
    station: Uuid,
    worker: Arc<Worker>,
    lifecycle: Arc<StationLifecycleLocks>,
    tts: Arc<TtsService>,
    _dir: tempfile::TempDir,
}

/// One second of silence.
fn wav() -> Vec<u8> {
    let mut wav = b"RIFF\xa4\x3e\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0".to_vec();
    wav.extend_from_slice(&8_000u32.to_le_bytes());
    wav.extend_from_slice(&16_000u32.to_le_bytes());
    wav.extend_from_slice(b"\x02\0\x10\0data");
    wav.extend_from_slice(&16_000u32.to_le_bytes());
    wav.resize(44 + 16_000, 0);
    wav
}

impl Fixture {
    /// A stopped station. `with_provider` serves ElevenLabs from a local
    /// stub, otherwise no provider is enabled.
    async fn new(db: PgPool, with_provider: bool) -> Self {
        sqlx::query("UPDATE tts_providers SET enabled = false").execute(&db).await.unwrap();
        let mut url = String::new();
        if with_provider {
            sqlx::query("UPDATE tts_providers SET enabled = true, api_key = 'key', voice = 'anna' WHERE provider = 'elevenlabs'")
                .execute(&db)
                .await
                .unwrap();
            let app = Router::new().route("/v1/text-to-speech/{voice}", post(|| async { wav() }));
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            url = format!("http://{}", listener.local_addr().unwrap());
            tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        }
        let dir = tempfile::tempdir().unwrap();
        let tts = TtsService::with_elevenlabs_url(dir.path(), &url);
        let lifecycle = Arc::new(StationLifecycleLocks::default());
        let worker = Worker::new(WorkerContext {
            db: db.clone(),
            streamers: Arc::new(Mutex::new(HashMap::new())),
            lifecycle: lifecycle.clone(),
            listeners: ListenersState::new(),
            music_dir: dir.path().to_string_lossy().into_owned(),
            tts: tts.clone(),
        });
        let user = sqlx::query_scalar("INSERT INTO users (username, password_hash) VALUES ('tts', 'hash') RETURNING id")
            .fetch_one(&db)
            .await
            .unwrap();
        let station = sqlx::query_scalar(
            "INSERT INTO stations (name, slug, created_by, current_queue_cursor_format) VALUES ('Radio', 'radio', $1, 1) RETURNING id",
        )
        .bind(user)
        .fetch_one(&db)
        .await
        .unwrap();
        Self {
            db,
            user,
            station,
            worker,
            lifecycle,
            tts,
            _dir: dir,
        }
    }

    async fn song(&self, title: &str) -> Uuid {
        sqlx::query_scalar("INSERT INTO songs (title, artist, duration, file_path) VALUES ($1, 'Artist', 180, $1 || '.mp3') RETURNING id")
            .bind(title)
            .fetch_one(&self.db)
            .await
            .unwrap()
    }

    /// Queues one new song per letter and returns the queue item ids.
    async fn queue_songs(&self, titles: &str) -> Vec<Uuid> {
        let mut items = Vec::new();
        for title in titles.chars() {
            let song = self.song(&title.to_string()).await;
            let item = sqlx::query_scalar(
                "INSERT INTO station_queue (station_id, song_id, position)
                 SELECT $1, $2, COALESCE(MAX(position), -1) + 1 FROM station_queue WHERE station_id = $1 RETURNING id",
            )
            .bind(self.station)
            .bind(song)
            .fetch_one(&self.db)
            .await
            .unwrap();
            items.push(item);
        }
        items
    }

    async fn template(&self, content: &str) -> Uuid {
        sqlx::query_scalar("INSERT INTO tts_templates (name, kind, content) VALUES ('t', 'handlebars', $1) RETURNING id")
            .bind(content)
            .fetch_one(&self.db)
            .await
            .unwrap()
    }

    /// `playlist` is only set for rules about one.
    async fn rule(&self, template: Uuid, trigger: &str, placement: &str, playlist: Option<Uuid>) -> Uuid {
        sqlx::query_scalar(
            "INSERT INTO station_tts_rules (station_id, template_id, trigger, placement, playlist_id)
             VALUES ($1, $2, $3, $4, $5) RETURNING id",
        )
        .bind(self.station)
        .bind(template)
        .bind(trigger)
        .bind(placement)
        .bind(playlist)
        .fetch_one(&self.db)
        .await
        .unwrap()
    }

    /// Queues the songs as one run of a new playlist.
    async fn queue_playlist(&self, titles: &str) -> (Uuid, Vec<Uuid>) {
        let playlist = sqlx::query_scalar("INSERT INTO playlists (name, created_by) VALUES ('Top', $1) RETURNING id")
            .bind(self.user)
            .fetch_one(&self.db)
            .await
            .unwrap();
        let items = self.queue_songs(titles).await;
        sqlx::query(
            "INSERT INTO playlist_songs (playlist_id, song_id, position)
             SELECT $1, song_id, position FROM station_queue WHERE id = ANY($2)",
        )
        .bind(playlist)
        .bind(&items)
        .execute(&self.db)
        .await
        .unwrap();
        sqlx::query(
            "UPDATE station_queue SET origin_playlist_id = $1, playlist_first = id = $3, playlist_last = id = $4 WHERE id = ANY($2)",
        )
        .bind(playlist)
        .bind(&items)
        .bind(items.first())
        .bind(items.last())
        .execute(&self.db)
        .await
        .unwrap();
        (playlist, items)
    }

    async fn tick(&self) {
        self.worker.tick_station(self.station).await.unwrap();
    }

    async fn play(&self, item: Uuid, consumed: &[Uuid]) {
        sqlx::query("UPDATE stations SET current_queue_item_id = $2, consumed_queue_item_ids = $3 WHERE id = $1")
            .bind(self.station)
            .bind(item)
            .bind(consumed)
            .execute(&self.db)
            .await
            .unwrap();
    }

    /// Songs by title, blocks as `*`. Positions must be unambiguous.
    async fn layout(&self) -> String {
        let rows: Vec<(i32, Option<String>)> = sqlx::query_as(
            "SELECT sq.position, s.title FROM station_queue sq LEFT JOIN songs s ON s.id = sq.song_id
             WHERE sq.station_id = $1 ORDER BY sq.position",
        )
        .bind(self.station)
        .fetch_all(&self.db)
        .await
        .unwrap();
        assert!(rows.windows(2).all(|pair| pair[0].0 < pair[1].0), "{rows:?}");
        rows.into_iter().map(|(_, title)| title.unwrap_or("*".into())).collect()
    }

    /// The block glued to a queue item.
    async fn block_of(&self, anchor: Uuid) -> Uuid {
        sqlx::query_scalar("SELECT queue_item_id FROM tts_blocks WHERE anchor_item_id = $1")
            .bind(anchor)
            .fetch_one(&self.db)
            .await
            .unwrap()
    }

    async fn block(&self, item: Uuid) -> (String, Option<String>) {
        sqlx::query_as("SELECT status, text FROM tts_blocks WHERE queue_item_id = $1")
            .bind(item)
            .fetch_one(&self.db)
            .await
            .unwrap()
    }

    /// Ticks until the background render of the block ended in `status`.
    async fn wait_for(&self, item: Uuid, status: &str) -> Option<String> {
        for _ in 0..100 {
            let (current, text) = self.block(item).await;
            if current == status {
                return text;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
            self.tick().await;
        }
        panic!("block is {:?} instead of {status}", self.block(item).await);
    }

    async fn remove(&self, items: &[Uuid]) {
        let mut tx = queue_repo::begin_queue_change(&self.db, self.station).await.unwrap();
        before_items_removed(&mut tx, self.station, items).await.unwrap();
        sqlx::query("DELETE FROM station_queue WHERE id = ANY($1)")
            .bind(items)
            .execute(&mut *tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }

    async fn insert_block(&self, template_id: Uuid, item: Option<Uuid>, placement: Placement) -> Uuid {
        self.insert_text(&BlockText::Template(template_id), item, placement).await
    }

    async fn insert_text(&self, text: &BlockText, item: Option<Uuid>, placement: Placement) -> Uuid {
        queue::insert_manual_block(&self.db, self.station, text, item, Some(placement), PlaySettings::default())
            .await
            .unwrap()
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn blocks_follow_reordered_songs_and_an_edited_rule_starts_over(db: PgPool) {
    let fixture = Fixture::new(db, false).await;
    let items = fixture.queue_songs("abc").await;
    fixture.play(items[0], &[]).await;
    let template = fixture.template("{{next.title}}").await;
    let rule = fixture.rule(template, "song", "before", None).await;
    fixture.tick().await;
    assert_eq!(fixture.layout().await, "a*b*c");

    let mut tx = queue_repo::begin_queue_change(&fixture.db, fixture.station).await.unwrap();
    sqlx::query("UPDATE station_queue SET position = 0 WHERE id = $1")
        .bind(items[2])
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("UPDATE station_queue SET position = 50 WHERE id = $1")
        .bind(items[1])
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("UPDATE station_queue SET position = -1 WHERE id = $1")
        .bind(items[0])
        .execute(&mut *tx)
        .await
        .unwrap();
    assert!(normalize(&mut tx, fixture.station).await.unwrap());
    assert!(!normalize(&mut tx, fixture.station).await.unwrap());
    tx.commit().await.unwrap();
    assert_eq!(fixture.layout().await, "a*c*b");

    // Deleted blocks return only once the rule starts over.
    fixture.remove(&[fixture.block_of(items[1]).await]).await;
    fixture.tick().await;
    assert_eq!(fixture.layout().await, "a*cb");
    let mut tx = queue_repo::begin_queue_change(&fixture.db, fixture.station).await.unwrap();
    reset_rule(&mut tx, BlockKind::Tts, rule).await.unwrap();
    sqlx::query("UPDATE station_tts_rules SET placement = 'after' WHERE id = $1")
        .bind(rule)
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(fixture.layout().await, "acb");
    fixture.tick().await;
    assert_eq!(fixture.layout().await, "a*c*b*");
}

#[sqlx::test(migrations = "./migrations")]
async fn the_speech_of_a_marked_rule_stays_in_recordings_and_no_other(db: PgPool) {
    let fixture = Fixture::new(db, false).await;
    let items = fixture.queue_songs("abc").await;
    fixture.play(items[0], &[]).await;
    let template = fixture.template("{{next.title}}").await;
    let next_song = fixture.rule(template, "song", "before", None).await;
    fixture.rule(template, "song", "after", None).await;
    sqlx::query("UPDATE station_tts_rules SET keep_in_recordings = true WHERE id = $1")
        .bind(next_song)
        .execute(&fixture.db)
        .await
        .unwrap();
    fixture.tick().await;

    let expected: Vec<Uuid> = sqlx::query_scalar(
        "SELECT sq.id FROM station_queue sq LEFT JOIN tts_blocks b ON b.queue_item_id = sq.id
         WHERE sq.song_id IS NOT NULL OR b.rule_id = $1 ORDER BY sq.position",
    )
    .bind(next_song)
    .fetch_all(&fixture.db)
    .await
    .unwrap();
    let rows = repository::find_station_song_info(&fixture.db, fixture.station, "").await.unwrap();
    let kept: Vec<Uuid> = rows
        .iter()
        .filter(|row| row.keep_in_recordings)
        .map(|row| row.queue_item_id)
        .collect();
    assert_eq!(kept, expected);
    assert!(items.len() < kept.len() && kept.len() < rows.len(), "both rules placed something");
}

#[sqlx::test(migrations = "./migrations")]
async fn removed_playlist_edges_pass_to_their_neighbours(db: PgPool) {
    let fixture = Fixture::new(db, false).await;
    let (playlist, items) = fixture.queue_playlist("abcd").await;
    let template = fixture.template("hello").await;
    fixture.rule(template, "playlist_start", "before", Some(playlist)).await;
    fixture.rule(template, "playlist_end", "after", Some(playlist)).await;
    fixture.rule(template, "song", "before", Some(playlist)).await;
    fixture.tick().await;
    assert_eq!(fixture.layout().await, "**a*b*c*d*");

    // Blocks about the song itself leave with it, the edge blocks stay.
    let end = sqlx::query_scalar::<_, Uuid>("SELECT queue_item_id FROM tts_blocks WHERE placement = 'after'")
        .fetch_one(&fixture.db)
        .await
        .unwrap();
    fixture.remove(&[items[0], items[3]]).await;
    fixture.tick().await;
    assert_eq!(fixture.layout().await, "**b*c*");

    // An end the user does not want stays away when the edge moves on.
    fixture.remove(&[end]).await;
    fixture.remove(&[items[2]]).await;
    fixture.tick().await;
    assert_eq!(fixture.layout().await, "**b");
    let edges: (bool, bool) = sqlx::query_as("SELECT playlist_first, playlist_last FROM station_queue WHERE id = $1")
        .bind(items[1])
        .fetch_one(&fixture.db)
        .await
        .unwrap();
    assert_eq!(edges, (true, true));
}

#[sqlx::test(migrations = "./migrations")]
async fn manual_blocks_never_land_behind_the_playing_song(db: PgPool) {
    let fixture = Fixture::new(db, false).await;
    let (playlist, items) = fixture.queue_playlist("abc").await;
    fixture.play(items[1], &items[..1]).await;
    let template = fixture.template("hello").await;

    let block = fixture.insert_block(template, Some(items[0]), Placement::Before).await;
    assert_eq!(fixture.layout().await, "ab*c");
    let origin: Option<Uuid> = sqlx::query_scalar("SELECT origin_playlist_id FROM station_queue WHERE id = $1")
        .bind(block)
        .fetch_one(&fixture.db)
        .await
        .unwrap();
    assert_eq!(origin, Some(playlist));
    fixture.insert_block(template, None, Placement::Before).await;
    assert_eq!(fixture.layout().await, "ab*c*");

    for (template, beside) in [(Uuid::new_v4(), None), (template, Some(Uuid::new_v4()))] {
        let text = BlockText::Template(template);
        let error = queue::insert_manual_block(&fixture.db, fixture.station, &text, beside, None, PlaySettings::default())
            .await
            .unwrap_err();
        assert_eq!(error.code(), "NOT_FOUND");
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn block_is_rendered_again_when_its_neighbour_changes_and_leaves_after_playing(db: PgPool) {
    let fixture = Fixture::new(db, true).await;
    let items = fixture.queue_songs("abc").await;
    fixture.play(items[0], &[]).await;
    let template = fixture.template("After {{prev.title}} comes {{next.title}}").await;
    let block = fixture.insert_block(template, Some(items[0]), Placement::After).await;
    fixture.tick().await;
    assert_eq!(fixture.wait_for(block, "ready").await.as_deref(), Some("After a comes b"));

    fixture.remove(&[items[1]]).await;
    fixture.tick().await;
    assert_eq!(fixture.wait_for(block, "ready").await.as_deref(), Some("After a comes c"));

    fixture.play(items[2], &[items[0], block]).await;
    fixture.tick().await;
    assert_eq!(fixture.layout().await, "ac");
    let consumed: Vec<Uuid> = sqlx::query_scalar("SELECT unnest(consumed_queue_item_ids) FROM stations")
        .fetch_all(&fixture.db)
        .await
        .unwrap();
    assert_eq!(consumed, [items[0]]);
    let played: Vec<String> = sqlx::query_scalar("SELECT text FROM tts_clips WHERE played_at IS NOT NULL")
        .fetch_all(&fixture.db)
        .await
        .unwrap();
    assert_eq!(played, ["After a comes c"]);
}

#[sqlx::test(migrations = "./migrations")]
async fn a_text_about_artists_follows_the_next_song(db: PgPool) {
    let fixture = Fixture::new(db, true).await;
    let items = fixture.queue_songs("abc").await;
    sqlx::query(
        "UPDATE songs SET artists_source = 'manual', \
                          artists = CASE title WHEN 'b' THEN '{Oliver Heldens,Hi-Lo}'::text[] ELSE '{Ada,Bo,Cy}'::text[] END",
    )
    .execute(&fixture.db)
    .await
    .unwrap();
    fixture.play(items[0], &[]).await;
    let template = fixture.template("{{join next.artists \", \" \" and \"}}").await;
    let block = fixture.insert_block(template, Some(items[0]), Placement::After).await;
    fixture.tick().await;
    assert_eq!(fixture.wait_for(block, "ready").await.as_deref(), Some("Oliver Heldens and Hi-Lo"));

    // The credit is the same for all songs, only the list differs.
    fixture.remove(&[items[1]]).await;
    fixture.tick().await;
    assert_eq!(fixture.wait_for(block, "ready").await.as_deref(), Some("Ada, Bo and Cy"));
}

#[sqlx::test(migrations = "./migrations")]
async fn speech_around_ads_is_about_the_songs_beside_the_break(db: PgPool) {
    let fixture = Fixture::new(db, true).await;
    let items = fixture.queue_songs("abc").await;
    fixture.play(items[0], &[]).await;
    sqlx::query("UPDATE station_queue SET position = position * 10")
        .execute(&fixture.db)
        .await
        .unwrap();
    let group = Uuid::new_v4();
    sqlx::query(
        "WITH campaign AS (INSERT INTO station_campaigns (station_id, name, advertiser, starts_on, ends_on, plays_per_day)
                           VALUES ($1, 'Spring', 'Acme', '2026-01-01', '2126-01-01', 4) RETURNING id),
              spots AS (INSERT INTO station_jingle_sets (station_id, name, campaign_id) SELECT $1, 'Spring', id FROM campaign RETURNING id),
              spot AS (INSERT INTO station_jingles (set_id, name, file_path, duration_ms) SELECT id, 'Sale', 'sale', 30000 FROM spots
                       RETURNING id),
              item AS (INSERT INTO station_queue (station_id, position) VALUES ($1, 2) RETURNING id)
         INSERT INTO jingle_blocks (queue_item_id, jingle_id, anchor_item_id, placement, ad_group, ad_order, ad_airs_at)
         SELECT item.id, spot.id, $2::uuid, 'after', $3::uuid, 0, NOW() FROM item, spot",
    )
    .bind(fixture.station)
    .bind(items[0])
    .bind(group)
    .execute(&fixture.db)
    .await
    .unwrap();
    let mut speech = Vec::new();
    for (content, position, order) in [("That was {{prev.title}}", 1, -1i16), ("Now {{next.title}}", 3, 1)] {
        let template = fixture.template(content).await;
        let item: Uuid = sqlx::query_scalar(
            "WITH item AS (INSERT INTO station_queue (station_id, position) VALUES ($1, $2) RETURNING id)
             INSERT INTO tts_blocks (queue_item_id, template_id, anchor_item_id, placement, ad_group, ad_order, ad_airs_at)
             SELECT id, $3::uuid, $4::uuid, 'after', $5::uuid, $6::smallint, NOW() FROM item RETURNING queue_item_id",
        )
        .bind(fixture.station)
        .bind(position)
        .bind(template)
        .bind(items[0])
        .bind(group)
        .bind(order)
        .fetch_one(&fixture.db)
        .await
        .unwrap();
        speech.push(item);
    }

    fixture.tick().await;
    assert_eq!(fixture.layout().await, "a***bc");
    assert_eq!(fixture.wait_for(speech[0], "ready").await.as_deref(), Some("That was a"));
    assert_eq!(fixture.wait_for(speech[1], "ready").await.as_deref(), Some("Now b"));
    // The next break knows how long they are.
    let lengths: Vec<bool> = sqlx::query_scalar(
        "SELECT t.last_clip_ms IS NOT DISTINCT FROM c.duration_ms FROM tts_blocks b
         JOIN tts_templates t ON t.id = b.template_id JOIN tts_clips c ON c.id = b.clip_id",
    )
    .fetch_all(&fixture.db)
    .await
    .unwrap();
    assert_eq!(lengths, [true, true]);

    fixture.remove(&[items[1]]).await;
    fixture.tick().await;
    assert_eq!(fixture.wait_for(speech[1], "ready").await.as_deref(), Some("Now c"));
    assert_eq!(fixture.layout().await, "a***c");
}

#[sqlx::test(migrations = "./migrations")]
async fn failed_block_reports_the_error_and_waits_before_the_next_attempt(db: PgPool) {
    let fixture = Fixture::new(db, false).await;
    fixture.queue_songs("a").await;
    let template = fixture.template("hello").await;
    let block = fixture.insert_block(template, None, Placement::After).await;
    fixture.tick().await;
    fixture.wait_for(block, "failed").await;
    fixture.tick().await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let (error, attempts, waits): (String, i32, bool) =
        sqlx::query_as("SELECT error, attempts, next_attempt_at > NOW() FROM tts_blocks WHERE queue_item_id = $1")
            .bind(block)
            .fetch_one(&fixture.db)
            .await
            .unwrap();
    assert!(!error.is_empty());
    assert_eq!((attempts, waits), (1, true));

    queue::regenerate_block(&fixture.db, fixture.station, block).await.unwrap();
    assert_eq!(fixture.block(block).await.0, "pending");
}

/// As many blocks as are rendered at once belong to a station whose queue
/// cannot be synced.
#[sqlx::test(migrations = "./migrations")]
async fn a_station_that_hangs_does_not_silence_the_speech_of_others(db: PgPool) {
    let mut fixture = Fixture::new(db, true).await;
    let template = fixture.template("{{next.title}}").await;
    let items = fixture.queue_songs("abc").await;
    fixture.play(items[0], &[]).await;
    fixture.rule(template, "song", "before", None).await;

    let stuck = fixture.station;
    let held = fixture.lifecycle.lock(stuck).await;
    let hanging = tokio::spawn({
        let worker = fixture.worker.clone();
        async move { worker.tick_station(stuck).await }
    });
    let mut rendered = 0;
    for _ in 0..100 {
        rendered = sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM tts_blocks WHERE status = 'ready'")
            .fetch_one(&fixture.db)
            .await
            .unwrap();
        if rendered == 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(rendered, 2, "the audio does not wait for the station");
    assert!(!hanging.is_finished());

    fixture.station = sqlx::query_scalar(
        "INSERT INTO stations (name, slug, created_by, current_queue_cursor_format) VALUES ('Other', 'other', $1, 1) RETURNING id",
    )
    .bind(fixture.user)
    .fetch_one(&fixture.db)
    .await
    .unwrap();
    let items = fixture.queue_songs("de").await;
    fixture.play(items[0], &[]).await;
    fixture.rule(template, "song", "before", None).await;
    fixture.tick().await;
    let block = fixture.block_of(items[1]).await;
    assert_eq!(fixture.wait_for(block, "ready").await.as_deref(), Some("e"));

    drop(held);
    hanging.await.unwrap().unwrap();
}

#[sqlx::test(migrations = "./migrations")]
async fn chart_announcements_are_rendered_before_their_songs_are_queued(db: PgPool) {
    let fixture = Fixture::new(db, true).await;
    let (chart, items) = fixture.queue_playlist("a").await;
    for (position, title) in [(1, "b"), (2, "c")] {
        let song = fixture.song(title).await;
        sqlx::query("INSERT INTO playlist_songs (playlist_id, song_id, position) VALUES ($1, $2, $3)")
            .bind(chart)
            .bind(song)
            .bind(position)
            .execute(&fixture.db)
            .await
            .unwrap();
    }
    sqlx::query("UPDATE playlists SET mode = 'chart'")
        .execute(&fixture.db)
        .await
        .unwrap();
    sqlx::query("UPDATE station_queue SET playlist_last = false")
        .execute(&fixture.db)
        .await
        .unwrap();
    let template = fixture
        .template("Number {{next.countdown}}: {{next.title}} after {{prev.title}}")
        .await;
    let rule = fixture.rule(template, "song", "before", Some(chart)).await;
    sqlx::query("UPDATE station_tts_rules SET pregenerate = 'playlist' WHERE id = $1")
        .bind(rule)
        .execute(&fixture.db)
        .await
        .unwrap();

    fixture.tick().await;
    fixture.wait_for(fixture.block_of(items[0]).await, "ready").await;
    let mut texts = Vec::new();
    for _ in 0..100 {
        texts = sqlx::query_scalar::<_, String>("SELECT text FROM tts_clips ORDER BY text DESC")
            .fetch_all(&fixture.db)
            .await
            .unwrap();
        if texts.len() == 3 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(texts, ["Number 3: a after", "Number 2: b after a", "Number 1: c after b"]);
}

#[sqlx::test(migrations = "./migrations")]
async fn one_off_speech_is_forgotten_with_its_block(db: PgPool) {
    let fixture = Fixture::new(db, true).await;
    let items = fixture.queue_songs("ab").await;
    fixture.play(items[0], &[]).await;
    let lasting = fixture.template("hello").await;
    let templates = async || -> Vec<Uuid> {
        cleanup::cleanup_one_off_templates(&fixture.db).await.unwrap();
        sqlx::query_scalar("SELECT id FROM tts_templates ORDER BY one_off")
            .fetch_all(&fixture.db)
            .await
            .unwrap()
    };
    let text = |content: &str| {
        BlockText::OneOff(SaveTemplateRequest {
            name: "Once".into(),
            kind: TemplateKind::Handlebars,
            content: content.into(),
            language: "en-US".into(),
            voices: Voices::new(),
        })
    };

    let block = fixture
        .insert_text(&text("Now {{next.title}}"), Some(items[1]), Placement::Before)
        .await;
    fixture.tick().await;
    assert_eq!(fixture.wait_for(block, "ready").await.as_deref(), Some("Now b"));
    let [kept, one_off] = templates().await[..] else {
        panic!("the text goes away before it is heard")
    };
    assert_eq!(kept, lasting);

    // Nobody else can use it.
    let error = queue::insert_manual_block(
        &fixture.db,
        fixture.station,
        &BlockText::Template(one_off),
        None,
        None,
        PlaySettings::default(),
    )
    .await
    .unwrap_err();
    assert_eq!(error.code(), "NOT_FOUND");
    // Without a block there is no text either.
    let beside = Some(Uuid::new_v4());
    queue::insert_manual_block(&fixture.db, fixture.station, &text("lost"), beside, None, PlaySettings::default())
        .await
        .unwrap_err();
    assert_eq!(templates().await, [lasting, one_off]);

    fixture.remove(&[block]).await;
    assert_eq!(templates().await, [lasting]);
}

#[sqlx::test(migrations = "./migrations")]
async fn cleanup_deletes_only_audio_nobody_needs(db: PgPool) {
    let fixture = Fixture::new(db, false).await;
    let dir = fixture.tts.clips_dir();
    std::fs::create_dir_all(&dir).unwrap();
    let clip = async |name: &str, played: Option<i32>, used: i32| -> Uuid {
        std::fs::write(dir.join(name), "").unwrap();
        sqlx::query_scalar(
            "INSERT INTO tts_clips (cache_key, provider, text, file_path, duration_ms, played_at, last_used_at)
             VALUES ($1, 'edge', '', $2, 1000, NOW() - make_interval(hours => $3), NOW() - make_interval(hours => $4)) RETURNING id",
        )
        .bind(name)
        .bind(dir.join(name).to_string_lossy())
        .bind(played)
        .bind(used)
        .fetch_one(&fixture.db)
        .await
        .unwrap()
    };
    sqlx::query("UPDATE tts_settings SET retention_hours = 2")
        .execute(&fixture.db)
        .await
        .unwrap();
    clip("played", Some(3), 5).await;
    clip("just-played", Some(1), 5).await;
    clip("rendered-again", Some(30), 1).await;
    clip("unplayed", None, 5).await;
    clip("forgotten", None, 25).await;
    let queued = clip("queued", Some(30), 30).await;
    let template = fixture.template("hello").await;
    let block = fixture.insert_block(template, None, Placement::Before).await;
    sqlx::query("UPDATE tts_blocks SET clip_id = $2 WHERE queue_item_id = $1")
        .bind(block)
        .bind(queued)
        .execute(&fixture.db)
        .await
        .unwrap();
    std::fs::write(dir.join("in-progress"), "").unwrap();
    let orphan = std::fs::File::create(dir.join("orphan")).unwrap();
    orphan
        .set_modified(std::time::SystemTime::now() - Duration::from_secs(3600))
        .unwrap();

    cleanup::cleanup_clips(&fixture.db, &fixture.tts).await.unwrap();

    let kept = ["in-progress", "just-played", "queued", "rendered-again", "unplayed"];
    assert_eq!(files(&dir), kept);
    let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM tts_clips")
        .fetch_one(&fixture.db)
        .await
        .unwrap();
    assert_eq!(rows, 4);
}

fn files(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}
