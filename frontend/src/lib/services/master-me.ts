import { httpClient } from "@/lib/api";
import type { HttpClient } from "@/lib/http-client";
import type { MasterMeCatalog, MasterMeSettings, StationMasterMe } from "@/types/master-me";

export function createMasterMeService(client: HttpClient) {
  return {
    catalog: () => client.get<MasterMeCatalog>("/master-me"),
    station: (stationId: string) => client.get<StationMasterMe>(`/stations/${stationId}/master-me`),
    save: (stationId: string, settings: MasterMeSettings) =>
      client.put<StationMasterMe>(`/stations/${stationId}/master-me`, settings),
  };
}

export const masterMeService = createMasterMeService(httpClient);
