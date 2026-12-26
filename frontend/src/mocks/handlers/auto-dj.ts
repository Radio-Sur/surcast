import { HttpResponse, http } from "msw";
import { fakeAutoFill, fakeClock, fakeRotation } from "@/mocks/data";
import type { AutoFillConfig, AutoFillPlaylistEntry } from "@/types";
import type { Clock, Rotation, SaveClock, SaveRotation } from "@/types/auto-dj";

let config = fakeAutoFill();
let clocks: Clock[] = [];
let rotations: Rotation[] = [];

export function resetAutoDjState() {
  config = fakeAutoFill();
  clocks = [];
  rotations = [];
}

export function seedAutoFill(seeded: Partial<AutoFillConfig>) {
  config = fakeAutoFill(seeded);
}

export function seedClocks(...seeded: Clock[]) {
  clocks = seeded;
}

export function seedRotations(...seeded: Rotation[]) {
  rotations = seeded;
}

const failure = (code: string, status: number) => HttpResponse.json({ code, error: code }, { status });

/** All stations share one state; a test shows only one of them. */
export const autoDjHandlers = [
  http.get("/api/stations/:id/auto-fill", () => HttpResponse.json(config)),

  http.put("/api/stations/:id/auto-fill", async ({ request }) => {
    const next = { ...config, ...((await request.json()) as Partial<AutoFillConfig>) };
    if (next.source_type !== "clock") next.clock_id = null;
    else if (!clocks.some(({ id }) => id === next.clock_id)) return failure("CLOCK_INVALID", 400);
    config = next;
    return HttpResponse.json(config);
  }),

  http.post("/api/stations/:id/auto-fill/trigger", () => HttpResponse.json({ status: "ok" })),

  http.post("/api/stations/:id/auto-fill/playlists", async ({ request }) => {
    const { playlist_id, weight = 1 } = (await request.json()) as { playlist_id: string; weight?: number };
    const entry: AutoFillPlaylistEntry = {
      id: `entry-${playlist_id}`,
      playlist_id,
      playlist_name: `Playlist ${playlist_id}`,
      weight,
    };
    config = { ...config, weighted_playlists: [...config.weighted_playlists, entry] };
    return HttpResponse.json(entry, { status: 201 });
  }),

  http.put("/api/stations/:id/auto-fill/playlists/:entryId", async ({ params, request }) => {
    const { weight } = (await request.json()) as { weight: number };
    const weighted_playlists = config.weighted_playlists.map((entry) =>
      entry.id === params.entryId ? { ...entry, weight } : entry,
    );
    config = { ...config, weighted_playlists };
    return HttpResponse.json(weighted_playlists.find(({ id }) => id === params.entryId));
  }),

  http.delete("/api/stations/:id/auto-fill/playlists/:entryId", ({ params }) => {
    config = {
      ...config,
      weighted_playlists: config.weighted_playlists.filter(({ id }) => id !== params.entryId),
    };
    return new HttpResponse(null, { status: 204 });
  }),

  http.get("/api/stations/:id/clocks", () => HttpResponse.json(clocks)),

  http.post("/api/stations/:id/clocks", async ({ params, request }) => {
    const clock = savedClock((await request.json()) as SaveClock, { station_id: params.id as string });
    if (clocks.some(({ name }) => name === clock.name)) return failure("CLOCK_NAME_TAKEN", 409);
    clocks = [...clocks, clock];
    return HttpResponse.json(clock, { status: 201 });
  }),

  http.put("/api/stations/:id/clocks/:clockId", async ({ params, request }) => {
    const current = clocks.find(({ id }) => id === params.clockId);
    if (!current) return failure("NOT_FOUND", 404);
    const clock = savedClock((await request.json()) as SaveClock, current);
    clocks = clocks.map((other) => (other.id === clock.id ? clock : other));
    return HttpResponse.json(clock);
  }),

  http.delete("/api/stations/:id/clocks/:clockId", ({ params }) => {
    if (config.clock_id === params.clockId) return failure("CLOCK_IN_USE", 409);
    clocks = clocks.filter(({ id }) => id !== params.clockId);
    return new HttpResponse(null, { status: 204 });
  }),

  http.get("/api/stations/:id/rotations", () => HttpResponse.json(rotations)),

  http.post("/api/stations/:id/rotations", async ({ params, request }) => {
    const rotation = fakeRotation({
      ...((await request.json()) as SaveRotation),
      station_id: params.id as string,
      position: rotations.length,
    });
    rotations = [...rotations, rotation];
    return HttpResponse.json(rotation, { status: 201 });
  }),

  http.put("/api/stations/:id/rotations/order", async ({ request }) => {
    const { rotation_ids } = (await request.json()) as { rotation_ids: string[] };
    rotations = rotation_ids.flatMap((wanted) => rotations.filter(({ id }) => id === wanted));
    return HttpResponse.json(rotations);
  }),

  http.put("/api/stations/:id/rotations/:rotationId", async ({ params, request }) => {
    const current = rotations.find(({ id }) => id === params.rotationId);
    if (!current) return failure("NOT_FOUND", 404);
    const rotation = { ...current, ...((await request.json()) as SaveRotation) };
    rotations = rotations.map((other) => (other.id === rotation.id ? rotation : other));
    return HttpResponse.json(rotation);
  }),

  http.delete("/api/stations/:id/rotations/:rotationId", ({ params }) => {
    rotations = rotations.filter(({ id }) => id !== params.rotationId);
    return new HttpResponse(null, { status: 204 });
  }),
];

function savedClock({ name, items }: SaveClock, current: Partial<Clock>): Clock {
  return fakeClock({
    ...current,
    name,
    items: items.map((item, index) => ({
      ...item,
      id: `item-${index}`,
      playlist_name: item.playlist_id && `Playlist ${item.playlist_id}`,
      jingle_set_name: item.jingle_set_id && `Set ${item.jingle_set_id}`,
    })),
  });
}
