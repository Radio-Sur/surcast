import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { type IcecastSettingsUpdate, type IcecastStatusResponse, icecastService } from "@/lib/services/icecast";

export function useIcecastStatus(scope = "admin", enabled = true) {
  return useQuery<IcecastStatusResponse>({
    queryKey: ["icecast", scope],
    enabled,
    queryFn: () => icecastService.status(),
  });
}

export function useUpdateIcecast() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: (update: IcecastSettingsUpdate) => icecastService.update(update),
    onSuccess: () => {
      qc.invalidateQueries({ queryKey: ["icecast"] });
      // The address of the mounts contains the port.
      qc.invalidateQueries({ queryKey: ["app-config"] });
    },
  });
}

export function useStartIcecast() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: () => icecastService.start(),
    onSuccess: () => qc.invalidateQueries({ queryKey: ["icecast"] }),
  });
}

export function useStopIcecast() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: () => icecastService.stop(),
    onSuccess: () => qc.invalidateQueries({ queryKey: ["icecast"] }),
  });
}

export function useTestIcecast() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: () => icecastService.test(),
    onSuccess: () => qc.invalidateQueries({ queryKey: ["icecast"] }),
  });
}
