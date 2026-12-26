use std::{env, path::PathBuf};

use crate::util::normalize_lexically;

#[derive(Clone)]
pub struct Config {
    pub database_url: String,
    pub jwt_secret: String,
    pub jwt_access_expiry: i64,
    pub jwt_refresh_expiry: i64,
    pub server_host: String,
    pub server_port: u16,
    pub lastfm_api_key: Option<String>,
    /// Directory holding the music library. API uploads and files dropped
    /// in manually (e.g. over FTP) live here under their original names;
    /// the lazy scanner imports them into the database.
    pub music_dir: String,
    /// Synthesized speech and the Python environment behind it. Kept outside
    /// `music_dir` so the library scanner never imports clips.
    pub tts_dir: String,
    pub icecast_public_url: String,
    /// Recordings of live broadcasts. Outside `music_dir`, like `tts_dir`.
    pub recordings_dir: String,
    /// Port DJ software connects to.
    pub live_port: u16,
    /// Port of the HTTPS listener, used once HTTPS is turned on in the panel.
    pub https_port: u16,
    /// Jingles of all stations. Outside `music_dir`, like `tts_dir`.
    pub jingles_dir: String,
    /// The Stereo Tool program and the presets of the stations.
    pub stereo_tool_dir: String,
    pub backup_dir: String,
    pub log_dir: String,
}

impl Config {
    pub fn from_env() -> Self {
        Self::from_vars(|name| env::var(name))
    }

    /// Every directory beside `music_dir`, every port chosen by the system.
    #[cfg(any(test, feature = "test-support"))]
    pub fn for_tests(music_dir: impl Into<String>) -> Self {
        let music_dir = music_dir.into();
        let beside = |suffix: &str| format!("{music_dir}.{suffix}");
        Self {
            database_url: String::new(),
            jwt_secret: "test-secret-thirtytwo-chars-minimum!!".into(),
            jwt_access_expiry: 3600,
            jwt_refresh_expiry: 86400,
            server_host: "127.0.0.1".into(),
            server_port: 0,
            lastfm_api_key: None,
            tts_dir: beside("tts"),
            recordings_dir: beside("recordings"),
            jingles_dir: beside("jingles"),
            stereo_tool_dir: beside("stereotool"),
            backup_dir: beside("backups"),
            log_dir: beside("logs"),
            live_port: 0,
            https_port: 0,
            icecast_public_url: String::new(),
            music_dir,
        }
    }

    fn from_vars(var: impl Fn(&str) -> Result<String, env::VarError>) -> Self {
        let jwt_secret = var("JWT_SECRET").expect("JWT_SECRET must be set");
        assert!(
            jwt_secret.len() >= 32 && jwt_secret != "change-me-to-a-random-secret",
            "JWT_SECRET must be a random secret of at least 32 bytes (got {}). \
             If .env is correct, check for an exported JWT_SECRET overriding it.",
            jwt_secret.len()
        );
        let music_dir = absolute_dir(var("MUSIC_DIR").unwrap_or_else(|_| "./music".to_string()));
        // Everything but the library lives beside `music_dir` unless told otherwise.
        let beside_music =
            |name: &str, suffix: &str| var(name).map_or_else(|_| format!("{}.{suffix}", music_dir.trim_end_matches('/')), absolute_dir);
        let port = |name: &str, default: u16| {
            var(name).map_or(default, |value| value.parse().unwrap_or_else(|_| panic!("{name} must be a number")))
        };
        Self {
            database_url: var("DATABASE_URL").expect("DATABASE_URL must be set"),
            jwt_secret,
            jwt_access_expiry: var("JWT_ACCESS_EXPIRY")
                .unwrap_or_else(|_| "900".to_string())
                .parse()
                .expect("JWT_ACCESS_EXPIRY must be a number"),
            jwt_refresh_expiry: var("JWT_REFRESH_EXPIRY")
                .unwrap_or_else(|_| "604800".to_string())
                .parse()
                .expect("JWT_REFRESH_EXPIRY must be a number"),
            server_host: var("SERVER_HOST").unwrap_or_else(|_| "0.0.0.0".to_string()),
            server_port: port("SERVER_PORT", 3001),
            lastfm_api_key: var("LASTFM_API_KEY").ok(),
            tts_dir: beside_music("TTS_DIR", "tts"),
            recordings_dir: beside_music("RECORDINGS_DIR", "recordings"),
            jingles_dir: beside_music("JINGLES_DIR", "jingles"),
            stereo_tool_dir: beside_music("STEREO_TOOL_DIR", "stereotool"),
            backup_dir: beside_music("BACKUP_DIR", "backups"),
            log_dir: beside_music("LOG_DIR", "logs"),
            live_port: port("LIVE_PORT", 8005),
            https_port: port("HTTPS_PORT", 3443),
            music_dir,
            icecast_public_url: var("ICECAST_PUBLIC_URL").unwrap_or_default(),
        }
    }
}

fn absolute_dir(path: String) -> String {
    let path = PathBuf::from(path);
    let absolute = if path.is_absolute() {
        normalize_lexically(&path)
    } else {
        let joined = env::current_dir().expect("failed to resolve the current directory").join(path);
        normalize_lexically(&joined)
    };
    absolute.to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    fn config(values: &[(&str, &str)]) -> Config {
        Config::from_vars(|name| {
            values
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| value.to_string())
                .ok_or(env::VarError::NotPresent)
        })
    }

    #[test]
    fn test_config_from_env_required_vars() {
        let config = config(&[
            ("DATABASE_URL", "postgres://test:test@localhost/test"),
            ("JWT_SECRET", "test-secret-thirtytwo-chars-minimum!!"),
        ]);
        assert_eq!(config.database_url, "postgres://test:test@localhost/test");
        assert_eq!(config.jwt_secret, "test-secret-thirtytwo-chars-minimum!!");
        assert_eq!(config.jwt_access_expiry, 900);
        assert_eq!(config.jwt_refresh_expiry, 604800);
        assert_eq!(config.server_host, "0.0.0.0");
        assert_eq!(config.server_port, 3001);
        assert!(config.lastfm_api_key.is_none());
        // No MUSIC_DIR set: derives to ./music.
        assert!(std::path::Path::new(&config.music_dir).is_absolute());
        assert!(std::path::Path::new(&config.music_dir).ends_with("music"));
    }

    #[test]
    fn test_config_music_dir_explicit_value() {
        let config = config(&[
            ("DATABASE_URL", "postgres://test:test@localhost/test"),
            ("JWT_SECRET", "test-secret-thirtytwo-chars-minimum!!"),
            ("MUSIC_DIR", "/srv/music"),
        ]);
        assert_eq!(config.music_dir, "/srv/music");
        assert_eq!(config.tts_dir, "/srv/music.tts");
        assert_eq!(config.recordings_dir, "/srv/music.recordings");
        assert_eq!(config.backup_dir, "/srv/music.backups");
        assert_eq!(config.https_port, 3443);
        assert_eq!(config.live_port, 8005);
    }

    #[test]
    fn test_config_from_env_custom_values() {
        let config = config(&[
            ("DATABASE_URL", "postgres://custom:pass@host/custom"),
            ("JWT_SECRET", "custom-secret-thirtytwo-chars-min!!"),
            ("JWT_ACCESS_EXPIRY", "3600"),
            ("JWT_REFRESH_EXPIRY", "86400"),
            ("SERVER_HOST", "127.0.0.1"),
            ("SERVER_PORT", "8080"),
            ("LASTFM_API_KEY", "lastfm-key-123"),
            ("MUSIC_DIR", "/custom/music"),
        ]);
        assert_eq!(config.database_url, "postgres://custom:pass@host/custom");
        assert_eq!(config.jwt_secret, "custom-secret-thirtytwo-chars-min!!");
        assert_eq!(config.jwt_access_expiry, 3600);
        assert_eq!(config.jwt_refresh_expiry, 86400);
        assert_eq!(config.server_host, "127.0.0.1");
        assert_eq!(config.server_port, 8080);
        assert_eq!(config.lastfm_api_key, Some("lastfm-key-123".to_string()));
        assert_eq!(config.music_dir, "/custom/music");
    }

    #[test]
    fn test_config_resolves_relative_music_dir_to_absolute_path() {
        let config = config(&[
            ("DATABASE_URL", "postgres://test:test@localhost/test"),
            ("JWT_SECRET", "test-secret-thirtytwo-chars-minimum!!"),
            ("MUSIC_DIR", "./../music"),
        ]);
        let p = std::path::Path::new(&config.music_dir);
        assert!(p.is_absolute());
        // must be lexically normalized - no ./ or ../ segments
        let s = config.music_dir.clone();
        assert!(!s.contains("/./"), "music_dir not normalized: {s}");
        assert!(!s.contains("/../"), "music_dir not normalized: {s}");
        assert!(!s.ends_with("/."), "music_dir not normalized: {s}");
    }

    #[test]
    fn rejects_short_and_example_signing_secrets() {
        for secret in ["", "short", "change-me-to-a-random-secret"] {
            assert!(std::panic::catch_unwind(|| config(&[("DATABASE_URL", "unused"), ("JWT_SECRET", secret)])).is_err());
        }
    }
}
