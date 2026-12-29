//! What an API token may be limited to. An account can have many tokens, each
//! with its own scopes. They are finer than the permissions of accounts:
//! reading and changing are separate. A token never gets more than its account.

use axum::http::Method;
use serde::{Deserialize, Serialize};

macro_rules! scopes {
    ($($variant:ident = $text:literal,)+) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
        pub enum Scope {
            $(#[serde(rename = $text)] $variant,)+
        }

        impl Scope {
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

scopes! {
    MetadataRead = "metadata:read",
    PlaybackWrite = "playback:write",
    QueueRead = "queue:read",
    QueueWrite = "queue:write",
    StationsRead = "stations:read",
    StationsWrite = "stations:write",
    ProgrammingRead = "programming:read",
    ProgrammingWrite = "programming:write",
    LibraryRead = "library:read",
    LibraryWrite = "library:write",
    LibraryDelete = "library:delete",
    PlaylistsRead = "playlists:read",
    PlaylistsWrite = "playlists:write",
    MountsRead = "mounts:read",
    MountsWrite = "mounts:write",
    LiveRead = "live:read",
    LiveWrite = "live:write",
    RecordingsRead = "recordings:read",
    RecordingsWrite = "recordings:write",
    ReportsRead = "reports:read",
    WebhooksRead = "webhooks:read",
    WebhooksWrite = "webhooks:write",
    SystemRead = "system:read",
    SystemWrite = "system:write",
}

impl Scope {
    /// Whether a token with this scope may do what `needed` stands for. Changing
    /// includes reading the same area, and every scope includes the metadata of
    /// stations, without which nothing can be addressed.
    pub fn includes(self, needed: Self) -> bool {
        if self == needed || needed == Self::MetadataRead {
            return true;
        }
        let split = |scope: Self| scope.as_str().split_once(':').unwrap_or_default();
        let ((area, _), (needed_area, needed_action)) = (split(self), split(needed));
        area == needed_area && needed_action == "read"
    }
}

/// The scope a protected route needs, by its pattern in the router. `None`:
/// tokens limited to scopes cannot use it.
pub fn required_scope(method: &Method, route: &str) -> Option<Scope> {
    use Scope as S;

    let read = matches!(*method, Method::GET | Method::HEAD);
    let either = |reading, writing| Some(if read { reading } else { writing });
    let parts: Vec<&str> = route.strip_prefix("/api/")?.split('/').collect();
    match parts.as_slice() {
        ["stations"] | ["stations", _] => either(S::MetadataRead, S::StationsWrite),
        ["stations", _, area, rest @ ..] => match (*area, rest) {
            ("stream" | "live", ["status"]) => Some(S::MetadataRead),
            ("stream", _) => Some(S::PlaybackWrite),
            ("queue" | "playlist", _) => either(S::QueueRead, S::QueueWrite),
            ("tts", ["blocks", ..]) | ("jingles", ["queue" | "play" | "stop"]) => Some(S::QueueWrite),
            ("campaigns", ["plays", ..] | [_, "plays", ..]) => Some(S::ReportsRead),
            ("campaigns" | "ad-breaks", _) => either(S::ProgrammingRead, S::ProgrammingWrite),
            ("songs" | "schedules" | "schedule-events" | "auto-fill" | "clocks" | "rotations" | "holidays" | "jingles" | "tts", _) => {
                either(S::ProgrammingRead, S::ProgrammingWrite)
            }
            ("mounts", _) => either(S::MountsRead, S::MountsWrite),
            ("live" | "streamers", _) => either(S::LiveRead, S::LiveWrite),
            ("broadcasts" | "program-recording" | "program-recordings", _) => either(S::RecordingsRead, S::RecordingsWrite),
            ("listeners" | "history" | "reports", _) => Some(S::ReportsRead),
            ("webhooks", _) => either(S::WebhooksRead, S::WebhooksWrite),
            ("stereo-tool" | "master-me" | "emergency", _) => either(S::StationsRead, S::StationsWrite),
            _ => None,
        },
        ["master-me"] => Some(S::StationsRead),
        ["listeners", "overview"] => Some(S::ReportsRead),

        ["songs", _, "stations", ..] => Some(S::ProgrammingWrite),
        // Answers a selection made while reading the library.
        ["songs", "count"] => Some(S::LibraryRead),
        ["songs", _, "cover"] if *method == Method::DELETE => Some(S::LibraryWrite),
        ["songs", "duplicates", "merge"] => Some(S::LibraryDelete),
        ["songs" | "files", ..] if *method == Method::DELETE => Some(S::LibraryDelete),
        ["songs" | "files" | "uploads", ..] => either(S::LibraryRead, S::LibraryWrite),
        ["playlists", _, "add-to-queue", _] => Some(S::QueueWrite),
        ["playlists", ..] => either(S::PlaylistsRead, S::PlaylistsWrite),

        // Contains the passwords of Icecast.
        ["admin", "icecast", ..] => Some(S::SystemWrite),
        ["admin", "settings" | "web" | "webhooks", ..] => either(S::SystemRead, S::SystemWrite),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_metadata_token_reads_stations_and_changes_nothing() {
        let allowed = |method: Method, route| required_scope(&method, route).is_some_and(|needed| Scope::MetadataRead.includes(needed));
        assert!(allowed(Method::GET, "/api/stations"));
        assert!(allowed(Method::GET, "/api/stations/{id}/stream/status"));
        assert!(!allowed(Method::PUT, "/api/stations/{id}"));
        assert!(!allowed(Method::GET, "/api/stations/{id}/queue"));
        assert!(!allowed(Method::GET, "/api/songs"));
        assert!(!allowed(Method::POST, "/api/stations/{id}/stream/skip"));
    }

    #[test]
    fn changing_includes_reading_the_same_area_only() {
        assert!(Scope::QueueWrite.includes(Scope::QueueRead));
        assert!(!Scope::QueueRead.includes(Scope::QueueWrite));
        assert!(!Scope::QueueWrite.includes(Scope::ProgrammingRead));
        assert!(Scope::LibraryDelete.includes(Scope::LibraryRead));
        assert!(!Scope::LibraryWrite.includes(Scope::LibraryDelete));
        assert!(Scope::PlaybackWrite.includes(Scope::MetadataRead));
    }

    #[test]
    fn unknown_and_administrative_routes_need_an_unlimited_token() {
        for route in [
            "/api/users",
            "/api/admin/backups",
            "/api/admin/logs",
            "/api/api-keys",
            "/api/something-new",
        ] {
            assert_eq!(required_scope(&Method::GET, route), None, "{route}");
        }
    }
}
