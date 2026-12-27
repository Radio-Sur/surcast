import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { type JingleUpload, jinglesService } from "@/lib/services/jingles";
import type { QueueJingleRequest, SaveJingleRule, SaveJingleSet, UpdateJingle } from "@/types/jingles";

export function useJingleSets(stationId: string) {
  return useQuery({
    queryKey: ["jingles", stationId, "sets"],
    queryFn: () => jinglesService.sets(stationId),
  });
}

export function useJingleRules(stationId: string) {
  return useQuery({
    queryKey: ["jingles", stationId, "rules"],
    queryFn: () => jinglesService.rules(stationId),
  });
}

/** Sets, rules, queued jingles and clocks depend on each other. Waits for the new sets and rules. */
function useInvalidateJingles(stationId: string) {
  const queryClient = useQueryClient();
  return () => {
    queryClient.invalidateQueries({ queryKey: ["station-queue", stationId] });
    queryClient.invalidateQueries({ queryKey: ["clocks", stationId] });
    return queryClient.invalidateQueries({ queryKey: ["jingles", stationId] });
  };
}

/** Creates a set, or updates the one with the given `id`. */
export function useSaveJingleSet(stationId: string) {
  return useMutation({
    mutationFn: ({ id, data }: { id?: string; data: SaveJingleSet }) =>
      id ? jinglesService.updateSet(stationId, id, data) : jinglesService.createSet(stationId, data),
    onSuccess: useInvalidateJingles(stationId),
  });
}

export function useDeleteJingleSet(stationId: string) {
  return useMutation({
    mutationFn: (setId: string) => jinglesService.deleteSet(stationId, setId),
    onSuccess: useInvalidateJingles(stationId),
  });
}

export function useOrderJingles(stationId: string, setId: string) {
  return useMutation({
    mutationFn: (jingleIds: string[]) => jinglesService.orderSet(stationId, setId, jingleIds),
    onSuccess: useInvalidateJingles(stationId),
  });
}

export function useUploadJingle(stationId: string) {
  return useMutation({
    mutationFn: (upload: JingleUpload) => jinglesService.upload(stationId, upload),
    onSuccess: useInvalidateJingles(stationId),
  });
}

export function useUpdateJingle(stationId: string) {
  return useMutation({
    mutationFn: ({ id, data }: { id: string; data: UpdateJingle }) => jinglesService.updateJingle(stationId, id, data),
    onSuccess: useInvalidateJingles(stationId),
  });
}

export function useDeleteJingle(stationId: string) {
  return useMutation({
    mutationFn: (jingleId: string) => jinglesService.deleteJingle(stationId, jingleId),
    onSuccess: useInvalidateJingles(stationId),
  });
}

/** Creates a rule, or updates the one with the given `id`. */
export function useSaveJingleRule(stationId: string) {
  return useMutation({
    mutationFn: ({ id, data }: { id?: string; data: SaveJingleRule }) =>
      id ? jinglesService.updateRule(stationId, id, data) : jinglesService.createRule(stationId, data),
    onSuccess: useInvalidateJingles(stationId),
  });
}

export function useDeleteJingleRule(stationId: string) {
  return useMutation({
    mutationFn: (ruleId: string) => jinglesService.deleteRule(stationId, ruleId),
    onSuccess: useInvalidateJingles(stationId),
  });
}

export function useQueueJingle(stationId: string) {
  return useMutation({
    mutationFn: (data: QueueJingleRequest) => jinglesService.queue(stationId, data),
    onSuccess: useInvalidateJingles(stationId),
  });
}

/** Plays a jingle at once over whatever is on air, without the queue. */
export function usePlayJingle(stationId: string) {
  return useMutation({
    mutationFn: (jingleId: string) => jinglesService.play(stationId, jingleId),
  });
}

/** Fades out the jingle started with `usePlayJingle`. */
export function useStopJingle(stationId: string) {
  return useMutation({
    mutationFn: () => jinglesService.stop(stationId),
  });
}
