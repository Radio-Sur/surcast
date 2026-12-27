import { httpClient } from "@/lib/api";
import type { HttpClient } from "@/lib/http-client";
import type { Holiday, SaveHoliday } from "@/types/calendar";

export function createHolidaysService(client: HttpClient) {
  return {
    list: (stationId: string) => client.get<Holiday[]>(`/stations/${stationId}/holidays`),
    create: (stationId: string, data: SaveHoliday) => client.post<Holiday>(`/stations/${stationId}/holidays`, data),
    update: (stationId: string, id: string, data: SaveHoliday) =>
      client.put<Holiday>(`/stations/${stationId}/holidays/${id}`, data),
    delete: (stationId: string, id: string) => client.delete(`/stations/${stationId}/holidays/${id}`),
  };
}

export const holidaysService = createHolidaysService(httpClient);
