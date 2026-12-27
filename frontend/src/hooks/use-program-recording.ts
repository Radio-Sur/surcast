import { keepPreviousData, useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { type ProgramRecordingsQuery, programRecordingService } from "@/lib/services/program-recording";
import type { ProgramRecordingSettings } from "@/types/program-recording";

const STATUS_POLL_MS = 4_000;
const LIST_POLL_MS = 15_000;

const settingsKey = (stationId: string) => ["program-recording", stationId];
const listKey = (stationId: string) => ["program-recordings", stationId];

/** Settings, state and used space, kept fresh while the caller is shown. */
export function useProgramRecording(stationId: string) {
  return useQuery({
    queryKey: settingsKey(stationId),
    queryFn: () => programRecordingService.settings(stationId),
    refetchInterval: STATUS_POLL_MS,
  });
}

export function useSaveProgramRecording(stationId: string) {
  const queryClient = useQueryClient();

  return useMutation({
    mutationFn: (data: ProgramRecordingSettings) => programRecordingService.saveSettings(stationId, data),
    onSuccess: (saved) => {
      queryClient.setQueryData(settingsKey(stationId), saved);
      // New limits may have deleted files.
      queryClient.invalidateQueries({ queryKey: listKey(stationId) });
    },
  });
}

/** Files of a station. Polled, because they begin and end on their own. */
export function useProgramRecordings(stationId: string, query: ProgramRecordingsQuery) {
  return useQuery({
    queryKey: [...listKey(stationId), query],
    queryFn: () => programRecordingService.list(stationId, query),
    placeholderData: keepPreviousData,
    refetchInterval: LIST_POLL_MS,
  });
}

export function useDeleteProgramRecording(stationId: string) {
  const queryClient = useQueryClient();

  return useMutation({
    mutationFn: (id: string) => programRecordingService.delete(stationId, id),
    onSuccess: () => {
      queryClient.invalidateQueries({ queryKey: listKey(stationId) });
      queryClient.invalidateQueries({ queryKey: settingsKey(stationId) });
    },
  });
}
