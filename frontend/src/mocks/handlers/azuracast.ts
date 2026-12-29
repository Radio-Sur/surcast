import { HttpResponse, http } from "msw";
import type {
  AzuracastArchive,
  AzuracastContents,
  AzuracastCounts,
  AzuracastProgress,
  AzuracastReport,
  AzuracastStatus,
} from "@/types/azuracast";

const initialStatus: AzuracastStatus = {
  directory: "/data/backups/azuracast",
  free_bytes: 50 * 1024 ** 3,
  archives: [],
  running: null,
  last_import: null,
};

let status = initialStatus;

export function resetAzuracastState() {
  status = initialStatus;
}

export function seedAzuracast(changes: Partial<AzuracastStatus>) {
  status = { ...status, ...changes };
}

export function fakeArchive(overrides: Partial<AzuracastArchive> = {}): AzuracastArchive {
  return {
    file_name: "azuracast.zip",
    bytes: 5 * 1024 ** 3,
    modified_at: "2026-03-02T03:00:00Z",
    state: "ready",
    error: null,
    error_code: null,
    ...overrides,
  };
}

export function fakeProgress(overrides: Partial<AzuracastProgress> = {}): AzuracastProgress {
  return {
    id: "import-1",
    file_name: "azuracast.zip",
    started_at: "2026-03-02T04:00:00Z",
    phase: "reading",
    done: 0,
    total: 0,
    current: null,
    cancelling: false,
    ...overrides,
  };
}

const NO_COUNTS: AzuracastCounts = {
  songs: 0,
  known_songs: 0,
  playlists: 0,
  jingles: 0,
  program: 0,
  mounts: 0,
  streamers: 0,
  recordings: 0,
  webhooks: 0,
  accounts: 0,
  roles: 0,
  history: 0,
  listeners: 0,
};

export function fakeReport({
  counts,
  ...overrides
}: Partial<Omit<AzuracastReport, "counts">> & { counts?: Partial<AzuracastCounts> } = {}): AzuracastReport {
  return {
    id: "import-1",
    file_name: "azuracast.zip",
    state: "completed",
    error: null,
    error_code: null,
    started_at: "2026-03-02T04:00:00Z",
    finished_at: "2026-03-02T05:00:00Z",
    counts: { ...NO_COUNTS, ...counts },
    stations: [],
    notices: [],
    ...overrides,
  };
}

const CONTENTS: AzuracastContents = { accounts: 2, roles: 1, stations: [] };

const refuse = (code: string, status: number) => HttpResponse.json({ code, error: code }, { status });
const find = (name: unknown) => status.archives.find((archive) => archive.file_name === name);

export const azuracastHandlers = [
  http.get("/api/admin/azuracast", () => HttpResponse.json(status)),

  http.post("/api/admin/azuracast/upload", ({ request }) => {
    const archive = fakeArchive({
      file_name: new URL(request.url).searchParams.get("file_name") ?? "",
      state: "reading",
    });
    seedAzuracast({ archives: [archive, ...status.archives] });
    return HttpResponse.json(archive, { status: 201 });
  }),

  http.post("/api/admin/azuracast/cancel", () => {
    if (status.running) seedAzuracast({ running: { ...status.running, cancelling: true } });
    return new HttpResponse(null, { status: 204 });
  }),

  http.get("/api/admin/azuracast/:name/contents", ({ params }) => {
    const archive = find(params.name);
    if (!archive) return refuse("AZURACAST_NOT_FOUND", 404);
    return archive.state === "ready" ? HttpResponse.json(CONTENTS) : refuse("AZURACAST_NOT_READY", 409);
  }),

  http.post("/api/admin/azuracast/:name/import", ({ params }) => {
    const archive = find(params.name);
    if (!archive) return refuse("AZURACAST_NOT_FOUND", 404);
    if (status.running) return refuse("AZURACAST_RUNNING", 409);
    const running = fakeProgress({ file_name: archive.file_name });
    seedAzuracast({ running });
    return HttpResponse.json({ id: running.id }, { status: 202 });
  }),

  http.delete("/api/admin/azuracast/:name", ({ params }) => {
    if (!find(params.name)) return refuse("AZURACAST_NOT_FOUND", 404);
    seedAzuracast({ archives: status.archives.filter((archive) => archive.file_name !== params.name) });
    return new HttpResponse(null, { status: 204 });
  }),
];
