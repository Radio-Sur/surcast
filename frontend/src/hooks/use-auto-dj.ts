import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { autoDjService } from "@/lib/services/auto-dj";
import type { Rotation, SaveClock, SaveRotation } from "@/types/auto-dj";

/** `enabled` is false for demo accounts, which have no clocks. */
export function useClocks(stationId: string, enabled = true) {
  return useQuery({
    queryKey: ["clocks", stationId],
    queryFn: () => autoDjService.clocks(stationId),
    enabled: enabled && !!stationId,
  });
}

/** Creates a clock, or updates the one with the given `id`. */
export function useSaveClock(stationId: string) {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: ({ id, data }: { id?: string; data: SaveClock }) =>
      id ? autoDjService.updateClock(stationId, id, data) : autoDjService.createClock(stationId, data),
    onSuccess: () => {
      queryClient.invalidateQueries({ queryKey: ["clocks", stationId] });
      // They show the name of their clock.
      queryClient.invalidateQueries({ queryKey: ["schedules", stationId] });
      queryClient.invalidateQueries({ queryKey: ["schedule-events", stationId] });
    },
  });
}

export function useDeleteClock(stationId: string) {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: (id: string) => autoDjService.deleteClock(stationId, id),
    onSuccess: () => {
      queryClient.invalidateQueries({ queryKey: ["clocks", stationId] });
    },
  });
}

export function useRotations(stationId: string) {
  return useQuery({
    queryKey: ["rotations", stationId],
    queryFn: () => autoDjService.rotations(stationId),
    enabled: !!stationId,
  });
}

/** Creates a rotation, or updates the one with the given `id`. */
export function useSaveRotation(stationId: string) {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: ({ id, data }: { id?: string; data: SaveRotation }) =>
      id ? autoDjService.updateRotation(stationId, id, data) : autoDjService.createRotation(stationId, data),
    onSuccess: () => {
      queryClient.invalidateQueries({ queryKey: ["rotations", stationId] });
    },
  });
}

export function useDeleteRotation(stationId: string) {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: (id: string) => autoDjService.deleteRotation(stationId, id),
    onSuccess: () => {
      queryClient.invalidateQueries({ queryKey: ["rotations", stationId] });
    },
  });
}

/** Shows the new order at once and corrects it when saving fails. */
export function useReorderRotations(stationId: string) {
  const queryClient = useQueryClient();
  const queryKey = ["rotations", stationId];
  return useMutation({
    mutationKey: ["rotations-order", stationId],
    // One after another, so that the last order wins.
    scope: { id: `rotations-order-${stationId}` },
    mutationFn: (rotations: Rotation[]) =>
      autoDjService.reorderRotations(
        stationId,
        rotations.map(({ id }) => id),
      ),
    onMutate: (rotations) => {
      queryClient.cancelQueries({ queryKey });
      queryClient.setQueryData(queryKey, rotations);
    },
    onSettled: () => {
      if (queryClient.isMutating({ mutationKey: ["rotations-order", stationId] }) === 1) {
        queryClient.invalidateQueries({ queryKey });
      }
    },
  });
}
