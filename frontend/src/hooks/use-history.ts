import { keepPreviousData, skipToken, useMutation, useQuery } from "@tanstack/react-query";
import { statsService } from "@/lib/services/stats";
import type { HistoryPeriod, HistoryQuery } from "@/types/stats";

/** `query` is null while the filters make no sense. */
export function useStationHistory(stationId: string, query: HistoryQuery | null) {
  return useQuery({
    queryKey: ["station-history", stationId, query],
    queryFn: query ? () => statsService.history(stationId, query) : skipToken,
    placeholderData: keepPreviousData,
    refetchInterval: 30_000,
  });
}

export function useExportHistory(stationId: string) {
  return useMutation({
    mutationFn: (period: HistoryPeriod) => statsService.exportHistory(stationId, period),
  });
}
