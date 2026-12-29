import type {
  AzuracastContents,
  AzuracastMediaChoice,
  AzuracastPlaylist,
  AzuracastSelection,
  AzuracastStation,
} from "@/types/azuracast";

/** What is taken or left as a whole, next to the media and the playlists of a station. */
export const PARTS = ["settings", "streamers", "recordings", "webhooks", "history"] as const;

export type Part = (typeof PARTS)[number];

export type MediaMode = AzuracastMediaChoice["mode"];

export const MEDIA_MODES: readonly MediaMode[] = ["all", "playlists", "folders", "none"];

/** Details stay as they are while the station or the folder mode is switched off, so they are there again later. */
export interface StationChoice extends Record<Part, boolean> {
  chosen: boolean;
  media: MediaMode;
  folders: ReadonlySet<string>;
  playlists: ReadonlySet<number>;
}

export interface Choice {
  accounts: boolean;
  settings: boolean;
  /** By the number of the station. */
  stations: Record<number, StationChoice>;
}

export interface Amount {
  songs: number;
  bytes: number;
  /** Otherwise there are at most this many songs, and at least this many bytes. */
  exact: boolean;
}

export function isImportable({ kind }: AzuracastPlaylist) {
  return kind !== "remote" && kind !== "requests";
}

export function hasPart(station: AzuracastStation, part: Part) {
  return part === "settings" || station[part] > 0;
}

export function hasAccounts({ accounts, roles }: AzuracastContents) {
  return accounts + roles > 0;
}

function wholeStation(station: AzuracastStation): StationChoice {
  return {
    chosen: true,
    media: station.media.files > 0 ? "all" : "none",
    folders: new Set(station.media.folders.map(({ path }) => path)),
    playlists: new Set(station.playlists.filter(isImportable).map(({ id }) => id)),
    settings: true,
    streamers: hasPart(station, "streamers"),
    recordings: hasPart(station, "recordings"),
    webhooks: hasPart(station, "webhooks"),
    history: hasPart(station, "history"),
  };
}

/** Everything but the settings of the server, because those replace what is set in Surcast. */
export function initialChoice(contents: AzuracastContents): Choice {
  return {
    accounts: hasAccounts(contents),
    settings: false,
    stations: Object.fromEntries(contents.stations.map((station) => [station.id, wholeStation(station)])),
  };
}

/** Whether nothing of the station that could be imported is left out. */
export function isWhole(station: AzuracastStation, choice: StationChoice) {
  const { files, folders } = station.media;
  const allMedia =
    files === 0 || choice.media === "all" || (choice.media === "folders" && choice.folders.size === folders.length);
  return (
    allMedia &&
    choice.playlists.size === station.playlists.filter(isImportable).length &&
    PARTS.every((part) => choice[part] || !hasPart(station, part))
  );
}

/** Songs that `choice` takes from the archive, without jingles. */
export function mediaAmount({ media, playlists }: AzuracastStation, choice: StationChoice): Amount {
  switch (choice.media) {
    case "all":
      return { songs: media.files, bytes: media.bytes, exact: true };
    case "folders": {
      const folders = media.folders.filter(({ path }) => choice.folders.has(path));
      return {
        songs: folders.reduce((sum, { songs }) => sum + songs, 0),
        bytes: folders.reduce((sum, { bytes }) => sum + bytes, 0),
        exact: true,
      };
    }
    case "playlists": {
      // A song can be in several playlists, and nothing is known about the sizes.
      const items = playlists
        .filter(({ id, kind }) => kind === "songs" && choice.playlists.has(id))
        .reduce((sum, playlist) => sum + playlist.items, 0);
      const songs = Math.min(items, media.files);
      return { songs, bytes: 0, exact: songs === 0 };
    }
    case "none":
      return { songs: 0, bytes: 0, exact: true };
  }
}

/** Number of stations, their songs, and the size of songs and recordings. */
export function summarize(contents: AzuracastContents, choice: Choice): Amount & { stations: number } {
  const total = { stations: 0, songs: 0, bytes: 0, exact: true };
  for (const station of contents.stations) {
    const chosen = choice.stations[station.id];
    if (!chosen.chosen) continue;
    const media = mediaAmount(station, chosen);
    total.stations += 1;
    total.songs += media.songs;
    total.bytes += media.bytes + (chosen.recordings ? station.recordings_bytes : 0);
    total.exact &&= media.exact;
  }
  return total;
}

function toMediaChoice({ media }: AzuracastStation, choice: StationChoice): AzuracastMediaChoice {
  if (choice.media !== "folders") return { mode: choice.media };
  const folders = media.folders.map(({ path }) => path).filter((path) => choice.folders.has(path));
  return folders.length > 0 ? { mode: "folders", folders } : { mode: "none" };
}

export function toSelection(contents: AzuracastContents, choice: Choice): AzuracastSelection {
  return {
    accounts: choice.accounts,
    settings: choice.settings,
    stations: contents.stations
      .filter(({ id }) => choice.stations[id].chosen)
      .map((station) => {
        const { settings, streamers, recordings, webhooks, history, playlists } = choice.stations[station.id];
        return {
          id: station.id,
          media: toMediaChoice(station, choice.stations[station.id]),
          playlists: station.playlists
            .filter((playlist) => isImportable(playlist) && playlists.has(playlist.id))
            .map(({ id }) => id),
          settings,
          streamers,
          recordings,
          webhooks,
          history,
        };
      }),
  };
}
