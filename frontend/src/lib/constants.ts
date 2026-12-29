export const STORAGE_KEYS = {
  ACCESS_TOKEN: "access_token",
  REFRESH_TOKEN: "refresh_token",
  DJ_TOKEN: "surcast-dj-token",
  THEME: "surcast-theme",
  ACCENT: "surcast-accent",
  MASTER_ME_MODE: "surcast-master-me-mode",
} as const;

export const WS_RECONNECT_BASE_MS = 1000;
export const WS_RECONNECT_MAX_MS = 30000;

export const UPCOMING_KEY_PREFIX = "queue_upcoming_open_";
