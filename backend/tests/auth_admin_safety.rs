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
