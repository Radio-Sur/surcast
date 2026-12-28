import { httpClient } from "@/lib/api";
import type { HttpClient } from "@/lib/http-client";
import type {
  LiveSettings,
  PaginatedBroadcasts,
  SaveLiveSettings,
  SaveStreamer,
  ShowKind,
  Streamer,
  Tracklist,
} from "@/types/live";

export interface BroadcastsQuery {
  page: number;
  per_page: number;
  streamer_id?: string;
  kind?: ShowKind;
}

export function createLiveService(client: HttpClient) {
  return {
    settings: (stationId: string) => client.get<LiveSettings>(`/stations/${stationId}/live/settings`),
    saveSettings: (stationId: string, data: SaveLiveSettings) =>
      client.put<LiveSettings>(`/stations/${stationId}/live/settings`, data),
    disconnect: (stationId: string) => client.post<void>(`/stations/${stationId}/live/disconnect`),
    streamers: (stationId: string) => client.get<Streamer[]>(`/stations/${stationId}/streamers`),
    createStreamer: (stationId: string, data: SaveStreamer) =>
      client.post<Streamer>(`/stations/${stationId}/streamers`, data),
    updateStreamer: (stationId: string, id: string, data: SaveStreamer) =>
      client.put<Streamer>(`/stations/${stationId}/streamers/${id}`, data),
    deleteStreamer: (stationId: string, id: string) => client.delete(`/stations/${stationId}/streamers/${id}`),
    broadcasts: (stationId: string, { page, per_page, streamer_id, kind }: BroadcastsQuery) => {
      const query = new URLSearchParams({ page: String(page), per_page: String(per_page) });
      if (streamer_id) query.set("streamer_id", streamer_id);
      if (kind) query.set("kind", kind);
      return client.get<PaginatedBroadcasts>(`/stations/${stationId}/broadcasts?${query}`);
    },
    deleteRecording: (stationId: string, broadcastId: string) =>
      client.delete(`/stations/${stationId}/broadcasts/${broadcastId}/recording`),
    tracklist: (stationId: string, broadcastId: string) =>
      client.get<Tracklist>(`/stations/${stationId}/broadcasts/${broadcastId}/tracklist`),
  };
}

export const liveService = createLiveService(httpClient);

/** Address of a recording for `<audio>` and links, which cannot send headers. */
export function recordingUrl(stationId: string, broadcastId: string, token: string | null, download = false) {
  const query = new URLSearchParams({ token: token ?? "" });
  if (download) query.set("download", "1");
  return `/api/stations/${stationId}/broadcasts/${broadcastId}/recording?${query}`;
}

/** Address of a track list with its covers, as a ZIP. */
export function tracklistZipUrl(stationId: string, broadcastId: string, token: string | null) {
  const query = new URLSearchParams({ token: token ?? "" });
  return `/api/stations/${stationId}/broadcasts/${broadcastId}/tracklist/zip?${query}`;
}
