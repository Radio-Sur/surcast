use lofty::tag::{ItemValue, TagItem, TagType};

use super::*;
use crate::test_db::run_with_test_db;

fn tag(fields: &[(ItemKey, &str)]) -> Tag {
    let mut tag = Tag::new(TagType::VorbisComments);
    for (key, text) in fields {
        assert!(tag.push(TagItem::new(*key, ItemValue::Text((*text).into()))));
    }
    tag
}

#[test]
fn several_values_in_a_file_are_kept_whole() {
    use ItemKey::{TrackArtist, TrackArtists};
    let repeated = tag(&[(TrackArtist, "Kora & Kayah"), (TrackArtist, "Hi, Lo")]);
    let expected = Some(vec!["Kora & Kayah".to_owned(), "Hi, Lo".to_owned()]);
    for credit in [
        "Kora & Kayah / Hi, Lo",
        "Kora & Kayah/Hi, Lo",
        "Kora & Kayah, Hi, Lo",
        "Kora & Kayah",
    ] {
        assert_eq!(several_artists(&repeated, credit), expected, "{credit}");
    }
    for credit in ["Hi, Lo", "Somebody else", ""] {
        assert_eq!(several_artists(&repeated, credit), None, "the credit was edited: {credit}");
    }

    let picard = tag(&[(TrackArtist, "Kora feat. Kayah"), (TrackArtists, "Kora"), (TrackArtists, " Kayah ")]);
    assert_eq!(
        several_artists(&picard, "Kora feat. Kayah"),
        Some(vec!["Kora".into(), "Kayah".into()])
    );

    let long = "x".repeat(MAX_NAME_LENGTH + 1);
    for (fields, credit) in [
        (vec![(TrackArtist, "Kora & Kayah")], "Kora & Kayah"),
        (vec![(TrackArtist, "Kora"), (TrackArtist, "KORA")], "Kora"),
        (vec![(TrackArtist, "Kora"), (TrackArtists, "Kora")], "Kora"),
        (vec![(TrackArtist, "Kora"), (TrackArtist, long.as_str())], "Kora"),
        (vec![(TrackArtists, "Kora"), (TrackArtists, "Kayah")], ""),
    ] {
        assert_eq!(several_artists(&tag(&fields), credit), None, "{fields:?}");
    }
}

#[tokio::test]
async fn copies_get_the_artists_of_their_files_and_all_have_the_same_columns() {
    use id3::TagLike;
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("both.mp3");
    // One silent MPEG frame.
    let mut frame = vec![0xFF, 0xFB, 0x90, 0x64];
    frame.resize(417, 0);
    std::fs::write(&path, frame).unwrap();
    let mut tag = id3::Tag::new();
    tag.set_text("TPE1", "Kora & Kayah\0Sia");
    tag.write_to_path(&path, id3::Version::Id3v24).unwrap();

    // As in a seed from before there were any lists.
    let mut songs = json!([
        {"artist": "Kora & Kayah / Sia", "file_path": "both.mp3"},
        {"artist": "Moby & Sia", "file_path": "gone.mp3"},
        {"artist": "Moby", "file_path": "gone.mp3", "artists": ["Richard"], "artists_source": "manual"},
    ]);
    read_copies(folder.path().to_str().unwrap(), &mut songs).await.unwrap();
    let lists: Vec<_> = songs
        .as_array()
        .unwrap()
        .iter()
        .map(|song| (song["artists"].clone(), song["artists_source"].clone()))
        .collect();
    let expected = [
        (json!(["Kora & Kayah", "Sia"]), json!("tags")),
        (json!([]), json!("pending")),
        (json!(["Richard"]), json!("manual")),
    ];
    assert_eq!(lists, expected);
}

async fn run(db: &PgPool, sql: &str) {
    sqlx::raw_sql(sql)
        .execute(db)
        .await
        .unwrap_or_else(|error| panic!("{error}: {sql}"));
}

async fn song(db: &PgPool, credit: &str, artists: &[&str], source: &str) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO songs (title, file_path, artist, artists, artists_source) VALUES ('Song', $1 || '.mp3', $1, $2, $3) RETURNING id",
    )
    .bind(credit)
    .bind(artists)
    .bind(source)
    .fetch_one(db)
    .await
    .unwrap()
}

async fn list(db: &PgPool, song: Uuid) -> (Vec<String>, String) {
    sqlx::query_as("SELECT artists, artists_source FROM songs WHERE id = $1")
        .bind(song)
        .fetch_one(db)
        .await
        .unwrap()
}

fn listed(artists: &[&str], source: &str) -> (Vec<String>, String) {
    (artists.iter().map(|name| name.to_string()).collect(), source.into())
}

async fn station(db: &PgPool) {
    run(
        db,
        "INSERT INTO users (username, password_hash) VALUES ('owner', 'x');
         INSERT INTO stations (name, slug, created_by) SELECT 'Radio', 'radio', id FROM users;",
    )
    .await;
}

async fn play(db: &PgPool, song: Option<Uuid>, kind: &str, credit: &str) -> i64 {
    sqlx::query_scalar(
        "INSERT INTO play_history (station_id, song_id, kind, title, artist)
         SELECT id, $1, $2, 'T', $3 FROM stations RETURNING id",
    )
    .bind(song)
    .bind(kind)
    .bind(credit)
    .fetch_one(db)
    .await
    .unwrap()
}

async fn played(db: &PgPool, play: i64) -> Vec<String> {
    sqlx::query_scalar("SELECT artists FROM play_history WHERE id = $1")
        .bind(play)
        .fetch_one(db)
        .await
        .unwrap()
}

#[tokio::test]
async fn pending_songs_and_old_plays_are_split() {
    run_with_test_db(async |db| {
        let db = &db.pool;
        station(db).await;
        run(db, "INSERT INTO artist_names (name) VALUES ('Kasia & Basia')").await;
        // More than one batch.
        run(
            db,
            "INSERT INTO songs (title, file_path, artist) SELECT n::text, n::text, 'A' || n || ' / B' || n FROM generate_series(1, 450) n",
        )
        .await;
        let pair = song(db, "Oliver Heldens / Hi-Lo", &[], "pending").await;
        let known = song(db, "Kasia & Basia", &[], "pending").await;
        let nameless = song(db, "", &[], "pending").await;
        let by_hand = song(db, "Moby & Sia", &["Moby & Sia"], "manual").await;
        let same = play(db, Some(pair), "song", "Oliver Heldens / Hi-Lo").await;
        let earlier = play(db, Some(pair), "song", "HI-LO feat. Oliver Heldens").await;
        let deleted = play(db, None, "song", "Moby, Sia").await;
        let live = play(db, None, "live", "Moby & Sia").await;

        settle_all(db, "/nowhere").await.unwrap();
        fill_history(db).await.unwrap();

        assert_eq!(list(db, pair).await, listed(&["Oliver Heldens", "Hi-Lo"], "text"));
        assert_eq!(list(db, known).await, listed(&["Kasia & Basia"], "text"));
        assert_eq!(list(db, nameless).await, listed(&[], "text"));
        assert_eq!(list(db, by_hand).await, listed(&["Moby & Sia"], "manual"));
        let split: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM songs WHERE artists = ARRAY['A' || title, 'B' || title] AND artists_source = 'text'")
                .fetch_one(db)
                .await
                .unwrap();
        assert_eq!(split, 450);
        assert_eq!(played(db, same).await, ["Oliver Heldens", "Hi-Lo"]);
        assert_eq!(played(db, earlier).await, ["HI-LO", "Oliver Heldens"]);
        assert_eq!(played(db, deleted).await, ["Moby", "Sia"]);
        assert!(played(db, live).await.is_empty(), "the name of a DJ is no credit");
    })
    .await;
}

#[tokio::test]
async fn a_list_made_for_another_credit_is_not_saved() {
    run_with_test_db(async |db| {
        let db = &db.pool;
        let song = song(db, "Moby & Sia", &[], "pending").await;
        let entry = |credit: &str, was| Entry {
            id: song,
            credit: credit.into(),
            was,
            artists: vec!["Wrong".into()],
            source: "text",
        };
        let mut conn = db.acquire().await.unwrap();
        // Edited, and split by somebody else meanwhile.
        for outdated in [entry("Moby", "pending"), entry("Moby & Sia", "text")] {
            assert!(save(&mut conn, &[outdated]).await.unwrap().is_empty());
        }
        assert_eq!(list(db, song).await, listed(&[], "pending"));
    })
    .await;
}

#[tokio::test]
async fn other_names_correct_what_was_split_with_the_old_ones() {
    run_with_test_db(async |db| {
        let db = &db.pool;
        station(db).await;
        let pair = song(db, "Kasia & Basia feat. Sia", &["Kasia", "Basia", "Sia"], "text").await;
        let other = song(db, "Moby & Sia", &["Moby", "Sia"], "text").await;
        let by_hand = song(db, "Kasia & Basia", &["Kasia", "Basia"], "manual").await;
        let tagged = song(db, "Kasia & Basia ", &["Kasia", "Basia"], "tags").await;
        let past = play(db, Some(pair), "song", "Kasia & Basia feat. Sia").await;

        let names = [
            "  kasia & basia ".to_owned(),
            "KASIA & BASIA".into(),
            String::new(),
            "Żar, The".into(),
        ];
        let (saved, changed) = save_names(db, &names).await.unwrap();
        assert_eq!(
            (saved.as_slice(), changed),
            (&["kasia & basia".to_owned(), "Żar, The".into()][..], 1)
        );
        assert_eq!(load_names(db).await.unwrap(), saved);
        assert_eq!(list(db, pair).await, listed(&["Kasia & Basia", "Sia"], "text"));
        assert_eq!(played(db, past).await, ["Kasia & Basia", "Sia"]);
        assert_eq!(list(db, other).await, listed(&["Moby", "Sia"], "text"));
        assert_eq!(list(db, by_hand).await, listed(&["Kasia", "Basia"], "manual"));
        assert_eq!(list(db, tagged).await, listed(&["Kasia", "Basia"], "tags"));

        for wrong in [
            vec!["x".repeat(MAX_NAME_LENGTH + 1)],
            (0..=MAX_NAMES).map(|n| format!("Name {n}")).collect(),
        ] {
            assert_eq!(save_names(db, &wrong).await.unwrap_err().code(), "ARTIST_NAMES_INVALID");
        }
        assert_eq!(load_names(db).await.unwrap(), saved, "nothing was changed");

        assert_eq!(save_names(db, &[]).await.unwrap(), (Vec::new(), 1));
        assert_eq!(list(db, pair).await, listed(&["Kasia", "Basia", "Sia"], "text"));
        assert_eq!(played(db, past).await, ["Kasia", "Basia", "Sia"]);
    })
    .await;
}

#[tokio::test]
async fn searching_by_artist_has_indexes() {
    use crate::songs::artists::by_artist_sql;
    run_with_test_db(async |db| {
        let mut tx = db.pool.begin().await.unwrap();
        // The table is too small for them otherwise.
        sqlx::query("SET LOCAL enable_seqscan = off").execute(&mut *tx).await.unwrap();
        for query in [
            format!("SELECT * FROM songs WHERE {}", by_artist_sql("songs", "'Hi-Lo'")),
            format!(
                "SELECT s.id FROM unnest(ARRAY['Hi-Lo', 'Moby']) AS a(artist) JOIN songs s ON {}",
                by_artist_sql("s", "a.artist")
            ),
        ] {
            let plan: Vec<String> = sqlx::query_scalar(&format!("EXPLAIN {query}")).fetch_all(&mut *tx).await.unwrap();
            let plan = plan.join("\n");
            assert!(plan.contains("idx_songs_artists") && plan.contains("idx_songs_credit"), "{plan}");
        }
    })
    .await;
}
