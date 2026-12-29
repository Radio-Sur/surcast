import type { AzuracastContents, AzuracastPlaylist, AzuracastStation } from "@/types/azuracast";

const MB = 1024 ** 2;

export const fakePlaylist = (overrides: Partial<AzuracastPlaylist>): AzuracastPlaylist => ({
  id: 11,
  name: "Hits",
  kind: "songs",
  enabled: true,
  scheduled: false,
  items: 3,
  ...overrides,
});

export const fakeStation = (overrides: Partial<AzuracastStation> = {}): AzuracastStation => ({
  id: 1,
  name: "Rock FM",
  short_name: "rock_fm",
  timezone: "UTC",
  mounts: 2,
  media: {
    songs: 5,
    files: 5,
    bytes: 5 * MB,
    folders: [
      { path: "", songs: 1, bytes: MB },
      { path: "New", songs: 1, bytes: MB },
      { path: "Old", songs: 3, bytes: 3 * MB },
    ],
  },
  playlists: [
    fakePlaylist({}),
    fakePlaylist({ id: 12, name: "Station IDs", kind: "jingles", scheduled: true, items: 4 }),
    fakePlaylist({ id: 13, name: "Mix", kind: "group", enabled: false, items: 2 }),
    fakePlaylist({ id: 14, name: "Relay", kind: "remote", items: 0 }),
    fakePlaylist({ id: 15, name: "Wishes", kind: "requests", items: 0 }),
  ],
  streamers: 2,
  recordings: 3,
  recordings_bytes: 3 * MB,
  webhooks: 1,
  history: 1200,
  ...overrides,
});

/** A station with a single song and nothing else. */
export const fakeSmallStation = (overrides: Partial<AzuracastStation> = {}): AzuracastStation =>
  fakeStation({
    id: 2,
    name: "Jazz FM",
    short_name: "jazz_fm",
    media: { songs: 1, files: 1, bytes: MB, folders: [{ path: "", songs: 1, bytes: MB }] },
    playlists: [],
    streamers: 0,
    recordings: 0,
    recordings_bytes: 0,
    webhooks: 0,
    history: 0,
    ...overrides,
  });

export const fakeContents = (overrides: Partial<AzuracastContents> = {}): AzuracastContents => ({
  accounts: 3,
  roles: 2,
  stations: [fakeStation(), fakeSmallStation()],
  ...overrides,
});

/** What the archive of `fakeStation` looks like when it was made without media. */
export const NO_MEDIA: AzuracastStation["media"] = { songs: 5, files: 0, bytes: 0, folders: [] };
