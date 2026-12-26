import { skipToken, useQuery } from "@tanstack/react-query";
import { statsService } from "@/lib/services/stats";
import type { ListenerRange } from "@/types";

export function useTopReport(stationId: string, range: ListenerRange) {
  return useQuery({
    queryKey: ["station-report-top", stationId, range],
    queryFn: () => statsService.top(stationId, range),
  });
}

export function useListenersReport(stationId: string, range: ListenerRange, enabled: boolean) {
  return useQuery({
    queryKey: ["station-report-listeners", stationId, range],
    queryFn: enabled ? () => statsService.listeners(stationId, range) : skipToken,
    refetchInterval: 30_000,
  });
}
