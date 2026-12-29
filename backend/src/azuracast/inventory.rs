//! What the panel shows of an archive before anything is imported.

use std::collections::{BTreeMap, HashMap};

use super::archive::Contents;
use super::models::{FolderInventory, Inventory, MediaInventory, PlaylistInventory, PlaylistKind, StationInventory};
use super::source::{Playlist, PlaylistSource, Source, Station};

pub(super) fn take(source: &Source, contents: &Contents) -> Inventory {
    // Stations can share a storage, so each one is counted once.
    let media = count_media(source, contents);
    Inventory {
        accounts: source.users.len() as u64,
        roles: source.roles.len() as u64,
        stations: source
            .stations
            .iter()
            .map(|station| {
                let media = station.media_storage.and_then(|storage| media.get(&storage)).cloned();
                take_station(source, contents, station, media.unwrap_or_default())
            })
            .collect(),
    }
}

/// The first folder of a path below the media storage, "" without one. Used
/// for `MediaChoice::Folders` as well.
pub(super) fn folder_of(path: &str) -> &str {
    path.split_once('/').map_or("", |(folder, _)| folder)
}

/// By the number of the storage.
fn count_media(source: &Source, contents: &Contents) -> HashMap<i64, MediaInventory> {
    let mut storages: HashMap<i64, (MediaInventory, BTreeMap<&str, FolderInventory>)> = HashMap::new();
    for media in source.media.values() {
        let bytes = source.archive_path(media).and_then(|path| contents.size(&path));
        let (total, folders) = storages.entry(media.storage_id).or_default();
        let folder = folders.entry(folder_of(&media.path)).or_default();
        total.songs += 1;
        folder.songs += 1;
        if let Some(bytes) = bytes {
            total.files += 1;
            total.bytes += bytes;
            folder.bytes += bytes;
        }
    }
    storages
        .into_iter()
        .map(|(storage, (mut total, folders))| {
            total.folders = folders
                .into_iter()
                .map(|(path, folder)| FolderInventory {
                    path: path.to_owned(),
                    ..folder
                })
                .collect();
            (storage, total)
        })
        .collect()
}

fn take_station(source: &Source, contents: &Contents, station: &Station, media: MediaInventory) -> StationInventory {
    let (mut recordings, mut recordings_bytes) = (0, 0);
    if let Some(storage) = station.recordings_storage {
        let paths = station
            .broadcasts
            .iter()
            .filter_map(|broadcast| broadcast.recording_path.as_deref());
        for bytes in paths.filter_map(|path| contents.size(&source.path_in(storage, path)?)) {
            recordings += 1;
            recordings_bytes += bytes;
        }
    }
    StationInventory {
        id: station.id,
        name: station.name.clone(),
        short_name: station.short_name.clone(),
        timezone: station.timezone.clone(),
        mounts: station.mounts.len() as u64,
        media,
        playlists: station.playlists.iter().map(take_playlist).collect(),
        streamers: station.streamers.len() as u64,
        recordings,
        recordings_bytes,
        webhooks: station.webhooks.len() as u64,
        history: station.history,
    }
}

fn take_playlist(playlist: &Playlist) -> PlaylistInventory {
    let (kind, items) = match playlist.source {
        PlaylistSource::Songs if playlist.is_jingle => (PlaylistKind::Jingles, playlist.media.len()),
        PlaylistSource::Songs => (PlaylistKind::Songs, playlist.media.len()),
        PlaylistSource::Playlists => (PlaylistKind::Group, playlist.members.len()),
        PlaylistSource::Remote => (PlaylistKind::Remote, 0),
        PlaylistSource::Requests => (PlaylistKind::Requests, 0),
    };
    PlaylistInventory {
        id: playlist.id,
        name: playlist.name.clone(),
        kind,
        enabled: playlist.enabled,
        scheduled: playlist.schedule.iter().any(|item| !item.only_in_groups),
        items: items as u64,
    }
}

#[cfg(test)]
mod tests {
    use chrono::{DateTime, Utc};

    use super::*;
    use crate::azuracast::source::{Broadcast, Storage};
    use crate::azuracast::testsupport;

    fn broadcast(id: i64, recording_path: Option<&str>) -> Broadcast {
        Broadcast {
            id,
            streamer_id: None,
            started_at: DateTime::<Utc>::UNIX_EPOCH,
            ended_at: None,
            recording_path: recording_path.map(str::to_owned),
        }
    }

    #[test]
    fn counts_what_the_archive_contains() {
        let mut full = testsupport::station(1, "Full");
        full.broadcasts = vec![
            broadcast(1, Some("ania/there.mp3")),
            broadcast(2, Some("ania/gone.mp3")),
            broadcast(3, None),
        ];
        let mut jingles = testsupport::playlist(7, "Idents");
        jingles.is_jingle = true;
        jingles.media = vec![12];
        full.playlists = vec![jingles];
        // Its files are on another server.
        let mut remote = testsupport::station(2, "Remote");
        (remote.media_storage, remote.recordings_storage) = (Some(3), Some(3));
        remote.broadcasts = vec![broadcast(4, Some("ania/there.mp3"))];

        let mut media = vec![
            testsupport::media(10, "Rock/one.mp3"),
            testsupport::media(11, "Rock/Sub/two.mp3"),
            testsupport::media(12, "loose.mp3"),
            testsupport::media(13, "Pop/gone.mp3"),
            testsupport::media(14, "Rock/one.mp3"),
        ];
        media[4].storage_id = 3;
        let mut source = testsupport::source(vec![full, remote], media);
        source.storages.insert(
            3,
            Storage {
                is_local: false,
                path: "var/azuracast/stations/test/media".into(),
            },
        );
        let contents = Contents::of(&[
            ("var/azuracast/stations/test/media/Rock/one.mp3", 100),
            ("var/azuracast/stations/test/media/Rock/Sub/two.mp3", 20),
            ("var/azuracast/stations/test/media/loose.mp3", 3),
            ("var/azuracast/stations/test/media/unknown.mp3", 5000),
            ("var/azuracast/stations/test/recordings/ania/there.mp3", 70),
        ]);

        let inventory = take(&source, &contents);

        let folder = |path: &str, songs, bytes| FolderInventory {
            path: path.into(),
            songs,
            bytes,
        };
        let full = &inventory.stations[0];
        assert_eq!(
            full.media,
            MediaInventory {
                songs: 4,
                files: 3,
                bytes: 123,
                folders: vec![folder("", 1, 3), folder("Pop", 1, 0), folder("Rock", 2, 120)],
            }
        );
        assert_eq!((full.recordings, full.recordings_bytes), (1, 70));
        assert_eq!((full.playlists[0].kind, full.playlists[0].items), (PlaylistKind::Jingles, 1));

        let remote = &inventory.stations[1];
        assert_eq!(
            remote.media,
            MediaInventory {
                songs: 1,
                files: 0,
                bytes: 0,
                folders: vec![folder("Rock", 1, 0)],
            }
        );
        assert_eq!((remote.recordings, remote.recordings_bytes), (0, 0));
    }
}
