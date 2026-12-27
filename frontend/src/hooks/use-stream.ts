import { useMutation, useQueryClient } from "@tanstack/react-query";
import { streamService } from "@/lib/services/stream";

/** The station tells whether it is started. */
function useInvalidateStation(stationId: string) {
  const queryClient = useQueryClient();
  return () => {
    queryClient.invalidateQueries({ queryKey: ["stations", stationId], exact: true });
  };
}

export function useStreamSkip(stationId: string) {
  return useMutation({
    mutationFn: () => streamService.skip(stationId),
  });
}

export function useStreamPlay(stationId: string) {
  return useMutation({
    mutationFn: () => streamService.play(stationId),
    onSuccess: useInvalidateStation(stationId),
  });
}

export function useStreamPause(stationId: string) {
  return useMutation({
    mutationFn: () => streamService.pause(stationId),
  });
}

export function useStreamStop(stationId: string) {
  return useMutation({
    mutationFn: () => streamService.stop(stationId),
    onSuccess: useInvalidateStation(stationId),
  });
}

export function useStreamRestart(stationId: string) {
  return useMutation({
    mutationFn: () => streamService.restart(stationId),
    onSuccess: useInvalidateStation(stationId),
  });
}
