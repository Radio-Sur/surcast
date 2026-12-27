import { httpClient } from "@/lib/api";
import type { HttpClient } from "@/lib/http-client";
import type {
  PaginatedProgramRecordings,
  ProgramRecordingSettings,
  ProgramRecordingStatus,
} from "@/types/program-recording";

export interface ProgramRecordingsQuery {
  page: number;
  per_page: number;
  /** `YYYY-MM-DD` */
  day?: string;
}

export function createProgramRecordingService(client: HttpClient) {
  return {
    settings: (stationId: string) => client.get<ProgramRecordingStatus>(`/stations/${stationId}/program-recording`),
    saveSettings: (stationId: string, data: ProgramRecordingSettings) =>
      client.put<ProgramRecordingStatus>(`/stations/${stationId}/program-recording`, data),
    list: (stationId: string, { page, per_page, day }: ProgramRecordingsQuery) => {
      const query = new URLSearchParams({ page: String(page), per_page: String(per_page) });
      if (day) query.set("day", day);
      return client.get<PaginatedProgramRecordings>(`/stations/${stationId}/program-recordings?${query}`);
    },
    delete: (stationId: string, id: string) => client.delete(`/stations/${stationId}/program-recordings/${id}`),
  };
}

export const programRecordingService = createProgramRecordingService(httpClient);

/** Address of a file for `<audio>` and links, which cannot send headers. */
export function programRecordingUrl(stationId: string, id: string, token: string | null, download = false) {
  const query = new URLSearchParams({ token: token ?? "" });
  if (download) query.set("download", "1");
  return `/api/stations/${stationId}/program-recordings/${id}/file?${query}`;
}
