import { HttpResponse, http } from "msw";
import type { AuditEntry, AuditPage, LogDays, LogDetail, LogEntry, LogPage } from "@/types/logs";

export function fakeLogEntry(id: number, overrides?: Partial<LogEntry>): LogEntry {
  return {
    id,
    time: "2026-03-01T12:00:00Z",
    level: "info",
    target: "surcast_backend::live",
    message: `message ${id}`,
    fields: {},
    ...overrides,
  };
}

export function fakeAuditEntry(id: number, overrides?: Partial<AuditEntry>): AuditEntry {
  return {
    id,
    created_at: "2026-03-01T12:00:00Z",
    user_id: "1",
    username: "admin",
    token_name: null,
    token_prefix: null,
    address: "203.0.113.7",
    method: "PUT",
    route: "/api/stations/{id}",
    path: "/api/stations/1",
    station_id: "1",
    station_name: "Radio One",
    object: null,
    status: 200,
    error_code: null,
    ...overrides,
  };
}

let detail: LogDetail = { level: "default" };

export const logsHandlers = [
  http.get("/api/admin/logs", () =>
    HttpResponse.json({ entries: [fakeLogEntry(2), fakeLogEntry(1)], has_more: false } satisfies LogPage),
  ),
  http.get(
    "/api/admin/logs/stream",
    // Stays open and says nothing.
    () => new HttpResponse(new ReadableStream(), { headers: { "Content-Type": "text/event-stream" } }),
  ),
  http.get("/api/admin/logs/days", () =>
    HttpResponse.json({
      days: [
        { source: "app", date: "2026-03-01", bytes: 2048 },
        { source: "icecast_error", date: "2026-02-28", bytes: 100 },
      ],
      disk_error: null,
    } satisfies LogDays),
  ),
  http.get("/api/admin/logs/download", () => HttpResponse.text('{"id":1}\n')),
  http.get("/api/admin/logs/level", () => HttpResponse.json(detail)),
  http.put("/api/admin/logs/level", async ({ request }) => {
    detail = (await request.json()) as LogDetail;
    return HttpResponse.json(detail);
  }),
  http.get("/api/admin/audit", () =>
    HttpResponse.json({ entries: [fakeAuditEntry(1)], total: 1, page: 1, per_page: 50 } satisfies AuditPage),
  ),
  http.post("/api/auth/sign-out", () => new HttpResponse(null, { status: 204 })),
];

export function resetLogsState() {
  detail = { level: "default" };
}
