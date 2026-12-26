import { HttpResponse, http } from "msw";
import { fakeMount } from "@/mocks/data";
import type { FormatOption, Mount, SaveMount } from "@/types/mounts";

const FORMATS: FormatOption[] = [
  {
    format: "mp3",
    bitrates: [32, 48, 64, 96, 128, 160, 192, 224, 256, 320],
    sample_rates: [44100, 48000],
    supports_metadata: true,
  },
  {
    format: "aac",
    bitrates: [32, 48, 64, 96, 128, 160, 192, 256],
    sample_rates: [44100, 48000],
    supports_metadata: true,
  },
  {
    format: "vorbis",
    bitrates: [64, 80, 96, 128, 160, 192, 224, 256, 320],
    sample_rates: [44100, 48000],
    supports_metadata: false,
  },
  {
    format: "opus",
    bitrates: [24, 32, 48, 64, 96, 128, 160, 192, 256],
    sample_rates: [48000],
    supports_metadata: false,
  },
  { format: "flac", bitrates: [], sample_rates: [44100, 48000], supports_metadata: false },
];

let mounts: Mount[] = [];

export function resetMountsState() {
  mounts = [];
}

export function seedMounts(...seeded: Mount[]) {
  mounts = seeded;
}

const refused = (code: string, status: number) => HttpResponse.json({ code, error: code }, { status });

/** Exactly one mount is the default. */
function store(mount: Mount) {
  const others = mounts
    .filter((m) => m.id !== mount.id)
    .map((m) => (mount.is_default ? { ...m, is_default: false } : m));
  mounts = [...others, mount].sort((a, b) => a.position - b.position);
}

export const mountsHandlers = [
  http.get("/api/stations/:id/mounts", () => HttpResponse.json(mounts)),

  http.get("/api/stations/:id/mounts/formats", () => HttpResponse.json(FORMATS)),

  http.post("/api/stations/:id/mounts", async ({ params, request }) => {
    const body = (await request.json()) as SaveMount;
    if (mounts.some((m) => m.path === body.path)) return refused("MOUNT_IN_USE", 409);
    const mount = fakeMount({
      ...body,
      station_id: params.id as string,
      position: mounts.length,
      status: null,
      listeners: null,
    });
    store(mount);
    return HttpResponse.json(mount, { status: 201 });
  }),

  http.put("/api/stations/:id/mounts/:mountId", async ({ params, request }) => {
    const mount = mounts.find((m) => m.id === params.mountId);
    if (!mount) return refused("NOT_FOUND", 404);
    const updated = { ...mount, ...((await request.json()) as Partial<SaveMount>) };
    if (updated.is_default ? !updated.enabled : mount.is_default) return refused("MOUNT_DEFAULT_REQUIRED", 409);
    store(updated);
    return HttpResponse.json(updated);
  }),

  http.delete("/api/stations/:id/mounts/:mountId", ({ params }) => {
    if (mounts.find((m) => m.id === params.mountId)?.is_default) return refused("MOUNT_DEFAULT_REQUIRED", 409);
    mounts = mounts.filter((m) => m.id !== params.mountId);
    return new HttpResponse(null, { status: 204 });
  }),
];
