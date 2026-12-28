import { HttpResponse, http } from "msw";
import type {
  HistoryEntry,
  ListenersReport,
  PaginatedHistory,
  StorageUsage,
  SystemSettings,
  TopReport,
} from "@/types/stats";

export function fakeHistoryEntry(overrides?: Partial<HistoryEntry>): HistoryEntry {
  return {
    id: 1,
    kind: "song",
    song_id: "song-1",
    broadcast_id: null,
    title: "Test Song",
    artist: "Test Artist",
    artists: ["Test Artist"],
    album: "Test Album",
    playlist_name: "Test Playlist",
    started_at: "2026-01-01T12:00:00Z",
    ended_at: "2026-01-01T12:03:00Z",
    listeners_start: 12,
    listeners_end: 15,
    ...overrides,
  };
}

export const statsHandlers = [
  http.get("/api/stations/:id/history", ({ request }) => {
    const query = new URL(request.url).searchParams;
    return HttpResponse.json({
      entries: [fakeHistoryEntry()],
      total: 1,
      page: Number(query.get("page") ?? 1),
      per_page: Number(query.get("per_page") ?? 50),
    } satisfies PaginatedHistory);
  }),

  http.get("/api/stations/:id/history/export", () =>
    HttpResponse.text("\ufeffstarted_at,title\r\n2026-01-01T12:00:00Z,Test Song\r\n", {
      headers: { "Content-Type": "text/csv; charset=utf-8" },
    }),
  ),

  http.get("/api/stations/:id/reports/top", () =>
    HttpResponse.json({
      songs: [
        {
          song_id: "song-1",
          title: "Test Song",
          artist: "Test Artist",
          artists: ["Test Artist"],
          plays: 4,
          avg_listeners: 12.5,
          avg_change: 1,
        },
      ],
      artists: [{ artist: "Test Artist", plays: 4 }],
    } satisfies TopReport),
  ),

  http.get("/api/stations/:id/reports/listeners", () =>
    HttpResponse.json({
      unique: 40,
      sessions: 55,
      avg_seconds: 1500,
      peak: 24,
      players: [{ name: "VLC", sessions: 30 }],
      mounts: [{ mount_id: "mount-1", path: "/radio.mp3", sessions: 55 }],
    } satisfies ListenersReport),
  ),

  http.get("/api/admin/settings", () =>
    HttpResponse.json({
      play_history_days: 365,
      listener_stats_days: 90,
      recordings_days: 0,
      audit_log_days: 365,
      log_days: 14,
    } satisfies SystemSettings),
  ),

  http.put("/api/admin/settings", async ({ request }) => HttpResponse.json((await request.json()) as SystemSettings)),

  http.get("/api/admin/settings/usage", () =>
    HttpResponse.json({
      play_history: { rows: 1200, bytes: 2 * 1024 ** 2 },
      listener_stats: { rows: 1, bytes: 8192 },
      recordings: { files: 3, bytes: 1.5 * 1024 ** 3 },
      audit_log: { rows: 40, bytes: 16_384 },
      logs: { files: 5, bytes: 3 * 1024 ** 2 },
    } satisfies StorageUsage),
  ),
];
