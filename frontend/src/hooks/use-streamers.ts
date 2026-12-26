import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { liveService } from "@/lib/services/live";
import type { SaveStreamer } from "@/types/live";

export function useStreamers(stationId: string, enabled = true) {
  return useQuery({
    queryKey: ["streamers", stationId],
    queryFn: () => liveService.streamers(stationId),
    enabled,
  });
}

/** Creates a DJ account, or updates the one with the given `id`. */
export function useSaveStreamer(stationId: string) {
  const queryClient = useQueryClient();

  return useMutation({
    mutationFn: ({ id, data }: { id?: string; data: SaveStreamer }) =>
      id ? liveService.updateStreamer(stationId, id, data) : liveService.createStreamer(stationId, data),
    onSuccess: () => {
      queryClient.invalidateQueries({ queryKey: ["streamers", stationId] });
    },
  });
}

export function useDeleteStreamer(stationId: string) {
  const queryClient = useQueryClient();

  return useMutation({
    mutationFn: (id: string) => liveService.deleteStreamer(stationId, id),
    onSuccess: () => {
      queryClient.invalidateQueries({ queryKey: ["streamers", stationId] });
    },
  });
}
