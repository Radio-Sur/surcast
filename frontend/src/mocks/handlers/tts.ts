import { HttpResponse, http } from "msw";
import { INSERTED } from "@/mocks/data";
import type {
  PythonAssist,
  PythonStatus,
  SaveTtsRule,
  SaveTtsSettings,
  SaveTtsTemplate,
  TtsConflictRequest,
  TtsPreviewRequest,
  TtsRule,
  TtsSettings,
  TtsTemplate,
} from "@/types/tts";

const CREATED_AT = "2026-01-01T00:00:00Z";
const LIVE_TAGS = [
  "time",
  "hour",
  "minute",
  "date",
  "day",
  "month",
  "year",
  "weekday",
  "listeners",
  "upcoming",
] as const;

const initialSettings: TtsSettings = {
  retention_hours: 24,
  script_timeout_seconds: 30,
  providers: [
    { provider: "elevenlabs", enabled: false, has_api_key: true, voice: "", model: "eleven_multilingual_v2" },
    { provider: "edge", enabled: true, has_api_key: false, voice: "", model: "" },
    { provider: "gtts", enabled: true, has_api_key: false, voice: "", model: "" },
  ],
};

const initialPython: PythonStatus = {
  state: "ready",
  python_version: "3.13.1",
  packages: [
    { name: "requests", version: "2.32.3", builtin: true, requested: false },
    { name: "urllib3", version: "2.3.0", builtin: false, requested: false },
  ],
  error: null,
};

let nextId = 1;
let settings = initialSettings;
let python = initialPython;
/** Status after the running pip job; served from the second poll on. */
let pythonResult: PythonStatus | null = null;
const templates = new Map<string, TtsTemplate>();
const rules = new Map<string, TtsRule>();

export function resetTtsState() {
  nextId = 1;
  settings = initialSettings;
  python = initialPython;
  pythonResult = null;
  templates.clear();
  rules.clear();
}

export function seedTtsTemplate(overrides?: Partial<TtsTemplate>): TtsTemplate {
  const template: TtsTemplate = {
    id: `tts-template-${nextId++}`,
    name: "Test Template",
    kind: "handlebars",
    content: "{{next.title}}",
    language: "en-US",
    voices: {},
    created_at: CREATED_AT,
    updated_at: CREATED_AT,
    ...overrides,
  };
  templates.set(template.id, template);
  return template;
}

export function seedTtsRule(overrides?: Partial<TtsRule>): TtsRule {
  const rule: TtsRule = {
    id: `tts-rule-${nextId++}`,
    station_id: "1",
    template_id: "tts-template-1",
    name: "Test Rule",
    enabled: true,
    trigger: "song",
    placement: "before",
    playlist_id: null,
    match_title: "",
    match_artist: "",
    match_album: "",
    every_n: 1,
    every_minutes: 60,
    days: [],
    times: [],
    window_start: null,
    window_end: null,
    holiday_rule: "any",
    valid_from: null,
    valid_until: null,
    ...INSERTED,
    pregenerate: "none",
    pregenerate_songs: 5,
    created_at: CREATED_AT,
    updated_at: CREATED_AT,
    ...overrides,
  };
  rules.set(rule.id, rule);
  return rule;
}

export function seedPythonStatus(overrides: Partial<PythonStatus>) {
  python = { ...initialPython, ...overrides };
}

function notFound() {
  return HttpResponse.json({ error: "Not found", code: "NOT_FOUND" }, { status: 404 });
}

function conflict(code: string) {
  return HttpResponse.json({ error: "Conflict", code, category: "conflict" }, { status: 409 });
}

function startPythonJob(packages: PythonStatus["packages"]) {
  if (pythonResult) return conflict("TTS_PYTHON_BUSY");
  pythonResult = { ...initialPython, packages };
  python = { ...python, state: "installing", error: null };
  return new HttpResponse(null, { status: 202 });
}

export const ttsHandlers = [
  http.get("/api/admin/tts/settings", () => HttpResponse.json(settings)),

  http.put("/api/admin/tts/settings", async ({ request }) => {
    const body = (await request.json()) as SaveTtsSettings;
    const stored = new Map(settings.providers.map((p) => [p.provider, p.has_api_key]));
    settings = {
      ...body,
      providers: body.providers.map(({ api_key, ...provider }) => ({
        ...provider,
        has_api_key: api_key === undefined ? stored.get(provider.provider) === true : api_key !== "",
      })),
    };
    return HttpResponse.json(settings);
  }),

  http.get("/api/admin/tts/voices/:provider", ({ params }) =>
    HttpResponse.json([
      { id: `${params.provider}-en`, name: "Emma", language: "en-US" },
      { id: `${params.provider}-pl`, name: "Zofia", language: "pl-PL" },
    ]),
  ),

  http.get("/api/admin/tts/templates", () =>
    HttpResponse.json(Array.from(templates.values()).sort((a, b) => a.name.localeCompare(b.name))),
  ),

  http.post("/api/admin/tts/templates", async ({ request }) =>
    HttpResponse.json(seedTtsTemplate((await request.json()) as SaveTtsTemplate), { status: 201 }),
  ),

  http.put("/api/admin/tts/templates/:id", async ({ params, request }) => {
    const existing = templates.get(params.id as string);
    if (!existing) return notFound();
    const updated = { ...existing, ...((await request.json()) as SaveTtsTemplate) };
    templates.set(updated.id, updated);
    return HttpResponse.json(updated);
  }),

  http.delete("/api/admin/tts/templates/:id", ({ params }) => {
    if (Array.from(rules.values()).some((rule) => rule.template_id === params.id))
      return conflict("TTS_TEMPLATE_IN_USE");
    templates.delete(params.id as string);
    return new HttpResponse(null, { status: 204 });
  }),

  http.post("/api/admin/tts/preview", async ({ request }) => {
    const body = (await request.json()) as TtsPreviewRequest;
    return HttpResponse.json({
      text: "Sample announcement",
      error: null,
      provider: body.synthesize ? "edge" : null,
      audio: body.synthesize ? "data:audio/mpeg;base64,SUQz" : null,
      failures: [],
    });
  }),

  http.post("/api/admin/tts/conflicts", async ({ request }) => {
    const body = (await request.json()) as TtsConflictRequest;
    const template = templates.get(body.template_id);
    if (!template) return notFound();
    if (body.pregenerate === "none") return HttpResponse.json({ conflicts: [] });
    const conflicts: string[] = [];
    if (template.kind === "python") conflicts.push("python");
    else conflicts.push(...LIVE_TAGS.filter((tag) => new RegExp(`\\{\\{[^}]*\\b${tag}\\b`).test(template.content)));
    if (body.trigger === "schedule" || body.trigger === "interval") conflicts.push("schedule");
    if (body.pregenerate === "playlist" && !body.playlist_id) conflicts.push("playlist");
    return HttpResponse.json({ conflicts });
  }),

  http.get("/api/admin/tts/python", () => {
    const current = python;
    if (pythonResult) {
      python = pythonResult;
      pythonResult = null;
    }
    return HttpResponse.json(current);
  }),

  http.post("/api/admin/tts/python/setup", () => startPythonJob(initialPython.packages)),

  http.post("/api/admin/tts/python/packages", async ({ request }) => {
    const { requirement } = (await request.json()) as { requirement: string };
    const name = /^[A-Za-z0-9._-]+/.exec(requirement)?.[0];
    if (!name) return HttpResponse.json({ error: "Invalid", code: "TTS_PACKAGE_INVALID" }, { status: 400 });
    return startPythonJob([
      ...python.packages.filter((p) => p.name !== name),
      { name, version: "6.0.11", builtin: false, requested: true },
    ]);
  }),

  http.delete("/api/admin/tts/python/packages/:name", ({ params }) => {
    const existing = python.packages.find((p) => p.name === params.name);
    if (existing?.builtin) return conflict("TTS_PACKAGE_BUILTIN");
    return startPythonJob(python.packages.filter((p) => p !== existing));
  }),

  http.post("/api/admin/tts/python/assist", () =>
    HttpResponse.json({
      available: python.state === "ready",
      items: [],
      hover: null,
      signatures: [],
      active_parameter: 0,
      problems: [],
    } satisfies PythonAssist),
  ),

  http.get("/api/stations/:stationId/tts/rules", ({ params }) =>
    HttpResponse.json(Array.from(rules.values()).filter((rule) => rule.station_id === params.stationId)),
  ),

  http.post("/api/stations/:stationId/tts/rules", async ({ params, request }) =>
    HttpResponse.json(
      seedTtsRule({ ...((await request.json()) as SaveTtsRule), station_id: params.stationId as string }),
      { status: 201 },
    ),
  ),

  http.put("/api/stations/:stationId/tts/rules/:ruleId", async ({ params, request }) => {
    const existing = rules.get(params.ruleId as string);
    if (!existing) return notFound();
    const updated = { ...existing, ...((await request.json()) as SaveTtsRule) };
    rules.set(updated.id, updated);
    return HttpResponse.json(updated);
  }),

  http.delete("/api/stations/:stationId/tts/rules/:ruleId", ({ params }) => {
    rules.delete(params.ruleId as string);
    return new HttpResponse(null, { status: 204 });
  }),

  http.get("/api/stations/:stationId/tts/templates", () =>
    HttpResponse.json(Array.from(templates.values(), ({ id, name, kind }) => ({ id, name, kind }))),
  ),

  http.post("/api/stations/:stationId/tts/blocks", () =>
    HttpResponse.json({ id: `tts-block-${nextId++}` }, { status: 201 }),
  ),

  http.post("/api/stations/:stationId/tts/blocks/:itemId/regenerate", () => new HttpResponse(null, { status: 202 })),
];
