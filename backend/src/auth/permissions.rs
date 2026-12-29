//! What an account may do: permission names, the access they add up to, and
//! the requirement of every route.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::Hash;
use std::sync::Arc;

use axum::extract::{MatchedPath, RawPathParams, State};
use axum::http::{Method, Request};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use uuid::Uuid;

use crate::api::AppState;
use crate::auth::middleware::{AuthUser, TokenGrant};
use crate::auth::models::Role;
use crate::auth::scopes::{required_scope, Scope};
use crate::errors::{AppError, DbResult};
use crate::playlists::access::{find_playlist, RequestedPlaylist};

macro_rules! permissions {
    ($(#[$meta:meta])* $name:ident { $($variant:ident = $text:literal,)+ }) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
        pub enum $name {
            $(#[serde(rename = $text)] $variant,)+
        }

        impl $name {
            pub const ALL: &'static [Self] = &[$(Self::$variant,)+];

            pub fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $text,)+
                }
            }

            pub fn parse(value: &str) -> Option<Self> {
                match value {
                    $($text => Some(Self::$variant),)+
                    _ => None,
                }
            }
        }
    };
}

permissions! {
    /// Permissions that are not tied to a station or a playlist.
    GlobalPermission {
        LibraryView = "library.view",
        LibraryEdit = "library.edit",
        LibraryDelete = "library.delete",
        PlaylistsCreate = "playlists.create",
        StationsCreate = "stations.create",
        SystemSettings = "system.settings",
    }
}

permissions! {
    /// Permissions granted per station, or for every station at once. Any of
    /// them includes `station.view`.
    StationPermission {
        View = "station.view",
        Broadcast = "station.broadcast",
        Queue = "station.queue",
        Programming = "station.programming",
        Settings = "station.settings",
        Mounts = "station.mounts",
        Streamers = "station.streamers",
        Recordings = "station.recordings",
        Reports = "station.reports",
        Webhooks = "station.webhooks",
        Delete = "station.delete",
    }
}

permissions! {
    /// Permissions granted per playlist, or for every playlist at once. Any of
    /// them includes `playlist.view`.
    PlaylistPermission {
        View = "playlist.view",
        Songs = "playlist.songs",
        Edit = "playlist.edit",
        Delete = "playlist.delete",
    }
}

/// A permission on single stations or playlists.
pub trait ObjectPermission: Copy + Eq + Hash + 'static {
    const EACH: &'static [Self];
    /// Every other permission includes it.
    const VIEW: Self;

    fn named(name: &str) -> Option<Self>;
}

impl ObjectPermission for StationPermission {
    const EACH: &'static [Self] = Self::ALL;
    const VIEW: Self = Self::View;

    fn named(name: &str) -> Option<Self> {
        Self::parse(name)
    }
}

impl ObjectPermission for PlaylistPermission {
    const EACH: &'static [Self] = Self::ALL;
    const VIEW: Self = Self::View;

    fn named(name: &str) -> Option<Self> {
        Self::parse(name)
    }
}

fn includes<P: ObjectPermission>(granted: &HashSet<P>, permission: P) -> bool {
    if permission == P::VIEW {
        !granted.is_empty()
    } else {
        granted.contains(&permission)
    }
}

/// What an account may do with the stations, or with the playlists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Grants<P: ObjectPermission> {
    pub every: HashSet<P>,
    pub single: HashMap<Uuid, HashSet<P>>,
    /// Created by the account, which has every permission on them.
    pub owned: HashSet<Uuid>,
}

impl<P: ObjectPermission> Default for Grants<P> {
    fn default() -> Self {
        Self {
            every: HashSet::new(),
            single: HashMap::new(),
            owned: HashSet::new(),
        }
    }
}

impl<P: ObjectPermission> Grants<P> {
    fn allows(&self, id: Uuid, permission: P) -> bool {
        self.owned.contains(&id) || includes(&self.every, permission) || self.single.get(&id).is_some_and(|set| includes(set, permission))
    }

    fn allows_somewhere(&self, permission: P) -> bool {
        !self.owned.is_empty() || includes(&self.every, permission) || self.single.values().any(|set| includes(set, permission))
    }

    fn add_single(&mut self, id: Uuid, names: &[String]) {
        self.single.entry(id).or_default().extend(known::<P>(names));
    }

    /// On all of them, and by id. Viewing is spelled out where another
    /// permission implies it.
    fn summary(&self) -> (Vec<P>, BTreeMap<Uuid, Vec<P>>) {
        let list = |granted: &HashSet<P>| P::EACH.iter().copied().filter(|p| includes(granted, *p)).collect::<Vec<_>>();
        let mut single: BTreeMap<_, _> = self
            .single
            .iter()
            .filter(|(_, set)| !set.is_empty())
            .map(|(id, set)| (*id, list(set)))
            .collect();
        single.extend(self.owned.iter().map(|id| (*id, P::EACH.to_vec())));
        (list(&self.every), single)
    }
}

/// Unknown names (a permission removed in a later version) grant nothing.
fn known<P: ObjectPermission>(names: &[String]) -> impl Iterator<Item = P> + use<'_, P> {
    names.iter().filter_map(|name| P::named(name))
}

/// [`Access`] as part of the signed-in account.
#[derive(Debug, Serialize)]
pub struct PermissionSummary {
    pub all: bool,
    pub global: Vec<GlobalPermission>,
    pub every_station: Vec<StationPermission>,
    pub stations: BTreeMap<Uuid, Vec<StationPermission>>,
    pub every_playlist: Vec<PlaylistPermission>,
    pub playlists: BTreeMap<Uuid, Vec<PlaylistPermission>>,
}

/// The sum of an account's roles, loaded once per request and available to
/// handlers as `Extension<Arc<Access>>`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Access {
    /// Everything is allowed: administrators, and demo accounts, which their
    /// own allowlist and sandbox restrict (`demo.rs`).
    pub unrestricted: bool,
    pub global: HashSet<GlobalPermission>,
    pub stations: Grants<StationPermission>,
    /// Those the account created are its own only while it may create any.
    pub playlists: Grants<PlaylistPermission>,
}

impl Access {
    pub fn unrestricted() -> Self {
        Self {
            unrestricted: true,
            ..Self::default()
        }
    }

    pub fn allows(&self, permission: GlobalPermission) -> bool {
        self.unrestricted || self.global.contains(&permission)
    }

    pub fn allows_station(&self, station: Uuid, permission: StationPermission) -> bool {
        self.unrestricted || self.stations.allows(station, permission)
    }

    pub fn allows_playlist(&self, playlist: Uuid, permission: PlaylistPermission) -> bool {
        self.unrestricted || self.playlists.allows(playlist, permission)
    }

    pub fn require_station(&self, station: Uuid, permission: StationPermission) -> Result<(), AppError> {
        if self.allows_station(station, permission) {
            Ok(())
        } else if self.sees(station) {
            Err(forbidden())
        } else {
            // Not even its existence is revealed.
            Err(AppError::not_found("Station not found".into()))
        }
    }

    /// Whether the account may know that the station exists.
    pub fn sees(&self, station: Uuid) -> bool {
        self.allows_station(station, StationPermission::View)
    }

    /// Whether the account may know that the playlist exists.
    pub fn sees_playlist(&self, playlist: Uuid) -> bool {
        self.allows_playlist(playlist, PlaylistPermission::View)
    }

    /// The form the panel gets.
    pub fn summary(&self) -> PermissionSummary {
        let (every_station, stations) = self.stations.summary();
        let (every_playlist, playlists) = self.playlists.summary();
        PermissionSummary {
            all: self.unrestricted,
            global: GlobalPermission::ALL
                .iter()
                .copied()
                .filter(|permission| self.global.contains(permission))
                .collect(),
            every_station,
            stations,
            every_playlist,
            playlists,
        }
    }

    /// Whether the account meets the requirement, on any station or playlist if
    /// it is about one.
    pub fn meets_somewhere(&self, requirement: Requirement) -> bool {
        match requirement {
            Requirement::SignedIn => true,
            Requirement::Admin => self.unrestricted,
            Requirement::Global(permission) => self.allows(permission),
            Requirement::Station(permission) => self.unrestricted || self.stations.allows_somewhere(permission),
            Requirement::Playlist(permission) => self.unrestricted || self.playlists.allows_somewhere(permission),
        }
    }

    /// What is left of the account's access with one of its API tokens.
    fn narrow(self, grant: &TokenGrant) -> Self {
        if grant.scopes.is_none() && grant.station_ids.is_none() {
            return self;
        }
        // Scopes are checked by route, which does not see that an upload may
        // also assign its songs to stations.
        let assigns = grant.allows(Scope::ProgrammingWrite);
        let usable = |granted: &dyn Fn(StationPermission) -> bool| -> HashSet<StationPermission> {
            let permissions = StationPermission::ALL.iter().copied();
            permissions
                .filter(|permission| granted(*permission) && (assigns || *permission != StationPermission::Programming))
                .collect()
        };
        // The server and its webhooks reach every station.
        let beyond =
            |permission: GlobalPermission| matches!(permission, GlobalPermission::SystemSettings | GlobalPermission::StationsCreate);
        let global = GlobalPermission::ALL
            .iter()
            .copied()
            .filter(|permission| self.allows(*permission) && (grant.station_ids.is_none() || !beyond(*permission)))
            .collect();
        let on_station = |id: &Uuid| (*id, usable(&|permission| self.allows_station(*id, permission)));
        let (every, single) = match &grant.station_ids {
            Some(ids) => (HashSet::new(), ids.iter().map(on_station).collect()),
            None => (
                usable(&|permission| self.unrestricted || includes(&self.stations.every, permission)),
                self.stations.single.keys().chain(&self.stations.owned).map(on_station).collect(),
            ),
        };
        let mut playlists = self.playlists;
        if self.unrestricted {
            playlists.every.extend(PlaylistPermission::ALL);
        }
        Self {
            unrestricted: false,
            global,
            stations: Grants {
                every,
                single,
                owned: HashSet::new(),
            },
            playlists,
        }
    }

    /// What a request may do: the access of the account, within the limits of
    /// the API token it came with.
    pub async fn load(db: &PgPool, user: &AuthUser) -> Result<Self, AppError> {
        let account = Self::of_account(db, user).await?;
        Ok(match &user.token {
            Some(grant) => account.narrow(grant),
            None => account,
        })
    }

    async fn of_account(db: &PgPool, user: &AuthUser) -> Result<Self, AppError> {
        if user.role != Role::User {
            return Ok(Self::unrestricted());
        }
        type Row = (Vec<String>, Vec<String>, Vec<String>, Option<Uuid>, Option<Vec<String>>);
        let rows: Vec<Row> = sqlx::query_as(
            "SELECT r.permissions, r.all_stations_permissions, r.all_playlists_permissions, rs.station_id, rs.permissions \
             FROM user_roles ur JOIN roles r ON r.id = ur.role_id \
             LEFT JOIN role_stations rs ON rs.role_id = r.id \
             WHERE ur.user_id = $1",
        )
        .bind(user.id)
        .fetch_all(db)
        .await
        .db_error("failed to load permissions")?;
        let playlists: Vec<(Uuid, Vec<String>)> = sqlx::query_as(
            "SELECT rp.playlist_id, rp.permissions FROM user_roles ur JOIN role_playlists rp ON rp.role_id = ur.role_id WHERE ur.user_id = $1",
        )
        .bind(user.id)
        .fetch_all(db)
        .await
        .db_error("failed to load permissions on playlists")?;

        let mut access = Self::default();
        for (global, every_station, every_playlist, station, names) in rows {
            access.global.extend(global.iter().filter_map(|name| GlobalPermission::parse(name)));
            access.stations.every.extend(known::<StationPermission>(&every_station));
            access.playlists.every.extend(known::<PlaylistPermission>(&every_playlist));
            if let (Some(station), Some(names)) = (station, names) {
                access.stations.add_single(station, &names);
            }
        }
        for (playlist, names) in playlists {
            access.playlists.add_single(playlist, &names);
        }
        access.stations.owned = Self::owned(db, user, "stations").await?;
        // Playlists had no owner before they had permissions: somebody who may no
        // longer manage any must not get back those made in the past.
        if access.allows(GlobalPermission::PlaylistsCreate) {
            access.playlists.owned = Self::owned(db, user, "playlists").await?;
        }
        Ok(access)
    }

    async fn owned(db: &PgPool, user: &AuthUser, table: &'static str) -> Result<HashSet<Uuid>, AppError> {
        let ids: Vec<Uuid> = sqlx::query_scalar(&format!("SELECT id FROM {table} WHERE created_by = $1"))
            .bind(user.id)
            .fetch_all(db)
            .await
            .db_error("failed to load what the account created")?;
        Ok(ids.into_iter().collect())
    }
}

pub fn forbidden() -> AppError {
    AppError::forbidden("Your account lacks the permission for this".into()).with_code("PERMISSION_DENIED")
}

/// Whether the API token of a request, if any, may use the route.
fn check_scope(user: &AuthUser, method: &Method, route: &str) -> Result<(), AppError> {
    let Some(grant) = user.token.as_ref().filter(|grant| grant.scopes.is_some()) else {
        return Ok(());
    };
    let message = match required_scope(method, route) {
        Some(scope) if grant.allows(scope) => return Ok(()),
        Some(scope) => format!("The API token needs the scope {}", scope.as_str()),
        None => "Only API tokens that are not limited to scopes can do this".into(),
    };
    Err(AppError::forbidden(message).with_code("TOKEN_SCOPE_MISSING"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Requirement {
    /// Any account. The handler narrows the result down where needed.
    SignedIn,
    Admin,
    Global(GlobalPermission),
    /// Checked against the station in the path: `{station_id}`, else `{id}`.
    Station(StationPermission),
    /// Checked against the playlist in the path, `{id}`, which the handler gets
    /// as [`RequestedPlaylist`].
    Playlist(PlaylistPermission),
}

/// The requirement of a protected route, by its pattern in the router. Routes
/// missing here are administrator only.
pub fn requirement(method: &Method, route: &str) -> Requirement {
    use GlobalPermission as G;
    use PlaylistPermission as P;
    use Requirement::{Admin, Global, Playlist, SignedIn, Station};
    use StationPermission as S;

    let read = matches!(*method, Method::GET | Method::HEAD);
    let Some(path) = route.strip_prefix("/api/") else {
        return Admin;
    };
    let parts: Vec<&str> = path.split('/').collect();
    match parts.as_slice() {
        ["auth", ..] | ["account", ..] | ["api-keys", ..] => SignedIn,

        ["uploads", ..] => Global(G::LibraryEdit),
        ["songs", "scan" | "zip"] => Global(G::LibraryEdit),
        ["songs", "batch" | "missing"] | ["songs", "duplicates", "merge"] => Global(G::LibraryDelete),
        // Answers a selection made while reading the library.
        ["songs", "count"] => Global(G::LibraryView),
        // The song stays; its cover is one of the things to edit.
        ["songs", _, "cover"] if *method == Method::DELETE => Global(G::LibraryEdit),
        ["songs", _, "stations"] => SignedIn,
        ["songs", _, "stations", "{station_id}"] => Station(S::Programming),
        ["songs", ..] | ["files", ..] if read => Global(G::LibraryView),
        ["songs", ..] | ["files", ..] if *method == Method::DELETE => Global(G::LibraryDelete),
        ["songs", ..] | ["files", ..] => Global(G::LibraryEdit),

        // The handler checks that the account sees the playlist.
        ["playlists", _, "add-to-queue", "{station_id}"] => Station(S::Queue),
        // Lists only the playlists the account may see.
        ["playlists"] if read => SignedIn,
        ["playlists"] => Global(G::PlaylistsCreate),
        ["playlists", _] | ["playlists", _, "usage" | "songs"] if read => Playlist(P::View),
        ["playlists", _] if *method == Method::DELETE => Playlist(P::Delete),
        ["playlists", _] => Playlist(P::Edit),
        ["playlists", _, "songs", ..] => Playlist(P::Songs),

        // Lists only the stations the account may see.
        ["listeners", "overview"] => SignedIn,
        ["stations"] if read => SignedIn,
        ["stations"] => Global(G::StationsCreate),
        // What there is to choose from, the same for every station.
        ["master-me"] => SignedIn,
        ["stations", _] if read => Station(S::View),
        ["stations", _] if *method == Method::DELETE => Station(S::Delete),
        ["stations", _] => Station(S::Settings),
        ["stations", _, area, rest @ ..] => match (*area, rest) {
            ("songs" | "schedules" | "schedule-events" | "auto-fill", _) if read => Station(S::View),
            ("songs" | "schedules" | "schedule-events" | "auto-fill", _) => Station(S::Programming),
            ("tts", ["blocks", ..]) | ("jingles", ["queue" | "play" | "stop"]) => Station(S::Queue),
            ("jingles" | "clocks" | "rotations" | "holidays", _) if read => Station(S::View),
            ("jingles" | "clocks" | "rotations" | "holidays", _) => Station(S::Programming),
            // What advertisers get to see is a report.
            ("campaigns", ["plays", ..] | [_, "plays", ..]) => Station(S::Reports),
            ("campaigns" | "ad-breaks", _) if read => Station(S::View),
            ("campaigns" | "ad-breaks", _) => Station(S::Programming),
            // Their addresses and keys are secrets.
            ("webhooks", _) => Station(S::Webhooks),
            ("stereo-tool" | "master-me" | "emergency", _) => Station(S::Settings),
            ("tts", _) if read => Station(S::View),
            ("tts", _) => Station(S::Programming),
            ("queue" | "playlist" | "mounts", _) if read => Station(S::View),
            ("queue", _) => Station(S::Queue),
            ("mounts", _) => Station(S::Mounts),
            ("stream", ["status"]) => Station(S::View),
            ("stream", ["skip"]) => Station(S::Queue),
            ("stream", _) => Station(S::Broadcast),
            // Who is on air; the settings and the accounts are not public.
            ("live", ["status"]) => Station(S::View),
            ("live" | "streamers", _) => Station(S::Streamers),
            ("broadcasts" | "program-recording" | "program-recordings", _) => Station(S::Recordings),
            ("listeners", ["live"]) => Station(S::View),
            ("listeners" | "history" | "reports", _) => Station(S::Reports),
            _ => Admin,
        },

        ["admin", "icecast" | "settings" | "web" | "webhooks", ..] => Global(G::SystemSettings),
        _ => Admin,
    }
}

/// Checks the requirement of the matched route. Runs after authentication.
pub async fn enforce(State(state): State<AppState>, params: RawPathParams, mut req: Request<axum::body::Body>, next: Next) -> Response {
    let Some(user) = req.extensions().get::<AuthUser>().cloned() else {
        return AppError::unauthorized("Not signed in".into()).into_response();
    };
    let route = req
        .extensions()
        .get::<MatchedPath>()
        .map(|path| path.as_str().to_owned())
        .unwrap_or_default();
    if let Err(error) = check_scope(&user, req.method(), &route) {
        return error.into_response();
    }
    let access = match Access::load(&state.auth_db, &user).await {
        Ok(access) => Arc::new(access),
        Err(error) => return error.into_response(),
    };
    let verdict = match requirement(req.method(), &route) {
        Requirement::SignedIn => Ok(()),
        Requirement::Admin if user.role == Role::Admin && access.unrestricted => Ok(()),
        Requirement::Admin => Err(AppError::forbidden("Admin access required".into())),
        Requirement::Global(permission) if access.allows(permission) => Ok(()),
        Requirement::Global(_) => Err(forbidden()),
        Requirement::Station(_) if access.unrestricted => Ok(()),
        Requirement::Station(permission) => {
            let station = params
                .iter()
                .find(|(name, _)| *name == "station_id")
                .or_else(|| params.iter().find(|(name, _)| *name == "id"))
                .map(|(_, value)| value.to_owned());
            match station {
                Some(station) => match crate::stations::handlers::resolve_station_id(&state.db, &station).await {
                    Ok(id) => access.require_station(id, permission),
                    Err(error) => Err(error),
                },
                None => Err(forbidden()),
            }
        }
        Requirement::Playlist(permission) => match params.iter().find(|(name, _)| *name == "id") {
            Some((_, playlist)) => find_playlist(&state.db, &access, playlist, permission).await.map(|id| {
                req.extensions_mut().insert(RequestedPlaylist(id));
            }),
            None => Err(forbidden()),
        },
    };
    if let Err(error) = verdict {
        return error.into_response();
    }
    req.extensions_mut().insert(access);
    next.run(req).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn on_stations<const N: usize>(single: [(Uuid, HashSet<StationPermission>); N], owned: &[Uuid]) -> Grants<StationPermission> {
        Grants {
            single: HashMap::from(single),
            owned: owned.iter().copied().collect(),
            ..Grants::default()
        }
    }

    fn station_route(method: Method, rest: &str) -> Requirement {
        requirement(&method, &format!("/api/stations/{{id}}{rest}"))
    }

    #[test]
    fn unlisted_routes_are_for_administrators() {
        for route in [
            "/api/users",
            "/api/roles",
            "/api/admin/tts/templates",
            "/api/something-new",
            "/elsewhere",
        ] {
            assert_eq!(requirement(&Method::GET, route), Requirement::Admin, "{route}");
        }
        assert_eq!(station_route(Method::GET, "/something-new"), Requirement::Admin);
    }

    /// Everything else in the API documentation must be listed in
    /// [`requirement`]; a forgotten route would be closed to all but admins.
    const ADMIN_ONLY: &[&str] = &[
        "/users",
        "/roles",
        "/admin/artist-names",
        "/admin/azuracast",
        "/admin/tts/",
        "/admin/backups",
        "/admin/logs",
        "/admin/audit",
        "/admin/stereo-tool",
    ];

    #[test]
    fn every_documented_route_has_a_requirement() {
        let docs = crate::api::openapi::document();
        let mut protected = 0;
        for (path, operations) in docs["paths"].as_object().unwrap() {
            for (method, operation) in operations.as_object().unwrap() {
                if method == "parameters" {
                    continue;
                }
                let method: Method = method.to_uppercase().parse().unwrap();
                let security = operation.get("security").unwrap_or(&docs["security"]);
                if security.as_array().is_some_and(Vec::is_empty) {
                    continue;
                }
                protected += 1;
                let admin_only = ADMIN_ONLY.iter().any(|prefix| path.starts_with(prefix));
                let required = requirement(&method, &format!("/api{path}"));
                assert_eq!(required == Requirement::Admin, admin_only, "{method} {path} requires {required:?}");
            }
        }
        assert!(protected > 30, "only {protected} protected routes found");
    }

    #[test]
    fn the_summary_spells_out_what_is_implied() {
        use StationPermission as S;
        let (granted, owned) = (Uuid::from_u128(1), Uuid::from_u128(2));
        let summary = Access {
            global: HashSet::from([GlobalPermission::LibraryView]),
            stations: on_stations(
                [
                    (granted, HashSet::from([S::Queue])),
                    (owned, HashSet::from([S::Reports])),
                    (Uuid::from_u128(3), HashSet::new()),
                ],
                &[owned],
            ),
            playlists: Grants {
                every: HashSet::from([PlaylistPermission::Songs]),
                ..Grants::default()
            },
            ..Access::default()
        }
        .summary();
        assert!(!summary.all);
        assert_eq!(summary.global, [GlobalPermission::LibraryView]);
        assert!(summary.every_station.is_empty());
        assert_eq!(
            summary.stations,
            BTreeMap::from([(granted, vec![S::View, S::Queue]), (owned, S::ALL.to_vec())])
        );
        assert_eq!(summary.every_playlist, [PlaylistPermission::View, PlaylistPermission::Songs]);
        assert!(summary.playlists.is_empty());
    }

    #[test]
    fn a_playlist_is_opened_step_by_step() {
        use PlaylistPermission as P;
        let route = |method: Method, rest: &str| requirement(&method, &format!("/api/playlists/{{id}}{rest}"));
        for rest in ["", "/songs", "/usage"] {
            assert_eq!(route(Method::GET, rest), Requirement::Playlist(P::View), "{rest}");
        }
        assert_eq!(route(Method::PUT, ""), Requirement::Playlist(P::Edit));
        assert_eq!(route(Method::DELETE, ""), Requirement::Playlist(P::Delete));
        for (method, rest) in [
            (Method::POST, "/songs"),
            (Method::PUT, "/songs/reorder"),
            (Method::PUT, "/songs/sort"),
            (Method::DELETE, "/songs/batch"),
            (Method::DELETE, "/songs/{song_id}"),
        ] {
            assert_eq!(route(method, rest), Requirement::Playlist(P::Songs), "{rest}");
        }
        assert_eq!(route(Method::GET, "/something-new"), Requirement::Admin);
        assert_eq!(
            requirement(&Method::POST, "/api/playlists"),
            Requirement::Global(GlobalPermission::PlaylistsCreate)
        );
    }

    #[test]
    fn reading_and_changing_a_station_differ() {
        use StationPermission as S;
        assert_eq!(station_route(Method::GET, "/queue"), Requirement::Station(S::View));
        assert_eq!(station_route(Method::PUT, "/queue/reorder"), Requirement::Station(S::Queue));
        assert_eq!(station_route(Method::POST, "/stream/stop"), Requirement::Station(S::Broadcast));
        assert_eq!(station_route(Method::GET, "/streamers"), Requirement::Station(S::Streamers));
        assert_eq!(station_route(Method::DELETE, ""), Requirement::Station(S::Delete));
    }

    #[test]
    fn any_station_permission_includes_viewing_it() {
        let (mine, other) = (Uuid::new_v4(), Uuid::new_v4());
        let access = Access {
            stations: on_stations([(mine, HashSet::from([StationPermission::Queue]))], &[]),
            ..Access::default()
        };
        assert!(access.allows_station(mine, StationPermission::View));
        assert!(access.allows_station(mine, StationPermission::Queue));
        assert!(!access.allows_station(mine, StationPermission::Broadcast));
        assert!(!access.allows_station(other, StationPermission::View));
        // A stranger's station looks missing, a visible one is refused.
        assert_eq!(
            access.require_station(other, StationPermission::Queue).unwrap_err().code(),
            "NOT_FOUND"
        );
        assert_eq!(
            access.require_station(mine, StationPermission::Broadcast).unwrap_err().code(),
            "PERMISSION_DENIED"
        );
    }

    fn grant(scopes: Option<&[Scope]>, station_ids: Option<&[Uuid]>) -> TokenGrant {
        TokenGrant {
            id: Uuid::nil(),
            name: String::new(),
            scopes: scopes.map(<[_]>::to_vec),
            station_ids: station_ids.map(<[_]>::to_vec),
        }
    }

    #[test]
    fn a_token_never_has_more_than_its_account() {
        use StationPermission as S;
        let (viewed, owned, other) = (Uuid::from_u128(1), Uuid::from_u128(2), Uuid::from_u128(3));
        let account = Access {
            stations: on_stations([(viewed, HashSet::from([S::Queue]))], &[owned]),
            ..Access::default()
        };
        // Naming a station does not open it.
        let token = account.clone().narrow(&grant(None, Some(&[viewed, other])));
        assert!(token.allows_station(viewed, S::Queue) && !token.allows_station(viewed, S::Broadcast));
        assert!(!token.sees(other));
        assert!(!token.sees(owned), "the token is not for this station");

        let token = account.narrow(&grant(Some(&[Scope::LibraryWrite]), None));
        assert!(token.allows_station(owned, S::Settings) && token.sees(viewed));
        assert!(
            !token.allows_station(owned, S::Programming),
            "uploads must not assign songs to stations"
        );
        assert!(!token.allows(GlobalPermission::LibraryEdit));
    }

    #[test]
    fn a_limited_token_of_an_administrator_is_not_an_administrator() {
        let station = Uuid::from_u128(1);
        let everything = Access::unrestricted().narrow(&grant(None, None));
        assert!(everything.unrestricted);
        let one_station = Access::unrestricted().narrow(&grant(None, Some(&[station])));
        assert!(!one_station.unrestricted && one_station.allows_station(station, StationPermission::Delete));
        assert!(!one_station.sees(Uuid::from_u128(2)));
        let scoped = Access::unrestricted().narrow(&grant(Some(&[Scope::ProgrammingWrite]), None));
        assert!(!scoped.unrestricted && scoped.allows_station(station, StationPermission::Programming));
        for token in [one_station, scoped] {
            assert!(token.allows_playlist(Uuid::from_u128(3), PlaylistPermission::Delete));
        }
    }

    #[test]
    fn a_token_reaches_the_playlists_of_its_account() {
        use PlaylistPermission as P;
        let [granted, owned, other] = [1, 2, 3].map(Uuid::from_u128);
        let account = Access {
            playlists: Grants {
                every: HashSet::new(),
                single: HashMap::from([(granted, HashSet::from([P::Songs]))]),
                owned: HashSet::from([owned]),
            },
            ..Access::default()
        };
        let token = account.narrow(&grant(Some(&[Scope::PlaylistsWrite]), Some(&[Uuid::from_u128(9)])));
        assert!(token.allows_playlist(granted, P::Songs) && token.sees_playlist(granted));
        assert!(!token.allows_playlist(granted, P::Edit));
        assert!(token.allows_playlist(owned, P::Delete));
        assert!(!token.sees_playlist(other));
    }

    #[test]
    fn an_empty_grant_does_not_reveal_the_station() {
        let station = Uuid::new_v4();
        let access = Access {
            stations: on_stations([(station, HashSet::new())], &[]),
            ..Access::default()
        };
        assert!(!access.allows_station(station, StationPermission::View));
    }

    #[test]
    fn owners_keep_every_permission() {
        let station = Uuid::new_v4();
        let access = Access {
            stations: on_stations([], &[station]),
            ..Access::default()
        };
        for permission in StationPermission::ALL {
            assert!(access.allows_station(station, *permission));
        }
    }
}
