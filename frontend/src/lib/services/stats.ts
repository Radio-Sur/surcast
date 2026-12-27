import { httpClient } from "@/lib/api";
import type { HttpClient } from "@/lib/http-client";
import type { ListenerRange } from "@/types";
import type { HistoryPeriod, HistoryQuery, ListenersReport, PaginatedHistory, TopReport } from "@/types/stats";

const TOP_LIMIT = 25;

/** Leaves out filters that are not set. */
export function queryString(params: Record<string, string | number | undefined>) {
  const query = new URLSearchParams();
  for (const [name, value] of Object.entries(params)) {
    if (value !== undefined && value !== "") query.set(name, String(value));
  }
  return query.toString();
}

export function createStatsService(client: HttpClient) {
  return {
    history: (stationId: string, { page, per_page, kind, q, from, to }: HistoryQuery) =>
      client.get<PaginatedHistory>(
        `/stations/${stationId}/history?${queryString({ page, per_page, kind, q, from, to })}`,
      ),
    exportHistory: (stationId: string, { from, to }: HistoryPeriod) =>
      client.getBlob(`/stations/${stationId}/history/export?${queryString({ from, to })}`),
    top: (stationId: string, range: ListenerRange) =>
      client.get<TopReport>(`/stations/${stationId}/reports/top?${queryString({ range, limit: TOP_LIMIT })}`),
    listeners: (stationId: string, range: ListenerRange) =>
      client.get<ListenersReport>(`/stations/${stationId}/reports/listeners?${queryString({ range })}`),
  };
}

export const statsService = createStatsService(httpClient);
