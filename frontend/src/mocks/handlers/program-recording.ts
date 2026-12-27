import { type HttpHandler, HttpResponse, http } from "msw";
import type { ProgramRecording, ProgramRecordingSettings, ProgramRecordingStatus } from "@/types/program-recording";

const INITIAL: ProgramRecordingStatus = {
  enabled: false,
  format: "mp3",
  bitrate_kbps: 128,
  segment_minutes: 60,
  keep_days: 7,
  max_gb: 10,
  state: "off",
  error: null,
  used_bytes: 0,
};

let status = INITIAL;
let recordings: ProgramRecording[] = [];

export function resetProgramRecordingState() {
  status = INITIAL;
  recordings = [];
}

export function seedProgramRecording(seeded: Partial<ProgramRecordingStatus>, ...files: ProgramRecording[]) {
  status = { ...status, ...seeded };
  recordings = files;
}

export const programRecordingHandlers: HttpHandler[] = [
  http.get("/api/stations/:id/program-recording", () => HttpResponse.json(status)),

  http.put("/api/stations/:id/program-recording", async ({ request }) => {
    const settings = (await request.json()) as ProgramRecordingSettings;
    status = { ...status, ...settings, state: settings.enabled ? "starting" : "off", error: null };
    return HttpResponse.json(status);
  }),

  http.get("/api/stations/:id/program-recordings", ({ request }) => {
    const query = new URL(request.url).searchParams;
    const page = Number(query.get("page") ?? 1);
    const perPage = Number(query.get("per_page") ?? 50);
    const day = query.get("day");
    const found = recordings.filter((file) => !day || file.started_at.startsWith(day));
    return HttpResponse.json({
      recordings: found.slice((page - 1) * perPage, page * perPage),
      total: found.length,
      page,
      per_page: perPage,
    });
  }),

  http.delete("/api/stations/:id/program-recordings/:recordingId", ({ params }) => {
    recordings = recordings.filter((file) => file.id !== params.recordingId);
    return new HttpResponse(null, { status: 204 });
  }),
];
