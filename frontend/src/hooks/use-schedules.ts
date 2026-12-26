import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { schedulesService } from "@/lib/services/schedules";
import type { CreateScheduleRequest } from "@/types";

export function useSchedules(stationId: string) {
  return useQuery({
    queryKey: ["schedules", stationId],
    queryFn: () => schedulesService.list(stationId),
    enabled: !!stationId,
  });
}

export function useCreateSchedule(stationId: string) {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: (data: CreateScheduleRequest) => schedulesService.create(stationId, data),
    onSuccess: () => {
      queryClient.invalidateQueries({ queryKey: ["schedules", stationId] });
    },
  });
}

export function useUpdateSchedule(stationId: string) {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: ({ id, data }: { id: string; data: Partial<CreateScheduleRequest> }) =>
      schedulesService.update(stationId, id, data),
    onSuccess: () => {
      queryClient.invalidateQueries({ queryKey: ["schedules", stationId] });
    },
  });
}

export function useDeleteSchedule(stationId: string) {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: (id: string) => schedulesService.delete(stationId, id),
    onSuccess: () => {
      queryClient.invalidateQueries({ queryKey: ["schedules", stationId] });
    },
  });
}
