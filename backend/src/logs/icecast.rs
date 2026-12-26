//! The log of the managed Icecast. It writes to a pipe instead of files,
//! because its access log contains the addresses of listeners: they are removed
//! here, before anything is stored.

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read};
use std::net::IpAddr;
use std::sync::{Arc, LazyLock};
use std::thread::JoinHandle;

use regex::Regex;
use serde_json::{Map, Value};

use super::entry::{Entry, Level, Source};
use super::store::LogStore;
use crate::listeners::split_tag;

/// Lines to explain why Icecast did not start.
const LAST_LINES: usize = 20;

/// Reads until Icecast closes the pipe. A thread, because Icecast stands still
/// when nobody empties the pipe. Returns the last lines.
pub fn follow(output: impl Read + Send + 'static, logs: Arc<LogStore>) -> std::io::Result<JoinHandle<Vec<String>>> {
    std::thread::Builder::new().name("icecast-log".into()).spawn(move || {
        let mut output = BufReader::new(output);
        let mut line = Vec::new();
        let mut last = VecDeque::new();
        while output.read_until(b'\n', &mut line).is_ok_and(|read| read > 0) {
            let text = String::from_utf8_lossy(&line);
            if let Some((source, entry)) = parse(text.trim_end()) {
                if source == Source::IcecastError {
                    if last.len() == LAST_LINES {
                        last.pop_front();
                    }
                    last.push_back(entry.message.clone());
                }
                logs.record(source, entry);
            }
            line.clear();
        }
        last.into()
    })
}

/// Address, two names, time, request, status, bytes, referrer, player, seconds.
static ACCESS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"^(\S+) \S+ (.*?) \[[^\]]*\] "(.*)" (\d{3}) (\d+) "(.*)" "(.*)" (\d+)$"#).expect("a fixed pattern is valid")
});
static ERROR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\[[^\]]*\]\s+([A-Z]+)\s+(\S+)\s+(.*)$").expect("a fixed pattern is valid"));

fn parse(line: &str) -> Option<(Source, Entry)> {
    if line.trim().is_empty() {
        return None;
    }
    if let Some(parts) = ACCESS.captures(line) {
        return access_entry(&parts).map(|entry| (Source::IcecastAccess, entry));
    }
    let (level, target, message) = match ERROR.captures(line) {
        Some(parts) => {
            let (_, [level, target, message]) = parts.extract();
            let level = match level {
                "EROR" | "ERROR" => Level::Error,
                "WARN" => Level::Warn,
                "DBUG" | "DEBUG" => Level::Debug,
                // Several times per song and never of interest.
                _ if target.starts_with("event-stream/") => Level::Debug,
                _ => Level::Info,
            };
            (level, target, message)
        }
        None => (Level::Info, "icecast", line),
    };
    Some((
        Source::IcecastError,
        Entry::new(level, target, without_addresses(message), Map::new()),
    ))
}

/// `None` for the requests of the panel itself, which asks for the number of
/// listeners every few seconds.
fn access_entry(parts: &regex::Captures) -> Option<Entry> {
    let (_, [address, user, request, status, bytes, referrer, player, seconds]) = parts.extract();
    let path = request.split(' ').nth(1).unwrap_or_default();
    let mount = path.split('?').next().unwrap_or_default();
    let ours = address.parse().is_ok_and(|address: IpAddr| address.to_canonical().is_loopback());
    if ours && status == "200" && matches!(mount, "/admin/stats.xml" | "/admin/listclients") {
        return None;
    }
    let level = match status.as_bytes()[0] {
        b'5' => Level::Error,
        b'4' => Level::Warn,
        _ => Level::Info,
    };
    let mut fields = Map::new();
    let number = |text: &str| text.parse::<u64>().map_or(Value::Null, Value::from);
    fields.insert("status".into(), number(status));
    fields.insert("bytes".into(), number(bytes));
    fields.insert("seconds".into(), number(seconds));
    let player = split_tag(player).map_or(player, |(player, _)| player);
    for (name, value) in [("user", user), ("referrer", referrer), ("player", player)] {
        if value != "-" && !value.is_empty() {
            fields.insert(name.into(), without_addresses(value).into());
        }
    }
    let message = without_addresses(request);
    Some(Entry::new(level, without_addresses(mount), message, fields))
}

/// Replaces every address that could belong to somebody.
fn without_addresses(text: &str) -> String {
    let mut cleaned = String::with_capacity(text.len());
    let mut rest = text;
    while !rest.is_empty() {
        let is_part = |char: char| char.is_ascii_alphanumeric() || char == '.' || char == ':';
        let length = rest.find(|char| !is_part(char)).unwrap_or(rest.len());
        let (token, after) = rest.split_at(length);
        match address_length(token) {
            Some(length) => {
                cleaned.push_str("[address]");
                cleaned.push_str(&token[length..]);
            }
            None => cleaned.push_str(token),
        }
        let separators = after.find(is_part).unwrap_or(after.len());
        cleaned.push_str(&after[..separators]);
        rest = &after[separators..];
    }
    cleaned
}

/// How much of the beginning of `token` is an address, without its port and
/// punctuation. The own machine is nobody.
fn address_length(token: &str) -> Option<usize> {
    let trimmed = token.trim_end_matches([':', '.']);
    let without_port = trimmed.rsplit_once(':').map_or(trimmed, |(address, _)| address);
    let (length, address) = [trimmed, without_port]
        .into_iter()
        .find_map(|text| Some((text.len(), text.parse::<IpAddr>().ok()?)))?;
    let address = address.to_canonical();
    (!address.is_loopback() && !address.is_unspecified()).then_some(length)
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicBool;

    use serde_json::json;

    use super::*;
    use crate::logs::entry::Filter;

    #[test]
    fn listeners_are_logged_without_their_address() {
        let line = r#"203.0.113.7 - - [26/Dec/2026:20:45:18 +0100] "GET /radio.mp3?from=203.0.113.7 HTTP/1.1" 200 1417 "http://203.0.113.7:81/a b" "VLC \"3.0\" (X)" 95"#;
        let (source, entry) = parse(line).unwrap();
        assert_eq!((source, entry.level), (Source::IcecastAccess, Level::Info));
        assert_eq!(entry.target, "/radio.mp3");
        assert_eq!(entry.message, "GET /radio.mp3?from=[address] HTTP/1.1");
        assert_eq!(
            Value::from(entry.fields),
            json!({ "status": 200, "bytes": 1417, "seconds": 95, "referrer": "http://[address]:81/a b", "player": r#"VLC \"3.0\" (X)"# })
        );
        // Listeners who came through the panel carry a tag of ours.
        let tag = "x".repeat(43);
        let line = format!(r#"127.0.0.1 - - [26/Dec/2026:20:45:18 +0100] "GET /a HTTP/1.0" 200 1 "-" "VLC/3 surcast/{tag}" 6"#);
        let (_, entry) = parse(&line).unwrap();
        assert_eq!(entry.fields["player"], "VLC/3");
        // Not quite the expected format: still no address.
        let (_, entry) = parse(r#"2001:db8::7 - - "GET /radio.mp3""#).unwrap();
        assert_eq!(entry.message, r#"[address] - - "GET /radio.mp3""#);
    }

    #[test]
    fn only_successful_requests_of_the_panel_are_left_out() {
        let line = |address: &str, path: &str, status: u16| {
            format!(r#"{address} - admin [26/Dec/2026:20:45:18 +0100] "GET {path} HTTP/1.1" {status} 9 "-" "-" 0"#)
        };
        assert!(parse(&line("127.0.0.1", "/admin/stats.xml", 200)).is_none());
        assert!(parse(&line("127.0.0.1", "/admin/listclients?mount=/a", 200)).is_none());
        for (address, path, status) in [
            ("127.0.0.1", "/admin/stats.xml", 401),
            ("203.0.113.7", "/admin/stats.xml", 200),
            ("127.0.0.1", "/radio.mp3", 200),
        ] {
            assert!(parse(&line(address, path, status)).is_some(), "{address} {path} {status}");
        }
    }

    #[test]
    fn messages_of_icecast_keep_everything_but_addresses() {
        for (line, level, target, message) in [
            (
                "[2026-12-26  20:45:16] INFO main/main Icecast 2.5.0 server started",
                Level::Info,
                "main/main",
                "Icecast 2.5.0 server started",
            ),
            (
                r#"[2026-12-26  20:45:18] WARN source/source_shutdown Source from 198.51.100.9 at "/a.mp3" exiting"#,
                Level::Warn,
                "source/source_shutdown",
                r#"Source from [address] at "/a.mp3" exiting"#,
            ),
            (
                "[2026-12-26  20:45:18] EROR connection/x Refused 2001:db8::1, ::ffff:198.51.100.9 and [2001:db8::2]:80.",
                Level::Error,
                "connection/x",
                "Refused [address], [address] and [[address]]:80.",
            ),
            (
                "[2026-12-26  20:45:18] INFO connection/x Listening on 0.0.0.0:8000 for 127.0.0.1 in main::bad at 20:45:18",
                Level::Info,
                "connection/x",
                "Listening on 0.0.0.0:8000 for 127.0.0.1 in main::bad at 20:45:18",
            ),
            (
                "[2026-12-26  20:45:18] INFO event-stream/event_stream_queue event queued",
                Level::Debug,
                "event-stream/event_stream_queue",
                "event queued",
            ),
            ("Segmentation fault", Level::Info, "icecast", "Segmentation fault"),
        ] {
            let (source, entry) = parse(line).unwrap();
            assert_eq!(source, Source::IcecastError);
            assert_eq!(
                (entry.level, entry.target.as_str(), entry.message.as_str()),
                (level, target, message)
            );
        }
    }

    #[test]
    fn nothing_stored_contains_an_address_or_password() {
        let dir = tempfile::tempdir().unwrap();
        let logs = LogStore::open(dir.path());
        let output = "[x] EROR main/main cannot bind\n\n\
            203.0.113.7 - - [x] \"GET /admin/metadata?pass=hunter2 HTTP/1.1\" 401 1 \"-\" \"-\" 0\n\
            [x] INFO source/x from 203.0.113.7";
        let last = follow(std::io::Cursor::new(output), logs.clone()).unwrap().join().unwrap();
        assert_eq!(last, ["cannot bind", "from [address]"]);
        logs.flush();
        for source in [Source::IcecastError, Source::IcecastAccess] {
            let page = logs.search(source, &Filter::default(), None, 10, &AtomicBool::new(false));
            assert!(!page.entries.is_empty());
            for file in logs.files(source).unwrap() {
                let text = std::fs::read_to_string(file.path).unwrap();
                assert!(!text.contains("203.0.113.7") && !text.contains("hunter2"), "{text}");
            }
        }
    }
}
