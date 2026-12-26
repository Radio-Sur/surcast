import { httpClient } from "@/lib/api";
import type { HttpClient } from "@/lib/http-client";
import type { CreateScheduleRequest, ScheduleEntry } from "@/types";

export function createSchedulesService(client: HttpClient) {
  return {
    list: (stationId: string) => client.get<ScheduleEntry[]>(`/stations/${stationId}/schedules`),
    create: (stationId: string, data: CreateScheduleRequest) =>
      client.post<ScheduleEntry>(`/stations/${stationId}/schedules`, data),
    update: (stationId: string, id: string, data: Partial<CreateScheduleRequest>) =>
      client.put<ScheduleEntry>(`/stations/${stationId}/schedules/${id}`, data),
    delete: (stationId: string, id: string) => client.delete(`/stations/${stationId}/schedules/${id}`),
  };
}

export const schedulesService = createSchedulesService(httpClient);
