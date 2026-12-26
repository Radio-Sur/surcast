import { httpClient } from "@/lib/api";
import type { HttpClient } from "@/lib/http-client";
import type { FormatOption, Mount, SaveMount } from "@/types/mounts";

export function createMountsService(client: HttpClient) {
  return {
    list: (stationId: string) => client.get<Mount[]>(`/stations/${stationId}/mounts`),
    formats: (stationId: string) => client.get<FormatOption[]>(`/stations/${stationId}/mounts/formats`),
    create: (stationId: string, data: SaveMount) => client.post<Mount>(`/stations/${stationId}/mounts`, data),
    update: (stationId: string, id: string, data: Partial<SaveMount>) =>
      client.put<Mount>(`/stations/${stationId}/mounts/${id}`, data),
    delete: (stationId: string, id: string) => client.delete(`/stations/${stationId}/mounts/${id}`),
  };
}

export const mountsService = createMountsService(httpClient);
