import type { LiveStatus } from "./live";
import type { AudioFormat } from "./mounts";

export interface DjCredentials {
  /** Slug or id. */
  station: string;
  username: string;
  password: string;
}

export interface DjSession {
  token: string;
  expires_at: string;
}

/** Times are meant by the clock of the server, which `now` tells. */
export interface DjStatus {
  now: string;
  id: string;
  name: string;
  station: { id: string; name: string; is_started: boolean };
  live_enabled: boolean;
  connection: {
    /** `null` when the server does not know its public address. */
    host: string | null;
    port: number;
    mount: string;
    username: string;
    formats: AudioFormat[];
  };
  /** The server disconnects DJs at the end of their slot. */
  enforce_schedule: boolean;
  /** `ends_at` is `null` when the schedule has no gaps. */
  current_slot: { ends_at: string | null } | null;
  next_slot: { starts_at: string; ends_at: string } | null;
  /** Whoever is on air, not only this DJ. */
  on_air: LiveStatus | null;
  jingles_enabled: boolean;
}
