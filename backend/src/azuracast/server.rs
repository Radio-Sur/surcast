//! Takes over settings of the server. The only part of an import that changes
//! something Surcast had before, so it has to be chosen.

use chrono::{Local, NaiveTime, Utc};
use sqlx::PgConnection;

use super::error::ImportError;
use super::job::Job;
use super::models::NoticeCode;
use super::source::BackupSchedule;
use crate::backups::{self, BackupSettings};
use crate::errors::DbResult;
use crate::settings::MAX_DAYS;
use crate::web::normalize_public_url;

pub(super) async fn save(conn: &mut PgConnection, job: &Job) -> Result<(), ImportError> {
    job.monitor
        .notice_count(None, NoticeCode::CustomFields, None, job.source.custom_fields);
    if !job.selection.settings {
        return Ok(());
    }
    let settings = &job.source.settings;
    if let Some(url) = public_url(&settings.base_url) {
        // Pages would be redirected to the new address, where AzuraCast may
        // still answer.
        sqlx::query(
            "UPDATE web_settings SET public_url = $1, redirect_to_https = false, updated_at = NOW() WHERE id = 1 AND public_url <> $1",
        )
        .bind(url)
        .execute(&mut *conn)
        .await
        .db_error("failed to import the public address")?;
    }
    if let Some(days) = settings.history_days {
        // Never shorter than before: the history of the stations that were
        // here already would be deleted. 0 keeps it forever.
        sqlx::query(
            "UPDATE system_settings SET updated_at = NOW(), \
             play_history_days = CASE WHEN 0 IN (play_history_days, $1) THEN 0 ELSE GREATEST(play_history_days, $1) END WHERE id = 1",
        )
        .bind(days.clamp(0, MAX_DAYS))
        .execute(&mut *conn)
        .await
        .db_error("failed to import the retention of the history")?;
    }
    if let Some(schedule) = settings.backup {
        save_schedule(conn, schedule).await?;
    }
    if settings.has_lastfm_key {
        job.monitor.notice(None, NoticeCode::LastfmKey, None);
    }
    Ok(())
}

async fn save_schedule(conn: &mut PgConnection, schedule: BackupSchedule) -> Result<(), ImportError> {
    let current = backups::load_settings(&mut *conn).await?;
    let keep = schedule.keep.clamp(0, BackupSettings::MAX_KEPT);
    let settings = BackupSettings {
        enabled: true,
        days: Vec::new(),
        time: local_time(schedule.time),
        // Never fewer than before: those that exist would be deleted. 0
        // keeps all.
        keep_count: if keep == 0 || current.keep_count == 0 {
            0
        } else {
            keep.max(current.keep_count)
        },
        include_music: schedule.with_media,
        ..current
    };
    backups::save_settings(conn, &settings).await?;
    Ok(())
}

/// AzuraCast makes backups by UTC, Surcast by the clock of the server.
fn local_time(time: NaiveTime) -> NaiveTime {
    Utc::now().date_naive().and_time(time).and_utc().with_timezone(&Local).time()
}

/// `None` when there is none, or none that visitors could use.
fn public_url(base_url: &str) -> Option<String> {
    let url = base_url.trim();
    if url.is_empty() {
        None
    } else if url.contains("://") {
        normalize_public_url(url)
    } else {
        normalize_public_url(&format!("https://{url}"))
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use sqlx::PgPool;

    use super::super::source::ServerSettings;
    use super::super::testsupport::{config, everything, job, source};
    use super::*;
    use crate::events::testsupport::user;
    use crate::test_db::run_with_test_db;

    #[test]
    fn the_address_may_lack_its_scheme() {
        for (entered, stored) in [
            ("https://Radio.example.com/", Some("https://radio.example.com")),
            ("http://192.168.1.5:8080", Some("http://192.168.1.5:8080")),
            (" radio.example.com ", Some("https://radio.example.com")),
            ("radio.example.com:8443/", Some("https://radio.example.com:8443")),
            ("", None),
            ("  ", None),
            ("https://radio.example.com/panel", None),
            ("ftp://radio.example.com", None),
            ("not an address", None),
        ] {
            assert_eq!(public_url(entered).as_deref(), stored, "{entered}");
        }
    }

    async fn import(db: &PgPool, job: &Job) {
        let mut transaction = db.begin().await.unwrap();
        save(&mut transaction, job).await.unwrap();
        transaction.commit().await.unwrap();
    }

    /// Address, redirect, days of history, and whether the schedule changed.
    async fn stored(db: &PgPool) -> (String, bool, i32, bool) {
        sqlx::query_as(
            "SELECT w.public_url, w.redirect_to_https, s.play_history_days, b.schedule_changed_at > '2020-01-01' \
             FROM web_settings w, system_settings s, backup_settings b",
        )
        .fetch_one(db)
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn the_history_is_never_kept_for_a_shorter_time() {
        run_with_test_db(async |db| {
            let owner = user(db, "owner", "admin").await;
            for (surcast, azuracast, kept) in [(365, 60, 365), (30, 60, 60), (0, 60, 0), (365, 0, 0), (365, 1_000_000, MAX_DAYS)] {
                sqlx::query("UPDATE system_settings SET play_history_days = $1")
                    .bind(surcast)
                    .execute(&db.pool)
                    .await
                    .unwrap();
                let mut source = source(Vec::new(), Vec::new());
                source.settings.history_days = Some(azuracast);
                let selection = everything(&source);
                import(db, &job(source, selection, config(Path::new("/nowhere")), owner)).await;
                let (_, _, days, _) = stored(db).await;
                assert_eq!(days, kept, "{surcast} days here, {azuracast} in AzuraCast");
            }
        })
        .await;
    }

    #[tokio::test]
    async fn never_fewer_backups_are_kept() {
        run_with_test_db(async |db| {
            let owner = user(db, "owner", "admin").await;
            for (surcast, azuracast, kept) in [(7, 2, 7), (2, 7, 7), (0, 2, 0), (7, 0, 0)] {
                sqlx::query("UPDATE backup_settings SET keep_count = $1")
                    .bind(surcast)
                    .execute(&db.pool)
                    .await
                    .unwrap();
                let mut source = source(Vec::new(), Vec::new());
                source.settings.backup = Some(BackupSchedule {
                    time: NaiveTime::MIN,
                    with_media: false,
                    keep: azuracast,
                });
                let selection = everything(&source);
                import(db, &job(source, selection, config(Path::new("/nowhere")), owner)).await;
                let settings = backups::load_settings(&db.pool).await.unwrap();
                assert_eq!(settings.keep_count, kept, "{surcast} here, {azuracast} in AzuraCast");
            }
        })
        .await;
    }

    #[tokio::test]
    async fn settings_replace_those_of_surcast_only_when_chosen() {
        run_with_test_db(async |db| {
            for statement in [
                "UPDATE web_settings SET public_url = 'https://surcast.example.com', redirect_to_https = true",
                "UPDATE backup_settings SET days = '{1}', include_recordings = true, schedule_changed_at = '2000-01-01'",
            ] {
                sqlx::query(statement).execute(&db.pool).await.unwrap();
            }
            let owner = user(db, "owner", "admin").await;
            let time = NaiveTime::from_hms_opt(3, 30, 0).unwrap();
            let prepare = |settings: ServerSettings| {
                let mut source = source(Vec::new(), Vec::new());
                source.settings = settings;
                source.custom_fields = 2;
                let selection = everything(&source);
                job(source, selection, config(Path::new("/nowhere")), owner)
            };
            let settings = |base_url: &str| ServerSettings {
                base_url: base_url.into(),
                history_days: Some(400),
                has_lastfm_key: true,
                backup: Some(BackupSchedule {
                    time,
                    with_media: true,
                    keep: 5000,
                }),
            };
            let codes = |job: &Job| job.monitor.notices().iter().map(|notice| notice.code).collect::<Vec<_>>();
            let before = ("https://surcast.example.com".to_owned(), true, 365, false);

            let mut not_chosen = prepare(settings("https://radio.example.com"));
            not_chosen.selection.settings = false;
            import(db, &not_chosen).await;
            assert_eq!(stored(db).await, before);
            assert_eq!(codes(&not_chosen), [NoticeCode::CustomFields]);

            import(db, &prepare(ServerSettings::default())).await;
            assert_eq!(stored(db).await, before, "what AzuraCast had not set stays");

            let chosen = prepare(settings("radio.example.com"));
            import(db, &chosen).await;
            assert_eq!(stored(db).await, ("https://radio.example.com".to_owned(), false, 400, true));
            assert_eq!(codes(&chosen), [NoticeCode::CustomFields, NoticeCode::LastfmKey]);
            let schedule = backups::load_settings(&db.pool).await.unwrap();
            let today = Utc::now().with_timezone(&Local).date_naive();
            let in_utc = today.and_time(schedule.time).and_local_timezone(Local).unwrap().with_timezone(&Utc);
            assert_eq!(in_utc.time(), time);
            assert!(schedule.enabled && schedule.days.is_empty());
            assert!(schedule.include_music && schedule.include_recordings);
            assert_eq!(schedule.keep_count, BackupSettings::MAX_KEPT);
        })
        .await;
    }
}
