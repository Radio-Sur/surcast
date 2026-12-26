import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { autoFillService } from "@/lib/services/auto-fill";
import type { AutoFillConfig, AutoFillSettings } from "@/types";

export function useAutoFill(stationId: string) {
  return useQuery({
    queryKey: ["auto-fill", stationId],
    queryFn: () => autoFillService.get(stationId),
    enabled: !!stationId,
  });
}

/** Changes the given settings only. They show at once and are corrected when saving fails. */
export function useUpdateAutoFill(stationId: string) {
  const queryClient = useQueryClient();
  const queryKey = ["auto-fill", stationId];
  return useMutation({
    mutationKey: queryKey,
    // One after another, so that the last change wins.
    scope: { id: `auto-fill-${stationId}` },
    mutationFn: (data: Partial<AutoFillSettings>) => autoFillService.update(stationId, data),
    onMutate: (data) => {
      queryClient.cancelQueries({ queryKey });
      queryClient.setQueryData<AutoFillConfig>(queryKey, (config) => config && { ...config, ...data });
    },
    onSettled: () => {
      if (queryClient.isMutating({ mutationKey: queryKey }) === 1) queryClient.invalidateQueries({ queryKey });
    },
  });
}

export function useAddAutoFillPlaylist(stationId: string) {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: (data: { playlist_id: string; weight?: number }) => autoFillService.addPlaylist(stationId, data),
    onSuccess: () => {
      queryClient.invalidateQueries({ queryKey: ["auto-fill", stationId] });
    },
  });
}

export function useUpdateAutoFillPlaylist(stationId: string) {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: ({ id, data }: { id: string; data: { weight?: number } }) =>
      autoFillService.updatePlaylist(stationId, id, data),
    onSuccess: () => {
      queryClient.invalidateQueries({ queryKey: ["auto-fill", stationId] });
    },
  });
}

export function useDeleteAutoFillPlaylist(stationId: string) {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: (id: string) => autoFillService.deletePlaylist(stationId, id),
    onSuccess: () => {
      queryClient.invalidateQueries({ queryKey: ["auto-fill", stationId] });
    },
  });
}

export function useTriggerAutoFill(stationId: string) {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: () => autoFillService.trigger(stationId),
    onSuccess: () => {
      queryClient.invalidateQueries({ queryKey: ["station-queue", stationId] });
    },
  });
}
