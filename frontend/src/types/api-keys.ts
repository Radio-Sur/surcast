/** What an API token may be limited to, see the backend's `auth/scopes.rs`. */
export type Scope =
  | "metadata:read"
  | "playback:write"
  | "queue:read"
  | "queue:write"
  | "stations:read"
  | "stations:write"
  | "programming:read"
  | "programming:write"
  | "library:read"
  | "library:write"
  | "library:delete"
  | "playlists:read"
  | "playlists:write"
  | "mounts:read"
  | "mounts:write"
  | "live:read"
  | "live:write"
  | "recordings:read"
  | "recordings:write"
  | "reports:read"
  | "webhooks:read"
  | "webhooks:write"
  | "system:read"
  | "system:write";

export interface ApiKey {
  id: string;
  name: string;
  key_prefix: string;
  is_active: boolean;
  last_used_at: string | null;
  expires_at: string | null;
  created_at: string;
  /** `null`: everything the account may do. */
  scopes: Scope[] | null;
  /** `null`: every station the account may see. */
  station_ids: string[] | null;
}

export interface ApiKeyCreated extends ApiKey {
  key: string;
}

export interface CreateApiKey {
  name: string;
  expires_at: string | null;
  scopes: Scope[] | null;
  station_ids: string[] | null;
}

/** Fields left out keep their value. */
export type UpdateApiKey = Partial<CreateApiKey> & { is_active?: boolean };
