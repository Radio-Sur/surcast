import { type HttpHandler, HttpResponse, http } from "msw";
import type { Holiday, SaveHoliday } from "@/types/calendar";

let nextId = 1;
let holidays: Holiday[] = [];

export function resetHolidaysState() {
  nextId = 1;
  holidays = [];
}

export function fakeHoliday(overrides?: Partial<Holiday>): Holiday {
  return {
    id: `holiday-${nextId++}`,
    station_id: "1",
    name: "Test Holiday",
    date: "2026-01-01",
    yearly: false,
    created_at: "2026-01-01T00:00:00Z",
    updated_at: "2026-01-01T00:00:00Z",
    ...overrides,
  };
}

export function seedHoliday(overrides?: Partial<Holiday>): Holiday {
  const holiday = fakeHoliday(overrides);
  holidays = [...holidays, holiday];
  return holiday;
}

const BASE = "/api/stations/:stationId/holidays";

export const holidaysHandlers: HttpHandler[] = [
  http.get(BASE, ({ params }) =>
    HttpResponse.json(
      holidays.filter((day) => day.station_id === params.stationId).sort((a, b) => a.date.localeCompare(b.date)),
    ),
  ),

  http.post(BASE, async ({ params, request }) =>
    HttpResponse.json(
      seedHoliday({ ...((await request.json()) as SaveHoliday), station_id: params.stationId as string }),
      { status: 201 },
    ),
  ),

  http.put(`${BASE}/:holidayId`, async ({ params, request }) => {
    const existing = holidays.find((day) => day.id === params.holidayId);
    if (!existing) return HttpResponse.json({ error: "Not found", code: "NOT_FOUND" }, { status: 404 });
    const updated = { ...existing, ...((await request.json()) as SaveHoliday) };
    holidays = holidays.map((day) => (day.id === updated.id ? updated : day));
    return HttpResponse.json(updated);
  }),

  http.delete(`${BASE}/:holidayId`, ({ params }) => {
    holidays = holidays.filter((day) => day.id !== params.holidayId);
    return new HttpResponse(null, { status: 204 });
  }),
];
