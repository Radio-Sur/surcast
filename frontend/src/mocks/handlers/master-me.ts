import { type HttpHandler, HttpResponse, http } from "msw";
import type { MasterMeCatalog, MasterMeParameter, MasterMeSettings, StationMasterMe } from "@/types/master-me";

const parameter = (name: string, overrides: Partial<MasterMeParameter>): MasterMeParameter => ({
  name,
  unit: "",
  min: 0,
  max: 1,
  step: 1,
  is_switch: false,
  is_logarithmic: false,
  ...overrides,
});

/** One or two parameters of some modules. */
const CATALOG: MasterMeCatalog = {
  version: "1.3.1",
  parameters: [
    parameter("target", { unit: "dB", min: -50, max: -2 }),
    parameter("mono", { is_switch: true }),
    parameter("gate_bypass", { is_switch: true }),
    parameter("gate_threshold", { unit: "dB", min: -90, max: 0 }),
    parameter("eq_bypass", { is_switch: true }),
    parameter("eq_side_freq", { unit: "Hz", min: 200, max: 5000, is_logarithmic: true }),
    parameter("leveler_bypass", { is_switch: true }),
    parameter("leveler_speed", { unit: "%", max: 100 }),
    parameter("mscomp_bypass", { is_switch: true }),
    parameter("mscomp_low_attack", { unit: "ms", max: 100, step: 0.1 }),
    parameter("mscomp_low_crossover", { unit: "Hz", min: 20, max: 4000, is_logarithmic: true }),
    parameter("mscomp_high_attack", { unit: "ms", max: 100, step: 0.1 }),
    parameter("mscomp_high_crossover", { unit: "Hz", min: 5000, max: 20000, is_logarithmic: true }),
    parameter("mscomp_new_knob", { unit: "dB", max: 6 }),
  ],
  presets: [
    { id: "music_general", target: -16, speed: 20 },
    { id: "speech_general", target: -16, speed: 50 },
    { id: "youtube", target: -14, speed: 50 },
  ].map(({ id, target, speed }) => ({
    id,
    values: {
      target,
      mono: 0,
      gate_bypass: 1,
      gate_threshold: -90,
      eq_bypass: 0,
      eq_side_freq: 1000,
      leveler_bypass: 0,
      leveler_speed: speed,
      mscomp_bypass: 0,
      mscomp_low_attack: 15,
      mscomp_low_crossover: 60,
      mscomp_high_attack: 8,
      mscomp_high_crossover: 8000,
      mscomp_new_knob: 1,
    },
  })),
};

const OFF: StationMasterMe = {
  enabled: false,
  preset: "music_general",
  settings: {},
  target: -16,
  state: "off",
  error: null,
  levels: null,
  meters: null,
};

let station = OFF;

export function resetMasterMeState() {
  station = OFF;
}

export function seedMasterMe(seeded: Partial<StationMasterMe>) {
  station = { ...station, ...seeded };
}

export const masterMeHandlers: HttpHandler[] = [
  http.get("/api/master-me", () => HttpResponse.json(CATALOG)),

  http.get("/api/stations/:id/master-me", () => HttpResponse.json(station)),

  http.put("/api/stations/:id/master-me", async ({ request }) => {
    station = { ...station, ...((await request.json()) as MasterMeSettings) };
    return HttpResponse.json(station);
  }),
];
