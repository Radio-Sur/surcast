import { httpClient } from "@/lib/api";
import type { HttpClient } from "@/lib/http-client";
import type { EmergencyAudio } from "@/types/emergency";

export function createEmergencyService(client: HttpClient) {
  return {
    get: (stationId: string) => client.get<EmergencyAudio>(`/stations/${stationId}/emergency`),
    save: (stationId: string, data: EmergencyAudio) =>
      client.put<EmergencyAudio>(`/stations/${stationId}/emergency`, data),
  };
}

export const emergencyService = createEmergencyService(httpClient);
