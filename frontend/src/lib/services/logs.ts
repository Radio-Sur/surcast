import { httpClient } from "@/lib/api";
import { readEvents, type ServerEvent } from "@/lib/event-stream";
import type { HttpClient } from "@/lib/http-client";
import type { AuditPage, AuditQuery, LogDays, LogDetail, LogPage, LogQuery, LogSource } from "@/types/logs";

const PAGE = 100;

/** Leaves out filters that are not set. */
function queryString(params: object) {
  const query = new URLSearchParams();
  for (const [name, value] of Object.entries(params)) {
    if (value !== undefined && value !== "") query.set(name, String(value));
  }
  return query.toString();
}

export function createLogsService(client: HttpClient) {
  return {
    list: (query: LogQuery, before?: number) =>
      client.get<LogPage>(`/admin/logs?${queryString({ ...query, before, limit: PAGE })}`),
    /** Entries newer than the one with the id `after`, as they come. */
    follow: (
      { from: _from, to: _to, ...query }: LogQuery,
      after: number,
      options: { signal: AbortSignal; onOpen: () => void; onEvents: (events: ServerEvent[]) => void },
    ) => readEvents(`/admin/logs/stream?${queryString({ ...query, after })}`, options),
    days: () => client.get<LogDays>("/admin/logs/days"),
    download: (source: LogSource, date: string) =>
      client.getBlob(`/admin/logs/download?${queryString({ source, date })}`),
    detail: () => client.get<LogDetail>("/admin/logs/level"),
    setDetail: (detail: LogDetail) => client.put<LogDetail>("/admin/logs/level", detail),
    audit: (query: AuditQuery) => client.get<AuditPage>(`/admin/audit?${queryString(query)}`),
  };
}

export const logsService = createLogsService(httpClient);
