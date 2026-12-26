//! Hides secrets in log messages. Everything the panel keeps passes through
//! here, so one careless message elsewhere does not give a password away.

use std::borrow::Cow;
use std::sync::LazyLock;

use regex::Regex;

/// Names of fields, parameters and headers whose values are secrets.
const NAMES: &str = r"(?:[\w-]*(?:password|passwd|passphrase|secret|token|credentials?|api[_-]?key|license[_-]?key|partner[_-]?key|private[_-]?key|_pw)|pass|pwd|challenge|recovery[_-]?codes?)";

static SECRET_NAME: LazyLock<Regex> = LazyLock::new(|| regex(&format!("(?i)^{NAMES}$")));

/// In this order: a rule may rely on what the ones before it removed.
static RULES: LazyLock<Vec<(Regex, &'static str)>> = LazyLock::new(|| {
    [
        (
            r"(?s)-----BEGIN [A-Z ]*PRIVATE KEY-----.*?(?:-----END [A-Z ]*PRIVATE KEY-----|\z)".to_owned(),
            "***",
        ),
        // `scheme://user:password@host`, and without a scheme before a port.
        (r#"(?i)\b([a-z][a-z0-9+.-]*://)[^\s/"'<>]*@"#.to_owned(), "${1}***@"),
        (r#"\b[\w.+-]+:[^\s/@"'<>]+@([\w.-]+:\d+)"#.to_owned(), "***@${1}"),
        (
            r#"(?i)\b(authorization\\*"?\s*[:=]\s*\\*"?)(?:(?:basic|bearer|digest)\s+)?[^\s"',;\\]+"#.to_owned(),
            "${1}***",
        ),
        (r"(?i)\bbearer\s+[\w.~+/=-]{12,}".to_owned(), "Bearer ***"),
        (r"(?i)\bbasic\s+(?:[a-z0-9+/]{16,}=*|[a-z0-9+/]{4,}=+)".to_owned(), "Basic ***"),
        // JSON Web Tokens, API tokens of the panel and Telegram bots.
        (r"\beyJ[\w-]{5,}\.[\w-]+(?:\.[\w-]*)?".to_owned(), "***"),
        (r"\bsur_[\w-]{6,}".to_owned(), "sur_***"),
        (r"\d{6,}:[\w-]{30,}".to_owned(), "***"),
        // The address of these webhooks is the secret.
        (
            r"(?i)(discord(?:app)?\.com/api/(?:v\d+/)?webhooks/\d+/)[\w-]+".to_owned(),
            "${1}***",
        ),
        (r"(?i)(hooks\.slack(?:-gov)?\.com/[a-z]+/)[\w/-]+".to_owned(), "${1}***"),
        // JSON within a quoted string, then quoted values, then `name=value`.
        (format!(r#"(?i)\b({NAMES}\\+"\s*:\s*\\+")[^"\\]+"#), "${1}***"),
        (format!(r#"(?i)\b({NAMES}"?\s*[:=]\s*(?:Some\()?")(?:\\.|[^"\\])+"#), "${1}***"),
        (format!(r#"(?i)\b({NAMES}=)[^\s&"'<>,;)\]}}]+"#), "${1}***"),
    ]
    .map(|(pattern, replacement)| (regex(&pattern), replacement))
    .into()
});

fn regex(pattern: &str) -> Regex {
    Regex::new(pattern).expect("a fixed pattern is valid")
}

/// Whether a field of this name holds a secret whatever its value looks like.
pub fn is_secret_name(name: &str) -> bool {
    SECRET_NAME.is_match(name)
}

pub fn mask(text: &str) -> Cow<'_, str> {
    let mut masked = Cow::Borrowed(text);
    for (pattern, replacement) in RULES.iter() {
        if let Cow::Owned(changed) = pattern.replace_all(&masked, *replacement) {
            masked = Cow::Owned(changed);
        }
    }
    masked
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_secrets_disappear_and_the_rest_stays() {
        let jwt = "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxIn0.c2lnbmF0dXJl";
        for (text, expected) in [
            (
                "cannot reach postgres://surcast:hunter2@db:5432/surcast",
                "cannot reach postgres://***@db:5432/surcast",
            ),
            ("GET https://admin:p@ss@radio.example/a.mp3", "GET https://***@radio.example/a.mp3"),
            ("bad address admin:hunter2@radio.example:8000", "bad address ***@radio.example:8000"),
            ("uri=/api/songs/1/file?token=hunter2&x=1", "uri=/api/songs/1/file?token=***&x=1"),
            (
                "/admin/metadata?mode=updinfo&pass=hunter2&song=a",
                "/admin/metadata?mode=updinfo&pass=***&song=a",
            ),
            (
                "https://ws.audioscrobbler.com/2.0/?api_key=hunter2&artist=x",
                "https://ws.audioscrobbler.com/2.0/?api_key=***&artist=x",
            ),
            ("Authorization: Basic aHVudGVyMg==", "Authorization: ***"),
            (r#"{"authorization": "Bearer hunter2hunter2"}"#, r#"{"authorization": "***"}"#),
            ("sent Bearer hunter2hunter2", "sent Bearer ***"),
            (&format!("refused {jwt}!"), "refused ***!"),
            ("token sur_hunter2hunter2 is unknown", "token sur_*** is unknown"),
            (
                "https://api.telegram.org/bot123456789:AAEhunter2hunter2hunter2hunter2hunter2/sendMessage",
                "https://api.telegram.org/bot***/sendMessage",
            ),
            (
                "https://discord.com/api/webhooks/1234/hunter2-hunter2",
                "https://discord.com/api/webhooks/1234/***",
            ),
            (
                "https://hooks.slack.com/services/T0/B0/hunter2",
                "https://hooks.slack.com/services/***",
            ),
            (
                r#"{"username":"ola","password":"hun\"ter2","x":1}"#,
                r#"{"username":"ola","password":"***","x":1}"#,
            ),
            (r#""{\"password\":\"hunter2\",\"x\":1}""#, r#""{\"password\":\"***\",\"x\":1}""#),
            (
                r#"Settings { source_password: "hunter2", external_source_pw: Some("hunter2"), port: 8000 }"#,
                r#"Settings { source_password: "***", external_source_pw: Some("***"), port: 8000 }"#,
            ),
            ("-----BEGIN PRIVATE KEY-----\nhunter2\n-----END PRIVATE KEY----- end", "*** end"),
            ("-----BEGIN EC PRIVATE KEY-----\nhunter2", "***"),
        ] {
            assert_eq!(mask(text), expected);
        }
    }

    #[test]
    fn ordinary_messages_are_left_alone() {
        for text in [
            "Invalid token: expired",
            "basic authentication failed",
            "Mount connected mount=/radio.mp3",
            "http://127.0.0.1:8000/radio.mp3 answered 404",
            "main/main Icecast 2.5.0 server started at 20:45:16",
            "tokens=5 bypass=1",
        ] {
            assert!(matches!(mask(text), Cow::Borrowed(_)), "{text} became {}", mask(text));
        }
    }

    #[test]
    fn secret_fields_are_known_by_their_name() {
        for name in [
            "token",
            "access_token",
            "source_password",
            "apiKey",
            "external_admin_pw",
            "client_secret",
        ] {
            assert!(is_secret_name(name), "{name}");
        }
        for name in ["station_id", "path", "tokens", "error", "password_changed"] {
            assert!(!is_secret_name(name), "{name}");
        }
    }
}
