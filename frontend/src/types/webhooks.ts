export type WebhookKind = "generic" | "discord" | "slack" | "telegram" | "tunein";

export type WebhookEvent =
  | "song.changed"
  | "queue.changed"
  | "station.started"
  | "station.stopped"
  | "playback.paused"
  | "playback.resumed"
  | "playback.failed"
  | "playback.recovered"
  | "emergency.started"
  | "emergency.ended"
  | "live.started"
  | "live.ended"
  | "recording.ready"
  | "listeners.changed"
  | "mount.connected"
  | "mount.disconnected"
  | "backup.completed"
  | "backup.failed";

export interface WebhookDelivery {
  id: number;
  event_type: WebhookEvent;
  state: "pending" | "delivered" | "failed";
  attempts: number;
  /** HTTP status of the last answer. */
  response_status: number | null;
  error: string | null;
  created_at: string;
  finished_at: string | null;
}

export interface WebhookDeliveryPage {
  deliveries: WebhookDelivery[];
  total: number;
  page: number;
  per_page: number;
}

/** What the backend tells about the settings of each kind. Secrets only show whether they are set. */
export interface WebhookConfigs {
  generic: { url: string; has_secret: boolean };
  discord: { has_url: boolean };
  slack: { has_url: boolean };
  telegram: { chat_id: string; has_token: boolean };
  tunein: { partner_id: string; station_key_id: string; has_partner_key: boolean };
}

interface WebhookBase {
  id: string;
  /** `null`: events of every station and of the server. */
  station_id: string | null;
  name: string;
  enabled: boolean;
  events: WebhookEvent[];
  /** Template of chat messages; empty means the built-in text. */
  message: string;
  created_at: string;
  updated_at: string;
  last_delivery: WebhookDelivery | null;
}

export type Webhook = {
  [Kind in WebhookKind]: WebhookBase & { kind: Kind; config: WebhookConfigs[Kind] };
}[WebhookKind];

/** Absent secrets keep their value, empty ones are removed. */
export interface SaveWebhookConfig {
  url?: string;
  secret?: string;
  chat_id?: string;
  token?: string;
  partner_id?: string;
  partner_key?: string;
  station_key_id?: string;
}

export interface SaveWebhook {
  name: string;
  kind: WebhookKind;
  events: WebhookEvent[];
  config: SaveWebhookConfig;
  message: string;
  enabled?: boolean;
}

export interface WebhookPreview {
  text: string | null;
  error: string | null;
}
