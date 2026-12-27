import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { emergencyService } from "@/lib/services/emergency";
import type { EmergencyAudio } from "@/types/emergency";

const emergencyKey = (stationId: string) => ["emergency", stationId];

export function useEmergency(stationId: string) {
  return useQuery({ queryKey: emergencyKey(stationId), queryFn: () => emergencyService.get(stationId) });
}

export function useSaveEmergency(stationId: string) {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: (data: EmergencyAudio) => emergencyService.save(stationId, data),
    onSuccess: (saved) => {
      queryClient.setQueryData(emergencyKey(stationId), saved);
    },
  });
}
