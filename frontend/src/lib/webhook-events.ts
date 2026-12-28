import type { ParseKeys } from "i18next";
import type { WebhookEvent, WebhookKind } from "@/types/webhooks";

export const WEBHOOK_KINDS: WebhookKind[] = ["generic", "discord", "slack", "telegram", "tunein"];

export interface EventGroup {
  name: "program" | "live" | "listeners" | "server";
  events: WebhookEvent[];
}

const STATION_EVENTS: EventGroup[] = [
  {
    name: "program",
    events: [
      "song.changed",
      "station.started",
      "station.stopped",
      "playback.paused",
      "playback.resumed",
      "playback.failed",
      "playback.recovered",
      "emergency.started",
      "emergency.ended",
      "queue.changed",
    ],
  },
  { name: "live", events: ["live.started", "live.ended", "recording.ready"] },
  { name: "listeners", events: ["listeners.changed", "mount.connected", "mount.disconnected"] },
];

/** `forServer`: webhooks of the server also get events that concern no station. */
export function eventGroups(forServer: boolean): EventGroup[] {
  return forServer
    ? [{ name: "server", events: ["backup.completed", "backup.failed"] }, ...STATION_EVENTS]
    : STATION_EVENTS;
}

interface MessageTag {
  name: string;
  description: ParseKeys<"webhooks">;
  /** Where it has a value; absent means everywhere. */
  events?: WebhookEvent[];
}

const STATION_ONLY = STATION_EVENTS.flatMap((group) => group.events);
const SONGS: WebhookEvent[] = ["song.changed", "emergency.started"];
const LIVE: WebhookEvent[] = ["live.started", "live.ended", "recording.ready"];
const MOUNTS: WebhookEvent[] = ["mount.connected", "mount.disconnected"];

/** Mirrors `TAGS` in the backend's `webhooks/message.rs`. */
const MESSAGE_TAGS: MessageTag[] = [
  { name: "station", description: "tag_station", events: STATION_ONLY },
  { name: "title", description: "tag_title", events: SONGS },
  { name: "artist", description: "tag_artist", events: SONGS },
  { name: "artists", description: "tag_artists", events: SONGS },
  { name: "album", description: "tag_album", events: ["song.changed"] },
  { name: "playlist", description: "tag_playlist", events: ["song.changed"] },
  { name: "kind", description: "tag_kind", events: ["song.changed"] },
  { name: "songs_ahead", description: "tag_songs_ahead", events: ["queue.changed"] },
  { name: "dj", description: "tag_dj", events: LIVE },
  { name: "duration", description: "tag_duration", events: ["song.changed", "live.ended"] },
  { name: "listeners", description: "tag_listeners", events: ["listeners.changed"] },
  { name: "listeners_before", description: "tag_listeners_before", events: ["listeners.changed"] },
  { name: "unique_listeners", description: "tag_unique_listeners", events: ["listeners.changed"] },
  { name: "mount", description: "tag_mount", events: MOUNTS },
  { name: "file_name", description: "tag_file_name", events: ["backup.completed"] },
  { name: "format", description: "tag_format", events: ["recording.ready"] },
  { name: "size", description: "tag_size", events: ["recording.ready", "backup.completed"] },
  { name: "error", description: "tag_error", events: ["playback.failed", "mount.disconnected", "backup.failed"] },
  { name: "time", description: "tag_time" },
  { name: "date", description: "tag_date" },
  { name: "event", description: "tag_event" },
];

/** Tags that at least one of the events fills. */
export function tagsFor(events: WebhookEvent[]): MessageTag[] {
  return MESSAGE_TAGS.filter((tag) => !tag.events || tag.events.some((event) => events.includes(event)));
}
