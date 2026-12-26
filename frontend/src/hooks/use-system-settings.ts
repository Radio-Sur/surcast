import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { systemSettingsService } from "@/lib/services/system-settings";
import type { SystemSettings } from "@/types/stats";

export function useSystemSettings() {
  return useQuery({
    queryKey: ["system-settings"],
    queryFn: () => systemSettingsService.get(),
  });
}

export function useStorageUsage() {
  return useQuery({
    queryKey: ["system-settings", "usage"],
    queryFn: () => systemSettingsService.usage(),
  });
}

export function useSaveSystemSettings() {
  const queryClient = useQueryClient();

  return useMutation({
    mutationFn: (settings: SystemSettings) => systemSettingsService.save(settings),
    onSuccess: (saved) => {
      queryClient.setQueryData(["system-settings"], saved);
      // A shorter period may have freed space already.
      queryClient.invalidateQueries({ queryKey: ["system-settings", "usage"] });
    },
  });
}
