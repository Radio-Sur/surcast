import { type HttpHandler, HttpResponse, http } from "msw";
import type { EmergencyAudio } from "@/types/emergency";

const INITIAL: EmergencyAudio = { enabled: false, playlist_id: null, after_seconds: 10 };

let setting = INITIAL;

export function resetEmergencyState() {
  setting = INITIAL;
}

export function seedEmergency(seeded: Partial<EmergencyAudio>) {
  setting = { ...setting, ...seeded };
}

export const emergencyHandlers: HttpHandler[] = [
  http.get("/api/stations/:id/emergency", () => HttpResponse.json(setting)),

  http.put("/api/stations/:id/emergency", async ({ request }) => {
    setting = (await request.json()) as EmergencyAudio;
    return HttpResponse.json(setting);
  }),
];
