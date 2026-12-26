import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { liveService } from "@/lib/services/live";
import type { SaveLiveSettings } from "@/types/live";

export function useLiveSettings(stationId: string) {
  return useQuery({
    queryKey: ["live-settings", stationId],
    queryFn: () => liveService.settings(stationId),
  });
}

export function useSaveLiveSettings(stationId: string) {
  const queryClient = useQueryClient();

  return useMutation({
    mutationFn: (data: SaveLiveSettings) => liveService.saveSettings(stationId, data),
    onSuccess: (saved) => {
      queryClient.setQueryData(["live-settings", stationId], saved);
    },
  });
}

export function useDisconnectLive(stationId: string) {
  return useMutation({
    mutationFn: () => liveService.disconnect(stationId),
  });
}
