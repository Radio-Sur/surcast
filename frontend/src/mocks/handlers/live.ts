import { HttpResponse, http } from "msw";
import { fakeStreamer } from "@/mocks/data";
import type { Broadcast, LiveSettings, SaveLiveSettings, SaveStreamer, Streamer, Tracklist } from "@/types/live";

const initialSettings: LiveSettings = {
  enabled: false,
  buffer_ms: 1000,
  transition_before: true,
  transition_before_ms: 3000,
  transition_after: true,
  transition_after_ms: 3000,
  record: false,
  record_format: "mp3",
  record_bitrate_kbps: 192,
  dj_jingles: true,
  connection: { port: 8005, mount: "/test-station" },
};

let settings = initialSettings;
let streamers: Streamer[] = [];
let broadcasts: Broadcast[] = [];
let tracklists: Record<string, Tracklist> = {};

export function resetLiveState() {
  settings = initialSettings;
  streamers = [];
  broadcasts = [];
  tracklists = {};
}

export function seedStreamers(...seeded: Streamer[]) {
  streamers = seeded;
}

export function seedBroadcasts(...seeded: Broadcast[]) {
  broadcasts = seeded;
}

export function seedTracklist(broadcastId: string, tracklist: Tracklist) {
  tracklists[broadcastId] = tracklist;
}

const taken = () => HttpResponse.json({ code: "STREAMER_USERNAME_TAKEN", error: "taken" }, { status: 409 });

export const liveHandlers = [
  http.get("/api/stations/:id/live/settings", () => HttpResponse.json(settings)),

  http.put("/api/stations/:id/live/settings", async ({ request }) => {
    settings = { ...((await request.json()) as SaveLiveSettings), connection: settings.connection };
    return HttpResponse.json(settings);
  }),

  http.post("/api/stations/:id/live/disconnect", () => new HttpResponse(null, { status: 204 })),

  http.get("/api/stations/:id/streamers", () => HttpResponse.json(streamers)),

  http.post("/api/stations/:id/streamers", async ({ request }) => {
    const { password: _password, ...data } = (await request.json()) as SaveStreamer;
    if (streamers.some((s) => s.username === data.username)) return taken();
    const streamer = fakeStreamer(data);
    streamers = [...streamers, streamer];
    return HttpResponse.json(streamer, { status: 201 });
  }),

  http.put("/api/stations/:id/streamers/:streamerId", async ({ params, request }) => {
    const { password: _password, ...data } = (await request.json()) as SaveStreamer;
    const current = streamers.find((s) => s.id === params.streamerId);
    if (!current) return HttpResponse.json({ code: "NOT_FOUND", error: "Not found" }, { status: 404 });
    if (streamers.some((s) => s !== current && s.username === data.username)) return taken();
    const updated = { ...current, ...data };
    streamers = streamers.map((s) => (s === current ? updated : s));
    return HttpResponse.json(updated);
  }),

  http.delete("/api/stations/:id/streamers/:streamerId", ({ params }) => {
    streamers = streamers.filter((s) => s.id !== params.streamerId);
    return new HttpResponse(null, { status: 204 });
  }),

  http.get("/api/stations/:id/broadcasts", ({ request }) => {
    const query = new URL(request.url).searchParams;
    const page = Number(query.get("page") ?? 1);
    const perPage = Number(query.get("per_page") ?? 20);
    const streamer = query.get("streamer_id");
    const kind = query.get("kind");
    const found = broadcasts.filter((b) => (!streamer || b.streamer_id === streamer) && (!kind || b.kind === kind));
    return HttpResponse.json({
      broadcasts: found.slice((page - 1) * perPage, page * perPage),
      total: found.length,
      page,
      per_page: perPage,
    });
  }),

  http.get("/api/stations/:id/broadcasts/:broadcastId/tracklist", ({ params }) => {
    const tracklist = tracklists[params.broadcastId as string];
    return tracklist
      ? HttpResponse.json(tracklist)
      : HttpResponse.json({ code: "TRACKLIST_NOT_KEPT", error: "No track list" }, { status: 404 });
  }),

  http.delete("/api/stations/:id/broadcasts/:broadcastId/recording", ({ params }) => {
    broadcasts = broadcasts.map((b) => (b.id === params.broadcastId ? { ...b, recording: null } : b));
    return new HttpResponse(null, { status: 204 });
  }),
];
