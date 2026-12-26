//! Answers of the Icecast admin interface. Versions 2.4 and 2.5 are the same
//! apart from the spelling of `listclients` elements (`IP` and `ip`,
//! `UserAgent` and `useragent`) and additional ones in 2.5.

use quick_xml::escape::unescape;
use quick_xml::events::{BytesStart, Event};
use quick_xml::Reader;

/// A single `<source>` entry of `/admin/stats.xml`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SourceStats {
    pub mount: String,
    pub listeners: i32,
}

/// A single `<listener>` entry of `/admin/listclients`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Client {
    /// Unique until Icecast restarts.
    pub id: u64,
    pub address: String,
    pub user_agent: String,
    /// How long it has been connected.
    pub seconds: i64,
}

/// Parses `/admin/stats.xml`.
pub(super) fn parse_stats(xml: &str) -> Result<Vec<SourceStats>, String> {
    let mut sources = Vec::new();
    read_records(xml, 1, b"source", source, &mut sources, |source, name, text| {
        if name == b"listeners" {
            source.listeners = text.parse().map_err(|_| "Invalid listener count")?;
        }
        Ok(())
    })?;
    Ok(sources)
}

fn source(element: &BytesStart) -> Result<SourceStats, String> {
    let mut mount = None;
    for attribute in element.attributes() {
        let attribute = attribute.map_err(|error| error.to_string())?;
        if attribute.key.as_ref() == b"mount" {
            mount = Some(attribute.unescape_value().map_err(|error| error.to_string())?.into_owned());
        }
    }
    Ok(SourceStats {
        mount: mount.filter(|mount| !mount.is_empty()).ok_or("Missing source mount")?,
        listeners: 0,
    })
}

/// Parses `/admin/listclients` for one mount.
pub(super) fn parse_clients(xml: &str) -> Result<Vec<Client>, String> {
    #[derive(Default)]
    struct Partial {
        id: Option<u64>,
        address: String,
        user_agent: String,
        seconds: Option<i64>,
    }

    let mut clients: Vec<Partial> = Vec::new();
    read_records(
        xml,
        2,
        b"listener",
        |_| Ok(Partial::default()),
        &mut clients,
        |client, name, text| {
            match name {
                b"id" => client.id = Some(text.parse().map_err(|_| "Invalid client id")?),
                b"ip" => client.address = text.to_owned(),
                b"useragent" => client.user_agent = text.to_owned(),
                b"connected" => client.seconds = Some(text.parse().map_err(|_| "Invalid connection time")?),
                _ => {}
            }
            Ok(())
        },
    )?;
    clients
        .into_iter()
        .map(|client| {
            Ok(Client {
                id: client.id.ok_or("Missing client id")?,
                address: client.address,
                user_agent: client.user_agent,
                seconds: client.seconds.ok_or("Missing connection time")?,
            })
        })
        .collect()
}

/// Reads every `element` found at `level` below the `icestats` root and hands
/// the texts of its direct children to `field`, names in lower case. Anything
/// but a complete `icestats` document is an error: an error page must never
/// look like a server without sources.
fn read_records<T>(
    xml: &str,
    level: usize,
    element: &[u8],
    start: impl Fn(&BytesStart) -> Result<T, String>,
    records: &mut Vec<T>,
    field: impl Fn(&mut T, &[u8], &str) -> Result<(), String>,
) -> Result<(), String> {
    let mut reader = Reader::from_str(xml);
    let mut depth = 0usize;
    let mut open = false;
    let mut complete = false;

    loop {
        match reader.read_event().map_err(|error| error.to_string())? {
            Event::Start(tag) => {
                if depth == 0 && (complete || tag.name().as_ref() != b"icestats") {
                    return Err("Expected Icecast stats XML".into());
                }
                if open && depth == level + 1 {
                    let raw = reader.read_text(tag.name()).map_err(|error| error.to_string())?;
                    let text = unescape(&raw).map_err(|error| error.to_string())?;
                    let record = records.last_mut().ok_or("Unexpected element")?;
                    field(record, &tag.name().as_ref().to_ascii_lowercase(), text.trim())?;
                    continue;
                }
                if depth == level && tag.name().as_ref() == element {
                    records.push(start(&tag)?);
                    open = true;
                }
                depth += 1;
            }
            Event::End(_) => {
                depth = depth.checked_sub(1).ok_or("Unexpected closing tag")?;
                if depth == level {
                    open = false;
                }
                complete = depth == 0;
            }
            Event::Empty(tag) if depth == level && tag.name().as_ref() == element => {
                return Err("Incomplete Icecast entry".into());
            }
            Event::Empty(tag) if depth == 0 => {
                if complete || tag.name().as_ref() != b"icestats" {
                    return Err("Expected Icecast stats XML".into());
                }
                complete = true;
            }
            Event::Text(text) if depth == 0 && !text.iter().all(u8::is_ascii_whitespace) => {
                return Err("Unexpected content outside Icecast stats".into());
            }
            Event::Eof => break,
            _ => {}
        }
    }

    if !complete || depth != 0 {
        return Err("Incomplete Icecast stats XML".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Recorded from Icecast 2.4.4 and 2.5.0 with two mounts and three
    /// listeners.
    const STATS: [&str; 2] = [
        include_str!("testdata/icecast-24-stats.xml"),
        include_str!("testdata/icecast-25-stats.xml"),
    ];
    const CLIENTS: [&str; 2] = [
        include_str!("testdata/icecast-24-listclients.xml"),
        include_str!("testdata/icecast-25-listclients.xml"),
    ];

    #[test]
    fn reads_the_stats_of_both_icecast_versions() {
        for xml in STATS {
            let mut counts: Vec<_> = parse_stats(xml)
                .unwrap()
                .into_iter()
                .map(|source| (source.mount, source.listeners))
                .collect();
            counts.sort();
            assert_eq!(counts, [("/Moja Stacja.mp3".to_owned(), 1), ("/one.mp3".to_owned(), 2)]);
        }
    }

    #[test]
    fn reads_the_clients_of_both_icecast_versions() {
        for xml in CLIENTS {
            let mut clients = parse_clients(xml).unwrap();
            clients.sort_by(|a, b| a.user_agent.cmp(&b.user_agent));
            assert_eq!(clients.len(), 2);
            assert_eq!(clients[0].user_agent, r#"A&B "<player>"/1.0"#);
            assert_eq!(clients[1].user_agent, "VLC/3.0.20 LibVLC/3.0.20");
            assert!(clients.iter().all(|client| client.address == "127.0.0.1" && client.seconds == 3));
            assert_ne!(clients[0].id, clients[1].id);
        }
    }

    #[test]
    fn a_client_without_a_connection_time_is_an_error() {
        let xml = r#"<icestats><source mount="/a"><listener><ID>1</ID><IP>1.2.3.4</IP></listener></source></icestats>"#;
        assert!(parse_clients(xml).is_err());
        let empty = r#"<icestats><source mount="/a"><Listeners>0</Listeners></source></icestats>"#;
        assert_eq!(parse_clients(empty), Ok(vec![]));
    }

    #[test]
    fn a_source_without_listeners_counts_zero() {
        let sources = parse_stats(r#"<icestats><source mount="/silent.mp3"></source></icestats>"#).unwrap();
        assert_eq!(
            sources,
            [SourceStats {
                mount: "/silent.mp3".into(),
                listeners: 0,
            }]
        );
    }

    #[test]
    fn incomplete_or_foreign_documents_are_errors() {
        for xml in [
            "<not-closed",
            "",
            "<html>Unauthorized</html>",
            "<icestats><source mount=\"/a\"></source>",
            "<icestats></icestats><icestats/>",
            "<icestats><source/></icestats>",
        ] {
            assert!(parse_stats(xml).is_err(), "must not confirm a stopped stream from {xml}");
        }
        assert_eq!(parse_stats("<icestats/>"), Ok(vec![]));
    }
}
