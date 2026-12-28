import { HttpResponse, http } from "msw";
import { INSERTED } from "@/mocks/data";
import type {
  Jingle,
  JingleRule,
  JingleSet,
  JingleUploadResult,
  QueueJingleRequest,
  SaveJingleRule,
  SaveJingleSet,
  UpdateJingle,
} from "@/types/jingles";

const CREATED_AT = "2026-01-01T00:00:00Z";

let nextId = 1;
let sets: JingleSet[] = [];
let rules: JingleRule[] = [];
let uploadAnswers: UploadAnswer[] = [];

export function resetJinglesState() {
  nextId = 1;
  sets = [];
  rules = [];
  uploadAnswers = [];
}

interface UploadAnswer {
  name: string;
  /** Error code. */
  refused?: string;
}

/** What happens to the next files, one per request. jsdom loses their names and contents on the way. */
export function seedJingleUploads(...answers: UploadAnswer[]) {
  uploadAnswers = answers;
}

export function fakeJingle(overrides?: Partial<Jingle>): Jingle {
  return {
    id: `jingle-${nextId++}`,
    set_id: "set-1",
    name: "Test Jingle",
    enabled: true,
    position: 0,
    file_size: 200_000,
    mime_type: "audio/mpeg",
    duration_ms: 5_000,
    loudness: -16,
    last_queued_at: null,
    valid_from: null,
    valid_until: null,
    created_at: CREATED_AT,
    ...overrides,
  };
}

export function seedJingleSet(overrides?: Partial<JingleSet>): JingleSet {
  const id = overrides?.id ?? `set-${nextId++}`;
  const set: JingleSet = {
    station_id: "1",
    name: "Test Set",
    playback_order: "shuffle",
    show_title: false,
    keep_in_recordings: false,
    created_at: CREATED_AT,
    updated_at: CREATED_AT,
    ...overrides,
    id,
    jingles: (overrides?.jingles ?? []).map((jingle, position) => ({ ...jingle, set_id: id, position })),
  };
  sets = [...sets, set];
  return set;
}

export function seedJingleRule(overrides?: Partial<JingleRule>): JingleRule {
  const rule: JingleRule = {
    id: `jingle-rule-${nextId++}`,
    station_id: "1",
    set_id: "set-1",
    name: "",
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
    created_at: CREATED_AT,
    updated_at: CREATED_AT,
    ...overrides,
  };
  rules = [...rules, rule];
  return rule;
}

const refuse = (status: number, code: string) => HttpResponse.json({ error: code, code }, { status });
const notFound = () => refuse(404, "NOT_FOUND");
const noContent = () => new HttpResponse(null, { status: 204 });
const jingles = () => sets.flatMap((set) => set.jingles);
const isNameTaken = (stationId: string, name: string, exceptId?: string) =>
  sets.some((set) => set.station_id === stationId && set.name === name && set.id !== exceptId);

function changeSet(id: string, change: (set: JingleSet) => JingleSet) {
  sets = sets.map((set) => (set.id === id ? change(set) : set));
  return sets.find((set) => set.id === id);
}

const BASE = "/api/stations/:stationId/jingles";

export const jinglesHandlers = [
  http.get(`${BASE}/sets`, ({ params }) =>
    HttpResponse.json(sets.filter((set) => set.station_id === params.stationId)),
  ),

  http.post(`${BASE}/sets`, async ({ params, request }) => {
    const body = (await request.json()) as SaveJingleSet;
    const stationId = params.stationId as string;
    if (isNameTaken(stationId, body.name)) return refuse(409, "JINGLE_SET_NAME_TAKEN");
    return HttpResponse.json(seedJingleSet({ ...body, station_id: stationId }), { status: 201 });
  }),

  http.put(`${BASE}/sets/:setId`, async ({ params, request }) => {
    const body = (await request.json()) as SaveJingleSet;
    const setId = params.setId as string;
    if (isNameTaken(params.stationId as string, body.name, setId)) return refuse(409, "JINGLE_SET_NAME_TAKEN");
    const updated = changeSet(setId, (set) => ({ ...set, ...body }));
    return updated ? HttpResponse.json(updated) : notFound();
  }),

  http.delete(`${BASE}/sets/:setId`, ({ params }) => {
    sets = sets.filter((set) => set.id !== params.setId);
    rules = rules.filter((rule) => rule.set_id !== params.setId);
    return noContent();
  }),

  http.post(`${BASE}/sets/:setId/jingles`, ({ params }) => {
    const { name, refused } = uploadAnswers.shift() ?? { name: "Uploaded Jingle" };
    const result: JingleUploadResult = { jingles: [], errors: [] };
    if (refused) result.errors.push({ file_name: name, code: refused });
    else {
      changeSet(params.setId as string, (set) => {
        result.jingles.push(fakeJingle({ set_id: set.id, name, position: set.jingles.length }));
        return { ...set, jingles: [...set.jingles, ...result.jingles] };
      });
    }
    return HttpResponse.json(result, { status: 201 });
  }),

  http.put(`${BASE}/sets/:setId/order`, async ({ params, request }) => {
    const { jingle_ids } = (await request.json()) as { jingle_ids: string[] };
    const updated = changeSet(params.setId as string, (set) => ({
      ...set,
      jingles: set.jingles
        .map((jingle) => ({ ...jingle, position: jingle_ids.indexOf(jingle.id) }))
        .sort((a, b) => a.position - b.position),
    }));
    return updated ? HttpResponse.json(updated) : notFound();
  }),

  http.put(`${BASE}/items/:jingleId`, async ({ params, request }) => {
    const existing = jingles().find((jingle) => jingle.id === params.jingleId);
    if (!existing) return notFound();
    const updated = { ...existing, ...((await request.json()) as UpdateJingle) };
    if (updated.set_id === existing.set_id) {
      changeSet(existing.set_id, (set) => ({
        ...set,
        jingles: set.jingles.map((jingle) => (jingle.id === updated.id ? updated : jingle)),
      }));
    } else {
      changeSet(existing.set_id, (set) => ({ ...set, jingles: set.jingles.filter(({ id }) => id !== updated.id) }));
      changeSet(updated.set_id, (set) => {
        updated.position = set.jingles.length;
        return { ...set, jingles: [...set.jingles, updated] };
      });
    }
    return HttpResponse.json(updated);
  }),

  http.delete(`${BASE}/items/:jingleId`, ({ params }) => {
    sets = sets.map((set) => ({ ...set, jingles: set.jingles.filter(({ id }) => id !== params.jingleId) }));
    return noContent();
  }),

  http.get(`${BASE}/rules`, ({ params }) =>
    HttpResponse.json(rules.filter((rule) => rule.station_id === params.stationId)),
  ),

  http.post(`${BASE}/rules`, async ({ params, request }) =>
    HttpResponse.json(
      seedJingleRule({ ...((await request.json()) as SaveJingleRule), station_id: params.stationId as string }),
      { status: 201 },
    ),
  ),

  http.put(`${BASE}/rules/:ruleId`, async ({ params, request }) => {
    const existing = rules.find((rule) => rule.id === params.ruleId);
    if (!existing) return notFound();
    const updated = { ...existing, ...((await request.json()) as SaveJingleRule) };
    rules = rules.map((rule) => (rule.id === updated.id ? updated : rule));
    return HttpResponse.json(updated);
  }),

  http.delete(`${BASE}/rules/:ruleId`, ({ params }) => {
    rules = rules.filter((rule) => rule.id !== params.ruleId);
    return noContent();
  }),

  http.post(`${BASE}/queue`, async ({ request }) => {
    const body = (await request.json()) as QueueJingleRequest;
    if ("set_id" in body && !sets.some((set) => set.id === body.set_id && set.jingles.some((j) => j.enabled))) {
      return refuse(409, "JINGLE_SET_EMPTY");
    }
    return HttpResponse.json({ id: `jingle-block-${nextId++}` }, { status: 201 });
  }),

  http.post(`${BASE}/play`, async ({ request }) => {
    const { jingle_id } = (await request.json()) as { jingle_id: string };
    return jingles().some((jingle) => jingle.id === jingle_id && jingle.enabled) ? noContent() : notFound();
  }),

  http.post(`${BASE}/stop`, () => noContent()),
];
