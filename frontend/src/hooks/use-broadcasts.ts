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

/** What was played in a show. Polled until the show ends. */
export function useTracklist(stationId: string, broadcastId: string) {
  return useQuery({
    queryKey: ["broadcasts", stationId, "tracklist", broadcastId],
    queryFn: () => liveService.tracklist(stationId, broadcastId),
    refetchInterval: ({ state }) => (state.data?.show.ended_at === null ? POLL_MS : false),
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
