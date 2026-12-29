//! A small AzuraCast installation in memory for the tests of single steps.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use uuid::Uuid;

use super::archive::Contents;
use super::job::{Job, Monitor};
use super::models::{MediaChoice, Selection, StationSelection};
use super::source::{Media, Order, Playlist, PlaylistSource, PlaylistType, Source, Station, Storage};
use crate::config::Config;

pub(super) const MEDIA_STORAGE: i64 = 1;
pub(super) const RECORDINGS_STORAGE: i64 = 2;

/// In the storage for media, with title `Song <id>` by `Artist <id>`.
pub(super) fn media(id: i64, path: &str) -> Media {
    Media {
        id,
        storage_id: MEDIA_STORAGE,
        unique_id: format!("{id:024x}"),
        title: format!("Song {id}"),
        artist: format!("Artist {id}"),
        album: String::new(),
        path: path.into(),
        seconds: 180.0,
        has_manual_cues: false,
    }
}

/// An enabled, shuffled playlist without songs that is mixed in by weight.
pub(super) fn playlist(id: i64, name: &str) -> Playlist {
    Playlist {
        id,
        name: name.into(),
        description: String::new(),
        source: PlaylistSource::Songs,
        kind: PlaylistType::Standard,
        order: Order::Shuffle,
        enabled: true,
        is_jingle: false,
        weight: 3,
        interrupts: false,
        is_merged: false,
        single_track: false,
        media: Vec::new(),
        schedule: Vec::new(),
        members: Vec::new(),
    }
}

pub(super) fn station(id: i64, name: &str) -> Station {
    Station {
        id,
        name: name.into(),
        short_name: crate::util::slugify(name).replace('-', "_"),
        timezone: "UTC".into(),
        media_storage: Some(MEDIA_STORAGE),
        recordings_storage: Some(RECORDINGS_STORAGE),
        ..Station::default()
    }
}

pub(super) fn source(stations: Vec<Station>, media: Vec<Media>) -> Source {
    let storage = |folder: &str| Storage {
        is_local: true,
        path: format!("var/azuracast/stations/test/{folder}"),
    };
    Source {
        storages: HashMap::from([(MEDIA_STORAGE, storage("media")), (RECORDINGS_STORAGE, storage("recordings"))]),
        media: media.into_iter().map(|media| (media.id, media)).collect(),
        stations,
        ..Source::default()
    }
}

/// Every station with everything it has, accounts and settings.
pub(super) fn everything(source: &Source) -> Selection {
    Selection {
        accounts: true,
        settings: true,
        stations: source
            .stations
            .iter()
            .map(|station| StationSelection {
                id: station.id,
                media: MediaChoice::All,
                playlists: station.playlists.iter().map(|playlist| playlist.id).collect(),
                settings: true,
                streamers: true,
                recordings: true,
                webhooks: true,
                history: true,
            })
            .collect(),
    }
}

/// Every directory below `dir`.
pub(super) fn config(dir: &Path) -> Config {
    Config::for_tests(dir.join("music").to_string_lossy())
}

/// Imports `selection`. Archive and dump do not exist unless a test sets them.
pub(super) fn job(source: Source, selection: Selection, config: Config, user_id: Uuid) -> Job {
    Job {
        archive: PathBuf::new(),
        dump: PathBuf::new(),
        contents: Contents::default(),
        station_ids: selection.stations.iter().map(|station| (station.id, Uuid::new_v4())).collect(),
        source,
        selection,
        config,
        user_id,
        monitor: Arc::new(Monitor::new()),
    }
}
