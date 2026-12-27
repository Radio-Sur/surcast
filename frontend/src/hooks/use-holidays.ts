import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { usePermissions } from "@/hooks/use-permissions";
import { holidaysService } from "@/lib/services/holidays";
import type { SaveHoliday } from "@/types/calendar";

const holidaysKey = (stationId: string) => ["holidays", stationId];

/** The backend keeps them closed for demo accounts, whose stations have none. */
export function useHolidays(stationId: string) {
  const { isDemo } = usePermissions();
  return useQuery({
    queryKey: holidaysKey(stationId),
    queryFn: () => holidaysService.list(stationId),
    enabled: !!stationId && !isDemo,
  });
}

/** Creates a holiday, or updates the one with the given `id`. */
export function useSaveHoliday(stationId: string) {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: ({ id, data }: { id?: string; data: SaveHoliday }) =>
      id ? holidaysService.update(stationId, id, data) : holidaysService.create(stationId, data),
    onSuccess: () => queryClient.invalidateQueries({ queryKey: holidaysKey(stationId) }),
  });
}

export function useDeleteHoliday(stationId: string) {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: (id: string) => holidaysService.delete(stationId, id),
    onSuccess: () => queryClient.invalidateQueries({ queryKey: holidaysKey(stationId) }),
  });
}
