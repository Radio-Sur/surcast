export type AccountType = "admin" | "user" | "demo";

export type GlobalPermission =
  | "library.view"
  | "library.edit"
  | "library.delete"
  | "playlists.create"
  | "stations.create"
  | "system.settings";

export type StationPermission =
  | "station.view"
  | "station.broadcast"
  | "station.queue"
  | "station.programming"
  | "station.settings"
  | "station.mounts"
  | "station.streamers"
  | "station.recordings"
  | "station.reports"
  | "station.webhooks"
  | "station.delete";

export type PlaylistPermission = "playlist.view" | "playlist.songs" | "playlist.edit" | "playlist.delete";

export type Permission = GlobalPermission | StationPermission | PlaylistPermission;

export interface User {
  id: string;
  username: string;
  display_name: string;
  /** `admin` may do everything, `user` gets permissions from roles, `demo` works in a sandbox. */
  role: AccountType;
  is_active: boolean;
  last_login_at: string | null;
  created_at: string;
  role_ids: string[];
  two_factor_enabled: boolean;
}

export interface Permissions {
  all: boolean;
  global: GlobalPermission[];
  every_station: StationPermission[];
  stations: Record<string, StationPermission[]>;
  every_playlist: PlaylistPermission[];
  playlists: Record<string, PlaylistPermission[]>;
}

export interface CurrentUser extends User {
  permissions: Permissions;
}

/** A browser or program the account is signed in with. */
export interface AccountSession {
  id: string;
  created_at: string;
  last_used_at: string;
  expires_at: string;
  user_agent: string | null;
  address: string | null;
  current: boolean;
}

export interface CreateUser {
  username: string;
  password: string;
  role: AccountType;
  display_name?: string;
  role_ids?: string[];
}

export interface UpdateUser {
  role?: AccountType;
  display_name?: string;
  is_active?: boolean;
  role_ids?: string[];
  password?: string;
}

export interface SaveRole {
  name: string;
  description: string;
  permissions: GlobalPermission[];
  all_stations_permissions: StationPermission[];
  stations: { station_id: string; permissions: StationPermission[] }[];
  all_playlists_permissions: PlaylistPermission[];
  playlists: { playlist_id: string; permissions: PlaylistPermission[] }[];
}

export interface Role extends SaveRole {
  id: string;
  user_count: number;
}
