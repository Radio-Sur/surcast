//! The history as a table for spreadsheets.

use chrono::{DateTime, SecondsFormat, Utc};

use super::models::{EntryKind, HistoryEntry};

/// What a table starts with. Without it Excel does not read UTF-8.
pub(crate) const BYTE_ORDER_MARK: &str = "\u{feff}";

const COLUMNS: &str = "started_at,ended_at,kind,title,artist,album,playlist,listeners_start,listeners_end";

/// A table without any artist has no column for them.
pub(super) fn header(with_artists: bool) -> String {
    let artists = if with_artists { ",artists" } else { "" };
    format!("{BYTE_ORDER_MARK}{COLUMNS}{artists}\r\n")
}

pub(super) fn append(out: &mut String, entry: &HistoryEntry, with_artists: bool) {
    out.push_str(&time(entry.started_at));
    out.push(',');
    out.push_str(&entry.ended_at.map(time).unwrap_or_default());
    out.push(',');
    out.push_str(match entry.kind {
        EntryKind::Song => "song",
        EntryKind::Tts => "tts",
        EntryKind::Live => "live",
        EntryKind::Jingle => "jingle",
        EntryKind::Ad => "ad",
    });
    for text in [&entry.title, &entry.artist, &entry.album, &entry.playlist_name] {
        out.push(',');
        append_text(out, text);
    }
    out.push(',');
    out.push_str(&entry.listeners_start.to_string());
    out.push(',');
    if let Some(listeners) = entry.listeners_end {
        out.push_str(&listeners.to_string());
    }
    if with_artists {
        out.push(',');
        append_text(out, &entry.artists.join("; "));
    }
    out.push_str("\r\n");
}

pub(crate) fn time(time: DateTime<Utc>) -> String {
    time.to_rfc3339_opts(SecondsFormat::Secs, true)
}

/// Quotes a text and keeps spreadsheets from running it: titles come from
/// tags of uploaded files and from DJs.
pub(crate) fn append_text(out: &mut String, text: &str) {
    out.push('"');
    if text.starts_with(['\t', '\r', '\n']) || text.trim_start().starts_with(['=', '+', '-', '@', '＝', '＋', '－', '＠']) {
        out.push('\'');
    }
    for c in text.chars() {
        if c == '"' {
            out.push('"');
        }
        out.push(c);
    }
    out.push('"');
}

#[cfg(test)]
mod tests {
    use super::append_text;

    #[test]
    fn texts_are_quoted_and_never_formulas() {
        for (text, cell) in [
            ("Plain", r#""Plain""#),
            (r#"Say "hi", now"#, r#""Say ""hi"", now""#),
            ("two\nlines", "\"two\nlines\""),
            (r#"=HYPERLINK("http://evil")"#, r#""'=HYPERLINK(""http://evil"")""#),
            ("+1", r#""'+1""#),
            ("-1", r#""'-1""#),
            ("@SUM(A1)", r#""'@SUM(A1)""#),
            ("\t=1+1", "\"'\t=1+1\""),
            (" =1+1", r#""' =1+1""#),
            ("＝1", r#""'＝1""#),
            ("a=b", r#""a=b""#),
        ] {
            let mut out = String::new();
            append_text(&mut out, text);
            assert_eq!(out, cell);
        }
    }
}
