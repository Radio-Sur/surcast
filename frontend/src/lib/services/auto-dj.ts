import { httpClient } from "@/lib/api";
import type { HttpClient } from "@/lib/http-client";
import type { Clock, Rotation, SaveClock, SaveRotation } from "@/types/auto-dj";

export function createAutoDjService(client: HttpClient) {
  return {
    clocks: (stationId: string) => client.get<Clock[]>(`/stations/${stationId}/clocks`),
    createClock: (stationId: string, data: SaveClock) => client.post<Clock>(`/stations/${stationId}/clocks`, data),
    updateClock: (stationId: string, id: string, data: SaveClock) =>
      client.put<Clock>(`/stations/${stationId}/clocks/${id}`, data),
    deleteClock: (stationId: string, id: string) => client.delete(`/stations/${stationId}/clocks/${id}`),

    rotations: (stationId: string) => client.get<Rotation[]>(`/stations/${stationId}/rotations`),
    createRotation: (stationId: string, data: SaveRotation) =>
      client.post<Rotation>(`/stations/${stationId}/rotations`, data),
    updateRotation: (stationId: string, id: string, data: SaveRotation) =>
      client.put<Rotation>(`/stations/${stationId}/rotations/${id}`, data),
    deleteRotation: (stationId: string, id: string) => client.delete(`/stations/${stationId}/rotations/${id}`),
    reorderRotations: (stationId: string, rotationIds: string[]) =>
      client.put<Rotation[]>(`/stations/${stationId}/rotations/order`, { rotation_ids: rotationIds }),
  };
}

export const autoDjService = createAutoDjService(httpClient);
