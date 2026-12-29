//! Saves roles and accounts. Whoever gets less than before asks for more;
//! nobody notices rights they should not have, so none are guessed.

use std::collections::{HashMap, HashSet};

use sqlx::PgConnection;
use uuid::Uuid;

use super::error::ImportError;
use super::job::{Job, Saved};
use super::models::NoticeCode;
use super::source::{Role, User};
use crate::auth::models::Role as AccountType;
use crate::auth::passwords;
use crate::auth::permissions::{GlobalPermission, PlaylistPermission, StationPermission};
use crate::auth::roles::models::{PlaylistGrant, SaveRoleRequest, StationGrant};
use crate::auth::roles::repository::write_role;
use crate::auth::two_factor::secret_from_uri;
use crate::errors::DbResult;

/// Of the columns for usernames, display names and names of roles.
const MAX_NAME: usize = 255;
/// No password has this hash.
const NO_PASSWORD: &str = "!";
/// A global permission of AzuraCast, and one on single stations.
const EVERYTHING: &str = "administer all";

pub(super) async fn save(conn: &mut PgConnection, job: &Job, saved: &Saved) -> Result<(), ImportError> {
    if !job.selection.accounts {
        return Ok(());
    }
    let roles = save_roles(conn, job, saved).await?;
    save_users(conn, job, &roles).await?;
    job.monitor.notice_count(None, NoticeCode::ApiKeys, None, job.source.api_keys);
    job.monitor.notice_count(None, NoticeCode::Passkeys, None, job.source.passkeys);
    Ok(())
}

/// What became of the roles, by their numbers.
#[derive(Default)]
struct Roles {
    /// Their accounts are administrators, which have no roles here.
    administrators: HashSet<i64>,
    created: HashMap<i64, Uuid>,
}

/// An imported station with what roles can refer to.
struct Imported {
    number: i64,
    id: Uuid,
    playlists: Vec<Uuid>,
}

async fn save_roles(conn: &mut PgConnection, job: &Job, saved: &Saved) -> Result<Roles, ImportError> {
    let names: Vec<String> = sqlx::query_scalar("SELECT name FROM roles")
        .fetch_all(&mut *conn)
        .await
        .db_error("failed to list the names of roles")?;
    let mut taken: HashSet<String> = names.into_iter().collect();
    let stations: Vec<Imported> = job
        .stations()
        .map(|(station, _, id)| Imported {
            number: station.id,
            id,
            playlists: station
                .playlists
                .iter()
                .filter_map(|playlist| saved.playlists.get(&playlist.id).copied())
                .collect(),
        })
        .collect();

    let mut roles = Roles::default();
    for role in &job.source.roles {
        job.monitor.check()?;
        if role.global.iter().any(|permission| permission == EVERYTHING) {
            roles.administrators.insert(role.id);
            continue;
        }
        let wanted = match clean(&role.name) {
            name if name.is_empty() => "AzuraCast".to_owned(),
            name => name,
        };
        let name = free_name(&wanted, &taken);
        if name != wanted {
            job.monitor.notice(None, NoticeCode::RoleRenamed, Some(&name));
        }
        let rights = Rights::of(role, &stations);
        if rights.reduced {
            job.monitor.notice(None, NoticeCode::RoleReduced, Some(&name));
        }
        let id = Uuid::new_v4();
        write_role(conn, id, &rights.into_request(name.clone()).try_into()?, true).await?;
        taken.insert(name);
        roles.created.insert(role.id, id);
        job.monitor.count(|counts| counts.roles += 1);
    }
    Ok(roles)
}

/// The permissions of a role in the terms of Surcast.
#[derive(Default)]
struct Rights {
    global: Vec<GlobalPermission>,
    stations: Vec<(Uuid, Vec<StationPermission>)>,
    /// With every permission on them.
    playlists: Vec<Uuid>,
    /// Whether something is missing.
    reduced: bool,
}

impl Rights {
    fn of(role: &Role, stations: &[Imported]) -> Self {
        let mut rights = Self::default();
        let mut on_every_station = false;
        for permission in &role.global {
            match permission.as_str() {
                "administer settings" => rights.global.push(GlobalPermission::SystemSettings),
                "administer stations" => {
                    rights.global.push(GlobalPermission::StationsCreate);
                    on_every_station = true;
                }
                _ => rights.reduced = true,
            }
        }
        for station in stations {
            let mut granted = Vec::new();
            if on_every_station {
                rights.add(EVERYTHING, station, &mut granted);
            }
            for permission in role.stations.get(&station.number).into_iter().flatten() {
                rights.add(permission, station, &mut granted);
            }
            if !granted.is_empty() {
                // Every other one includes it.
                granted.push(StationPermission::View);
                rights.stations.push((station.id, granted));
            }
        }
        // Theirs were all stations, also those of the future.
        rights.reduced |= on_every_station;
        rights
    }

    fn add(&mut self, permission: &str, station: &Imported, granted: &mut Vec<StationPermission>) {
        use StationPermission as S;
        let (permissions, is_complete): (&[S], bool) = match permission {
            // The library, which stations have to themselves there, is shared.
            EVERYTHING => (S::ALL, false),
            "view station management" => (&[S::View], true),
            "view station reports" => (&[S::Reports], true),
            "manage station profile" => (&[S::Settings], true),
            "manage station broadcasting" => (&[S::Broadcast, S::Queue], true),
            "manage station streamers" => (&[S::Streamers, S::Recordings], true),
            "manage station mounts" => (&[S::Mounts], true),
            "manage station web hooks" => (&[S::Webhooks], true),
            "manage station media" => {
                self.global.push(GlobalPermission::PlaylistsCreate);
                self.playlists.extend(&station.playlists);
                // Any right to the library would reach the music of others.
                (&[S::Programming, S::Queue], false)
            }
            // Also `manage station automation`, which opens nothing in
            // AzuraCast.
            _ => (&[], false),
        };
        granted.extend(permissions);
        self.reduced |= !is_complete;
    }

    fn into_request(self, name: String) -> SaveRoleRequest {
        let every_permission: Vec<String> = PlaylistPermission::ALL
            .iter()
            .map(|permission| permission.as_str().to_owned())
            .collect();
        SaveRoleRequest {
            name,
            description: String::new(),
            permissions: self.global.iter().map(|permission| permission.as_str().to_owned()).collect(),
            all_stations_permissions: Vec::new(),
            stations: self
                .stations
                .into_iter()
                .map(|(station_id, permissions)| StationGrant {
                    station_id,
                    permissions: permissions.iter().map(|permission| permission.as_str().to_owned()).collect(),
                })
                .collect(),
            all_playlists_permissions: Vec::new(),
            playlists: self
                .playlists
                .into_iter()
                .map(|playlist_id| PlaylistGrant {
                    playlist_id,
                    permissions: every_permission.clone(),
                })
                .collect(),
        }
    }
}

async fn save_users(conn: &mut PgConnection, job: &Job, roles: &Roles) -> Result<(), ImportError> {
    let usernames: Vec<String> = sqlx::query_scalar("SELECT username FROM users")
        .fetch_all(&mut *conn)
        .await
        .db_error("failed to list usernames")?;
    // `Anna@example.com` and `anna@example.com` are hardly two people.
    let mut taken: HashSet<String> = usernames.iter().map(|username| username.to_lowercase()).collect();
    for user in &job.source.users {
        job.monitor.check()?;
        let username = clean(&user.email);
        if username.is_empty() {
            continue;
        }
        if taken.insert(username.to_lowercase()) {
            save_user(conn, job, roles, user, &username).await?;
        } else {
            job.monitor.notice(None, NoticeCode::AccountExists, Some(&username));
        }
    }
    Ok(())
}

async fn save_user(conn: &mut PgConnection, job: &Job, roles: &Roles, user: &User, username: &str) -> Result<(), ImportError> {
    let is_admin = user.role_ids.iter().any(|role| roles.administrators.contains(role));
    let has_password = passwords::is_usable(&user.password_hash);
    let id = Uuid::new_v4();
    let created = sqlx::query(
        "INSERT INTO users (id, username, password_hash, role, display_name, is_active) VALUES ($1, $2, $3, $4, $5, $6) \
         ON CONFLICT (username) DO NOTHING",
    )
    .bind(id)
    .bind(username)
    .bind(if has_password { user.password_hash.as_str() } else { NO_PASSWORD })
    .bind(if is_admin { AccountType::Admin } else { AccountType::User })
    .bind(clean(&user.name))
    .bind(has_password)
    .execute(&mut *conn)
    .await
    .db_error("failed to import an account")?;
    if created.rows_affected() == 0 {
        // Created by somebody else just now.
        job.monitor.notice(None, NoticeCode::AccountExists, Some(username));
        return Ok(());
    }
    if !is_admin {
        let role_ids: Vec<Uuid> = user.role_ids.iter().filter_map(|role| roles.created.get(role).copied()).collect();
        sqlx::query("INSERT INTO user_roles (user_id, role_id) SELECT DISTINCT $1::uuid, id FROM unnest($2::uuid[]) AS id")
            .bind(id)
            .bind(role_ids)
            .execute(&mut *conn)
            .await
            .db_error("failed to assign imported roles")?;
    }
    if !has_password {
        job.monitor.notice(None, NoticeCode::AccountPassword, Some(username));
    }
    if let Some(uri) = user.two_factor.as_deref().filter(|uri| !uri.trim().is_empty()) {
        match secret_from_uri(uri) {
            // There are no recovery codes. A code from the app makes new ones.
            Some(secret) => {
                sqlx::query("INSERT INTO user_two_factor (user_id, secret, confirmed_at) VALUES ($1, $2, NOW())")
                    .bind(id)
                    .bind(secret)
                    .execute(&mut *conn)
                    .await
                    .db_error("failed to import a two-factor secret")?;
            }
            None => job.monitor.notice(None, NoticeCode::TwoFactorDropped, Some(username)),
        }
    }
    job.monitor.count(|counts| counts.accounts += 1);
    Ok(())
}

/// Without control characters and spaces around it, as long as fits.
fn clean(text: &str) -> String {
    let text: String = text.chars().filter(|character| !character.is_control()).collect();
    cut(text.trim(), MAX_NAME)
}

fn cut(text: &str, length: usize) -> String {
    text.chars().take(length).collect::<String>().trim_end().to_owned()
}

/// `wanted`, or the first of `wanted (2)`, `wanted (3)`, ... that is not taken.
fn free_name(wanted: &str, taken: &HashSet<String>) -> String {
    let mut name = wanted.to_owned();
    let mut number = 2;
    while taken.contains(&name) {
        let suffix = format!(" ({number})");
        name = cut(wanted, MAX_NAME - suffix.len()) + &suffix;
        number += 1;
    }
    name
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::path::Path;
    use std::sync::Arc;

    use axum::Extension;
    use axum_test::TestServer;
    use chrono::Utc;
    use serde_json::{json, Value};
    use sqlx::PgPool;

    use super::super::source::Source;
    use super::super::testsupport::{config, everything, job, playlist, source, station};
    use super::*;
    use crate::api::router::router_for_state;
    use crate::auth::roles::models::RoleResponse;
    use crate::auth::roles::repository::list_roles;
    use crate::auth::throttle::LoginThrottle;
    use crate::auth::two_factor::Secret;
    use crate::events::testsupport::{state, user as add_user};
    use crate::test_db::run_with_test_db;

    /// Made by PHP for `Redaktor-Haslo-9`.
    const PHP_HASH: &str = "$argon2id$v=19$m=65536,t=4,p=1$THlqMlZremJEdHZoZmc1QQ$Q3ehZjUUYwhQAV571IHFXDnFnAQjfO2ugYQ/ADqXfI4";
    const SECRET: &str = "JBSWY3DPEHPK3PXPJBSWY3DPEHPK3PXP";

    fn role(id: i64, name: &str, global: &[&str], stations: &[(i64, &[&str])]) -> Role {
        let names = |names: &[&str]| names.iter().map(|name| name.to_string()).collect::<Vec<_>>();
        Role {
            id,
            name: name.into(),
            global: names(global),
            stations: stations.iter().map(|(id, permissions)| (*id, names(permissions))).collect(),
        }
    }

    fn user(email: &str, role_ids: &[i64]) -> User {
        User {
            email: email.into(),
            name: format!("Name of {email}"),
            password_hash: PHP_HASH.into(),
            two_factor: None,
            role_ids: role_ids.to_vec(),
        }
    }

    /// Imports accounts, and the first station if there is one, in the name of
    /// the new administrator `owner`.
    async fn import(db: &PgPool, source: Source) -> (Job, Saved) {
        let owner = add_user(db, "owner", "admin").await;
        let mut selection = everything(&source);
        selection.stations.truncate(1);
        let job = job(source, selection, config(Path::new("/nowhere")), owner);
        let mut saved = Saved::default();
        for (station, _, id) in job.stations() {
            sqlx::query("INSERT INTO stations (id, name, slug, created_by) VALUES ($1, $2, 'imported', $3)")
                .bind(id)
                .bind(&station.name)
                .bind(owner)
                .execute(db)
                .await
                .unwrap();
            for playlist in &station.playlists {
                let id = sqlx::query_scalar("INSERT INTO playlists (name, created_by) VALUES ($1, $2) RETURNING id")
                    .bind(&playlist.name)
                    .bind(owner)
                    .fetch_one(db)
                    .await
                    .unwrap();
                saved.playlists.insert(playlist.id, id);
            }
        }
        let mut transaction = db.begin().await.unwrap();
        save(&mut transaction, &job, &saved).await.unwrap();
        transaction.commit().await.unwrap();
        (job, saved)
    }

    /// The names a notice was given for.
    fn noticed(job: &Job, code: NoticeCode) -> BTreeSet<String> {
        let notices = job.monitor.notices().into_iter().filter(|notice| notice.code == code);
        notices.filter_map(|notice| notice.name).collect()
    }

    fn found<'a>(roles: &'a [RoleResponse], name: &str) -> &'a RoleResponse {
        roles
            .iter()
            .find(|role| role.name == name)
            .unwrap_or_else(|| panic!("no role {name}"))
    }

    #[tokio::test]
    async fn every_permission_becomes_what_it_was_or_less() {
        const ALL: &[&str] = &[
            "station.broadcast",
            "station.delete",
            "station.mounts",
            "station.programming",
            "station.queue",
            "station.recordings",
            "station.reports",
            "station.settings",
            "station.streamers",
            "station.view",
            "station.webhooks",
        ];
        const MEDIA: &str = "manage station media";
        // On the station, and whether something is missing.
        let on_station: &[(&str, &[&str], bool)] = &[
            ("administer all", ALL, true),
            ("view station management", &["station.view"], false),
            ("view station reports", &["station.reports", "station.view"], false),
            ("view station logs", &[], true),
            ("manage station profile", &["station.settings", "station.view"], false),
            (
                "manage station broadcasting",
                &["station.broadcast", "station.queue", "station.view"],
                false,
            ),
            (
                "manage station streamers",
                &["station.recordings", "station.streamers", "station.view"],
                false,
            ),
            ("manage station mounts", &["station.mounts", "station.view"], false),
            ("manage station remotes", &[], true),
            (MEDIA, &["station.programming", "station.queue", "station.view"], true),
            ("delete station media", &[], true),
            ("manage station sftp users", &[], true),
            // It opens nothing in AzuraCast.
            ("manage station automation", &[], true),
            ("manage station web hooks", &["station.view", "station.webhooks"], false),
            ("manage station podcasts", &[], true),
        ];
        // For the server and on the station.
        let global: &[(&str, &[&str], &[&str], bool)] = &[
            ("view administration", &[], &[], true),
            ("view system logs", &[], &[], true),
            ("administer settings", &["system.settings"], &[], false),
            ("administer api keys", &[], &[], true),
            ("administer stations", &["stations.create"], ALL, true),
            ("administer custom fields", &[], &[], true),
            ("administer backups", &[], &[], true),
            ("administer storage locations", &[], &[], true),
        ];
        run_with_test_db(async |db| {
            let mut one = station(1, "One");
            one.playlists = vec![playlist(11, "Hits"), playlist(12, "Oldies")];
            let mut two = station(2, "Two");
            two.playlists = vec![playlist(21, "Not imported")];
            let mut source = source(vec![one, two], Vec::new());
            for (index, (permission, _, _)) in on_station.iter().enumerate() {
                // The second station is not imported.
                let stations: &[(i64, &[&str])] = &[(1, &[*permission]), (2, &["administer all"])];
                source
                    .roles
                    .push(role(100 + index as i64, &format!("On station: {permission}"), &[], stations));
            }
            for (index, (permission, ..)) in global.iter().enumerate() {
                source.roles.push(role(200 + index as i64, permission, &[*permission], &[]));
            }
            source.roles.push(role(300, "Elsewhere", &[], &[(2, &["administer all"])]));
            source
                .roles
                .push(role(301, "Super", &["view administration", "administer all"], &[]));

            let (job, saved) = import(db, source).await;
            let station_id = job.station_ids[&1];
            let roles = list_roles(db).await.unwrap();
            let reduced = noticed(&job, NoticeCode::RoleReduced);
            let granted = |role: &RoleResponse| -> Vec<String> {
                assert!(role.all_stations_permissions.is_empty() && role.all_playlists_permissions.is_empty());
                assert!(role.stations.iter().all(|grant| grant.station_id == station_id), "{}", role.name);
                role.stations.iter().flat_map(|grant| grant.permissions.clone()).collect()
            };
            for (permission, expected, is_reduced) in on_station {
                let role = found(&roles, &format!("On station: {permission}"));
                assert_eq!(granted(role), *expected, "{permission}");
                assert_eq!(reduced.contains(&role.name), *is_reduced, "{permission}");
                if *permission == MEDIA {
                    assert_eq!(role.permissions, ["playlists.create"], "the library has the music of all stations");
                    let playlists: BTreeSet<Uuid> = role.playlists.iter().map(|grant| grant.playlist_id).collect();
                    assert_eq!(playlists, saved.playlists.values().copied().collect());
                    for grant in &role.playlists {
                        let every = ["playlist.delete", "playlist.edit", "playlist.songs", "playlist.view"];
                        assert_eq!(grant.permissions, every);
                    }
                } else {
                    assert!(role.permissions.is_empty() && role.playlists.is_empty(), "{permission}");
                }
            }
            for (permission, on_server, on_station, is_reduced) in global {
                let role = found(&roles, permission);
                assert_eq!(role.permissions, *on_server, "{permission}");
                assert_eq!(granted(role), *on_station, "{permission}");
                assert_eq!(reduced.contains(*permission), *is_reduced, "{permission}");
            }
            assert!(granted(found(&roles, "Elsewhere")).is_empty());
            assert!(!reduced.contains("Elsewhere"));
            assert!(!roles.iter().any(|role| role.name == "Super"));
            assert_eq!(job.monitor.counts().roles, roles.len() as u64);
        })
        .await;
    }

    #[tokio::test]
    async fn a_role_with_a_taken_name_gets_another_one() {
        run_with_test_db(async |db| {
            let long = "ż".repeat(255);
            sqlx::query("INSERT INTO roles (name) VALUES ('Editors'), ('Editors (2)'), ($1)")
                .bind(&long)
                .execute(&db.pool)
                .await
                .unwrap();
            let mut source = source(Vec::new(), Vec::new());
            source.roles = vec![
                role(1, " Edi\ttors ", &[], &[]),
                role(2, "Editors", &["administer settings"], &[]),
                role(3, &long, &[], &[]),
                role(4, "Others", &[], &[]),
            ];
            source.users = vec![user("a@example.com", &[2, 2, 9])];
            let (job, _) = import(db, source).await;

            let renamed = [
                "Editors (3)".to_owned(),
                "Editors (4)".to_owned(),
                format!("{} (2)", "ż".repeat(251)),
            ];
            assert_eq!(noticed(&job, NoticeCode::RoleRenamed), BTreeSet::from(renamed));
            let roles = list_roles(db).await.unwrap();
            assert_eq!(roles.len(), 7);
            assert!(found(&roles, "Editors").permissions.is_empty(), "the existing role is not changed");
            let second = found(&roles, "Editors (4)");
            assert_eq!((second.permissions.len(), second.user_count), (1, 1));
        })
        .await;
    }

    #[tokio::test]
    async fn accounts_keep_their_kind_and_password_and_change_no_other() {
        run_with_test_db(async |db| {
            add_user(db, "Anna@Example.com", "user").await;
            let mut source = source(Vec::new(), Vec::new());
            source.roles = vec![role(1, "Super", &["administer all"], &[]), role(2, "Editors", &[], &[])];
            source.api_keys = 3;
            source.users = vec![
                user(" admin@example.com ", &[2, 1]),
                user("editor@example.com", &[2]),
                user("nobody@example.com", &[]),
                user("anna@example.com", &[1]),
                User {
                    password_hash: "$argon2id$v=19$m=65536".into(),
                    two_factor: Some(format!("otpauth://totp/a?secret={SECRET}&digits=8")),
                    ..user("broken@example.com", &[1])
                },
                user(" ", &[1]),
            ];
            let (job, _) = import(db, source).await;

            type Row = (String, String, String, String, bool, i64);
            let accounts: Vec<Row> = sqlx::query_as(
                "SELECT username, display_name, role, password_hash, is_active, \
                 (SELECT COUNT(*) FROM user_roles WHERE user_id = users.id) FROM users WHERE username <> 'owner' ORDER BY LOWER(username)",
            )
            .fetch_all(&db.pool)
            .await
            .unwrap();
            let expected = [
                ("admin@example.com", "Name of  admin@example.com", "admin", PHP_HASH, true, 0),
                ("Anna@Example.com", "", "user", "x", true, 0),
                ("broken@example.com", "Name of broken@example.com", "admin", "!", false, 0),
                ("editor@example.com", "Name of editor@example.com", "user", PHP_HASH, true, 1),
                ("nobody@example.com", "Name of nobody@example.com", "user", PHP_HASH, true, 0),
            ];
            let expected = expected.map(|(username, name, kind, hash, is_active, roles)| {
                (
                    username.to_owned(),
                    name.to_owned(),
                    kind.to_owned(),
                    hash.to_owned(),
                    is_active,
                    roles,
                )
            });
            assert_eq!(accounts, expected);

            let only = |name: &str| BTreeSet::from([name.to_owned()]);
            assert_eq!(noticed(&job, NoticeCode::AccountExists), only("anna@example.com"));
            assert_eq!(noticed(&job, NoticeCode::AccountPassword), only("broken@example.com"));
            assert_eq!(noticed(&job, NoticeCode::TwoFactorDropped), only("broken@example.com"));
            let secrets: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM user_two_factor")
                .fetch_one(&db.pool)
                .await
                .unwrap();
            assert_eq!(secrets, 0);
            assert_eq!(job.monitor.counts().accounts, 4);
            let codes: Vec<NoticeCode> = job.monitor.notices().iter().map(|notice| notice.code).collect();
            assert!(codes.contains(&NoticeCode::ApiKeys) && !codes.contains(&NoticeCode::Passkeys));
        })
        .await;
    }

    #[tokio::test]
    async fn names_repeated_within_a_backup_do_not_stop_the_import() {
        run_with_test_db(async |db| {
            let mut source = source(Vec::new(), Vec::new());
            source.roles = [(1, "Editors"), (2, "editors"), (3, "Editors "), (4, "EDITORS"), (5, "Editors")]
                .map(|(id, name)| role(id, name, &[], &[]))
                .into();
            source.users = [(1, "ana@example.com"), (2, "Ana@Example.com"), (3, "ana@example.com ")]
                .map(|(role, email)| user(email, &[role]))
                .into();
            let (job, _) = import(db, source).await;

            let roles: BTreeSet<String> = list_roles(db).await.unwrap().into_iter().map(|role| role.name).collect();
            let expected = ["Editors", "editors", "EDITORS", "Editors (2)", "Editors (3)"];
            assert_eq!(roles, BTreeSet::from(expected.map(str::to_owned)));
            let accounts: Vec<(String, String)> = sqlx::query_as(
                "SELECT u.username, r.name FROM users u JOIN user_roles ur ON ur.user_id = u.id JOIN roles r ON r.id = ur.role_id",
            )
            .fetch_all(&db.pool)
            .await
            .unwrap();
            assert_eq!(accounts, [("ana@example.com".to_owned(), "Editors".to_owned())]);
            let left_out = ["Ana@Example.com", "ana@example.com"].map(str::to_owned);
            assert_eq!(noticed(&job, NoticeCode::AccountExists), BTreeSet::from(left_out));
        })
        .await;
    }

    #[tokio::test]
    async fn the_app_for_codes_still_works() {
        run_with_test_db(async |db| {
            let mut source = source(Vec::new(), Vec::new());
            source.users = vec![User {
                two_factor: Some(format!(
                    "otpauth://totp/AzuraCast:Redaktor%40Example.com?secret={SECRET}&issuer=AzuraCast"
                )),
                ..user("Redaktor@Example.com", &[])
            }];
            import(db, source).await;

            let music = tempfile::tempdir().unwrap();
            let state = state(db, &music.path().to_string_lossy());
            let server = TestServer::new(router_for_state(state).layer(Extension(Arc::new(LoginThrottle::default()))));
            let first = server
                .post("/api/auth/login")
                .json(&json!({"username": "Redaktor@Example.com", "password": "Redaktor-Haslo-9"}))
                .await
                .json::<Value>();
            assert_eq!(first["two_factor_required"], true, "{first}");
            // Only this step knows the password.
            let hash: String = sqlx::query_scalar("SELECT password_hash FROM users WHERE username <> 'owner'")
                .fetch_one(&db.pool)
                .await
                .unwrap();
            assert!(hash.starts_with("$2b$"), "{hash}");

            let second_step = async |code: String| {
                let answer = server
                    .post("/api/auth/login/two-factor")
                    .json(&json!({"challenge": first["challenge"], "code": code}))
                    .await;
                (answer.status_code().as_u16(), answer.json::<Value>())
            };
            let (status, _) = second_step("k7qm-2xvp-9rht-c4da".into()).await;
            assert_eq!(status, 401, "there are no recovery codes");
            let code = Secret::parse(SECRET).unwrap().code(Utc::now().timestamp() / 30);
            let (status, session) = second_step(format!("{code:06}")).await;
            assert_eq!(status, 200, "{session}");

            let two_factor = server
                .get("/api/account/two-factor")
                .add_header("Authorization", format!("Bearer {}", session["access_token"].as_str().unwrap()))
                .await
                .json::<Value>();
            assert_eq!(two_factor, json!({"enabled": true, "recovery_codes_left": 0}));
        })
        .await;
    }
}
