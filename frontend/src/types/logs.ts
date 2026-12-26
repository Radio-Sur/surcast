export const LOG_LEVELS = ["trace", "debug", "info", "warn", "error"] as const;
export type LogLevel = (typeof LOG_LEVELS)[number];

export type LogSource = "app" | "icecast_error" | "icecast_access";

export interface LogEntry {
  /** Grows with every entry. */
  id: number;
  time: string;
  level: LogLevel;
  target: string;
  message: string;
  /** `station_id` if the entry is about a station. */
  fields: Record<string, unknown>;
}

export interface LogPage {
  /** Newest first. */
  entries: LogEntry[];
  has_more: boolean;
}

export interface LogQuery {
  source: LogSource;
  level?: LogLevel;
  q?: string;
  target?: string;
  station_id?: string;
  /** RFC 3339 instants: `from` is included, `to` is not. */
  from?: string;
  to?: string;
}

export interface LogDays {
  days: { source: LogSource; date: string; bytes: number }[];
  /** Why the logs are only kept in memory at the moment. */
  disk_error: string | null;
}

export interface LogDetail {
  /** `default`: as the server was started. */
  level: "default" | "debug";
}

export interface AuditEntry {
  id: number;
  created_at: string;
  user_id: string | null;
  /** Empty for a sign-in with a name that no account has. */
  username: string;
  token_name: string | null;
  token_prefix: string | null;
  address: string | null;
  method: string;
  /** Pattern of the route, e.g. `/api/stations/{id}`. */
  route: string;
  path: string;
  station_id: string | null;
  station_name: string | null;
  /** Name of what was changed. */
  object: string | null;
  /** HTTP status, 499 when the client did not wait for the answer. */
  status: number;
  error_code: string | null;
}

export interface AuditPage {
  entries: AuditEntry[];
  total: number;
  page: number;
  per_page: number;
}

export interface AuditQuery {
  page: number;
  per_page: number;
  user_id?: string;
  station_id?: string;
  q?: string;
  from?: string;
  to?: string;
}
