import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { stereoToolService } from "@/lib/services/stereo-tool";
import { MASTER_ME } from "./use-master-me";

const STATUS_POLL_MS = 4_000;
/** Changes of the program show up in every station, too. */
const ALL = ["stereo-tool"];
const stationKey = (stationId: string) => [...ALL, "station", stationId];

export function useStereoToolSoftware() {
  return useQuery({ queryKey: [...ALL, "software"], queryFn: () => stereoToolService.software() });
}

function useRefresh(queryKey: string[]) {
  const queryClient = useQueryClient();
  return () => {
    queryClient.invalidateQueries({ queryKey });
  };
}

export function useInstallStereoTool() {
  return useMutation({
    mutationFn: (file: File) => stereoToolService.install(file),
    onSuccess: useRefresh(ALL),
  });
}

export function useUninstallStereoTool() {
  return useMutation({ mutationFn: () => stereoToolService.uninstall(), onSuccess: useRefresh(ALL) });
}

export function useSaveStereoToolKey() {
  return useMutation({
    mutationFn: (licenseKey: string) => stereoToolService.saveLicenseKey(licenseKey),
    onSuccess: useRefresh(ALL),
  });
}

/** Settings and state, kept fresh while the caller is shown. */
export function useStationStereoTool(stationId: string) {
  return useQuery({
    queryKey: stationKey(stationId),
    queryFn: () => stereoToolService.station(stationId),
    refetchInterval: STATUS_POLL_MS,
  });
}

export function useEnableStereoTool(stationId: string) {
  const refresh = useRefresh(stationKey(stationId));
  // It is turned off when this one is turned on.
  const refreshMasterMe = useRefresh([...MASTER_ME, "station", stationId]);
  return useMutation({
    mutationFn: (enabled: boolean) => stereoToolService.setEnabled(stationId, enabled),
    onSuccess: () => {
      refresh();
      refreshMasterMe();
    },
  });
}

export function useUploadStereoToolPreset(stationId: string) {
  return useMutation({
    mutationFn: (file: File) => stereoToolService.uploadPreset(stationId, file),
    onSuccess: useRefresh(stationKey(stationId)),
  });
}

export function useRemoveStereoToolPreset(stationId: string) {
  return useMutation({
    mutationFn: () => stereoToolService.removePreset(stationId),
    onSuccess: useRefresh(stationKey(stationId)),
  });
}
