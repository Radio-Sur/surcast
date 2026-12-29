import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { masterMeService } from "@/lib/services/master-me";
import type { MasterMeSettings } from "@/types/master-me";

/** Often enough to follow the levels. */
const STATUS_POLL_MS = 2_000;
/** The meters keep the strongest values for at least this long. */
const METERS_POLL_MS = 500;
export const MASTER_ME = ["master-me"];
const stationKey = (stationId: string) => [...MASTER_ME, "station", stationId];

export function useMasterMeCatalog() {
  return useQuery({
    queryKey: [...MASTER_ME, "catalog"],
    queryFn: () => masterMeService.catalog(),
    staleTime: Number.POSITIVE_INFINITY,
  });
}

/** Settings and state, kept fresh while the caller is shown; faster for somebody who watches the meters. */
export function useStationMasterMe(stationId: string, withMeters: boolean) {
  return useQuery({
    queryKey: stationKey(stationId),
    queryFn: () => masterMeService.station(stationId),
    refetchInterval: ({ state }) => (withMeters && state.data?.meters ? METERS_POLL_MS : STATUS_POLL_MS),
  });
}

export function useSaveMasterMe(stationId: string) {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: (settings: MasterMeSettings) => masterMeService.save(stationId, settings),
    onSuccess: (saved) => {
      queryClient.setQueryData(stationKey(stationId), saved);
      // It is turned off when this one is turned on.
      queryClient.invalidateQueries({ queryKey: ["stereo-tool", "station", stationId] });
    },
  });
}
