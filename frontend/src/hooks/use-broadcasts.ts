import { keepPreviousData, useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { type BroadcastsQuery, liveService } from "@/lib/services/live";

const POLL_MS = 15_000;

/** Shows of a station. Polled, because they start and end on their own. */
export function useBroadcasts(stationId: string, query: BroadcastsQuery) {
  return useQuery({
    queryKey: ["broadcasts", stationId, query],
    queryFn: () => liveService.broadcasts(stationId, query),
    placeholderData: keepPreviousData,
    refetchInterval: POLL_MS,
  });
}

export function useDeleteRecording(stationId: string) {
  const queryClient = useQueryClient();

  return useMutation({
    mutationFn: (broadcastId: string) => liveService.deleteRecording(stationId, broadcastId),
    onSuccess: () => {
      queryClient.invalidateQueries({ queryKey: ["broadcasts", stationId] });
    },
  });
}
