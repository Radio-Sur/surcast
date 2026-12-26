import { type HttpHandler, HttpResponse, http } from "msw";
import type { StationStereoTool, StereoToolSoftware } from "@/types/stereo-tool";

const NO_SOFTWARE: StereoToolSoftware = { installed: false, version: null, has_license_key: false, error: null };
const NO_STATION: Omit<StationStereoTool, "installed"> = {
  enabled: false,
  preset_name: null,
  state: "off",
  error: null,
  delay_ms: null,
};

let software = NO_SOFTWARE;
let station = NO_STATION;

export function resetStereoToolState() {
  software = NO_SOFTWARE;
  station = NO_STATION;
}

export function seedStereoTool(seeded: {
  software?: Partial<StereoToolSoftware>;
  station?: Partial<Omit<StationStereoTool, "installed">>;
}) {
  software = { ...software, ...seeded.software };
  station = { ...station, ...seeded.station };
}

const refused = (code: string) => HttpResponse.json({ code, error: code }, { status: 400 });
const stationResponse = () => HttpResponse.json({ ...station, installed: software.installed });

export const stereoToolHandlers: HttpHandler[] = [
  http.get("/api/admin/stereo-tool", () => HttpResponse.json(software)),

  http.put("/api/admin/stereo-tool", async ({ request }) => {
    const { license_key } = (await request.json()) as { license_key: string };
    if (license_key && !/^<.*>$/.test(license_key)) return refused("STEREO_TOOL_KEY_INVALID");
    software = { ...software, has_license_key: license_key !== "", error: null };
    return HttpResponse.json(software);
  }),

  http.post("/api/admin/stereo-tool/software", () => {
    software = { ...software, installed: true, version: "11.08" };
    return HttpResponse.json(software);
  }),

  http.delete("/api/admin/stereo-tool/software", () => {
    software = { ...software, installed: false, version: null };
    return new HttpResponse(null, { status: 204 });
  }),

  http.get("/api/stations/:id/stereo-tool", stationResponse),

  http.put("/api/stations/:id/stereo-tool", async ({ request }) => {
    const { enabled } = (await request.json()) as { enabled: boolean };
    station = { ...station, enabled, error: null, state: enabled ? "starting" : "off" };
    return stationResponse();
  }),

  http.put("/api/stations/:id/stereo-tool/preset", ({ request }) => {
    // The content of files does not arrive here.
    const name = new URL(request.url).searchParams.get("file_name");
    if (!name?.endsWith(".sts")) return refused("STEREO_TOOL_PRESET_INVALID");
    station = { ...station, preset_name: name };
    return stationResponse();
  }),

  http.delete("/api/stations/:id/stereo-tool/preset", () => {
    station = { ...station, preset_name: null };
    return new HttpResponse(null, { status: 204 });
  }),
];
