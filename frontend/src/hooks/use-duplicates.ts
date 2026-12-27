import { keepPreviousData, useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { duplicatesService } from "@/lib/services/duplicates";

/** Below `["songs"]`, because every change of the library can change the duplicates. */
const KEY = ["songs", "duplicates"];

const EXAMINING_REFETCH_MS = 30_000;

export function useDuplicates(page: number, perPage: number) {
  return useQuery({
    queryKey: [...KEY, page, perPage],
    queryFn: () => duplicatesService.list(page, perPage),
    placeholderData: keepPreviousData,
    refetchInterval: (query) => (query.state.data?.unexamined ? EXAMINING_REFETCH_MS : false),
  });
}

/** Waits for the new groups, also after a failure: the songs may be merged and only a station did not take it over. */
export function useMergeDuplicates() {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: duplicatesService.merge,
    onSettled: () => {
      for (const key of ["files", "playlists", "stations", "station-songs", "station-queue"]) {
        queryClient.invalidateQueries({ queryKey: [key] });
      }
      return queryClient.invalidateQueries({ queryKey: ["songs"] });
    },
  });
}

export function useDismissDuplicates() {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: duplicatesService.dismiss,
    onSuccess: () => queryClient.invalidateQueries({ queryKey: KEY }),
  });
}
