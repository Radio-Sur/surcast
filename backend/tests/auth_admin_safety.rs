use std::time::Duration;

use sqlx::PgPool;
use surcast_backend::auth::{
    models::Role,
    repository::{self, UserChanges},
};
use uuid::Uuid;

#[sqlx::test(migrations = "./migrations")]
async fn concurrent_admin_removal_keeps_one_admin(db: PgPool) {
    let a = Uuid::new_v4();
    let b = Uuid::new_v4();
    repository::insert_user(&db, a, "first", "unused", &Role::Admin).await.unwrap();
    repository::insert_user(&db, b, "second", "unused", &Role::Admin).await.unwrap();
    let demote = UserChanges {
        role: Some(Role::Demo),
        ..UserChanges::default()
    };
    let (deleted, demoted) = tokio::join!(repository::delete_user(&db, a), repository::update_user(&db, b, &demote));
    assert_ne!(deleted.is_ok(), demoted.is_ok());
    let admins: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM users WHERE role='admin'")
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(admins, 1);
}

#[sqlx::test(migrations = "./migrations")]
async fn concurrent_disabling_keeps_one_active_admin(db: PgPool) {
    let a = Uuid::new_v4();
    let b = Uuid::new_v4();
    repository::insert_user(&db, a, "first", "unused", &Role::Admin).await.unwrap();
    repository::insert_user(&db, b, "second", "unused", &Role::Admin).await.unwrap();
    let disable = UserChanges {
        is_active: Some(false),
        ..UserChanges::default()
    };
    let (first, second) = tokio::join!(repository::update_user(&db, a, &disable), repository::update_user(&db, b, &disable));
    assert_ne!(first.is_ok(), second.is_ok());
    let refused = first.and(second).unwrap_err();
    assert_eq!(refused.code(), "LAST_ADMIN");
}

#[sqlx::test(migrations = "./migrations")]
async fn accounts_change_and_sign_in_while_a_transaction_refers_to_another(db: PgPool) {
    let a = Uuid::new_v4();
    let b = Uuid::new_v4();
    repository::insert_user(&db, a, "first", "unused", &Role::Admin).await.unwrap();
    repository::insert_user(&db, b, "second", "unused", &Role::Admin).await.unwrap();
    // As the foreign keys of an import do for minutes.
    let mut import = db.begin().await.unwrap();
    sqlx::query("SELECT id FROM users WHERE id = $1 FOR KEY SHARE")
        .bind(a)
        .execute(&mut *import)
        .await
        .unwrap();
    let demote = UserChanges {
        role: Some(Role::User),
        ..UserChanges::default()
    };
    let changes = async {
        repository::update_user(&db, b, &demote).await.unwrap();
        let user = repository::find_user_by_id(&db, a).await.unwrap().unwrap();
        assert!(repository::record_login(&db, &user).await.unwrap().is_some());
    };
    tokio::time::timeout(Duration::from_secs(5), changes)
        .await
        .expect("everybody waits for the import");
    import.rollback().await.unwrap();
}

#[sqlx::test(migrations = "./migrations")]
async fn a_station_made_while_its_owner_is_deleted_stays(db: PgPool) {
    let a = Uuid::new_v4();
    let b = Uuid::new_v4();
    repository::insert_user(&db, a, "first", "unused", &Role::Admin).await.unwrap();
    repository::insert_user(&db, b, "second", "unused", &Role::Admin).await.unwrap();
    let mut creation = db.begin().await.unwrap();
    sqlx::query("INSERT INTO stations (name, created_by) VALUES ('New', $1)")
        .bind(a)
        .execute(&mut *creation)
        .await
        .unwrap();
    let commit = async {
        // As soon as the deletion waits for it.
        loop {
            let waits: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM pg_stat_activity WHERE datname = current_database() AND wait_event_type = 'Lock')",
            )
            .fetch_one(&db)
            .await
            .unwrap();
            if waits {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        creation.commit().await.unwrap();
    };
    let (deleted, ()) = tokio::join!(repository::delete_user(&db, a), commit);
    assert_eq!(deleted.unwrap(), 1);
    let owner: Uuid = sqlx::query_scalar("SELECT created_by FROM stations").fetch_one(&db).await.unwrap();
    assert_eq!(owner, b);
}
