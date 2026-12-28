import type { GlobalPermission, PlaylistPermission, StationPermission } from "@/types/accounts";

export const GLOBAL_PERMISSION_GROUPS = [
  { name: "library", permissions: ["library.view", "library.edit", "library.delete", "playlists.create"] },
  { name: "system", permissions: ["stations.create", "system.settings"] },
] as const satisfies { name: string; permissions: GlobalPermission[] }[];

export const STATION_PERMISSION_GROUPS = [
  { name: "on_air", permissions: ["station.view", "station.broadcast", "station.queue", "station.programming"] },
  { name: "live", permissions: ["station.streamers", "station.recordings"] },
  {
    name: "management",
    permissions: ["station.settings", "station.mounts", "station.reports", "station.webhooks", "station.delete"],
  },
] as const satisfies { name: string; permissions: StationPermission[] }[];

export const PLAYLIST_PERMISSION_GROUPS = [
  { name: "playlist", permissions: ["playlist.view", "playlist.songs", "playlist.edit", "playlist.delete"] },
] as const satisfies { name: string; permissions: PlaylistPermission[] }[];

export const GLOBAL_PERMISSIONS: GlobalPermission[] = GLOBAL_PERMISSION_GROUPS.flatMap((group) => group.permissions);
export const STATION_PERMISSIONS: StationPermission[] = STATION_PERMISSION_GROUPS.flatMap((group) => group.permissions);
export const PLAYLIST_PERMISSIONS: PlaylistPermission[] = PLAYLIST_PERMISSION_GROUPS.flatMap(
  (group) => group.permissions,
);

const NEEDS_LIBRARY: string[] = ["library.edit", "library.delete", "playlists.create"];

/** Whether a granted permission is useless or incomplete without the other one. */
function includes(granted: string, permission: string): boolean {
  if (granted === permission) return true;
  if (permission === "station.view") return granted.startsWith("station.");
  if (permission === "playlist.view") return granted.startsWith("playlist.");
  return permission === "library.view" && NEEDS_LIBRARY.includes(granted);
}

/** The permissions a selection amounts to, in the order of `all`. */
export function withIncluded<P extends string>(all: readonly P[], selected: readonly P[]): P[] {
  return all.filter((permission) => selected.some((granted) => includes(granted, permission)));
}
