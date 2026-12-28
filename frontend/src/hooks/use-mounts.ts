import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useAppConfig } from "@/hooks/use-config";
import { useStations } from "@/hooks/use-stations";
import { mountsService } from "@/lib/services/mounts";
import type { SaveMount } from "@/types/mounts";

const STATUS_POLL_MS = 4_000;

/** Mounts with their connection state, kept fresh while the caller is shown. */
export function useMounts(stationId: string) {
  return useQuery({
    queryKey: ["mounts", stationId],
    queryFn: () => mountsService.list(stationId),
    refetchInterval: STATUS_POLL_MS,
  });
}

export function useMountFormats(stationId: string) {
  return useQuery({
    queryKey: ["mount-formats", stationId],
    queryFn: () => mountsService.formats(stationId),
    enabled: !!stationId,
    staleTime: Number.POSITIVE_INFINITY,
  });
}

/** The formats a playlist can be recorded in. Every station offers the same, so any will do. */
export function useRecordingFormats() {
  const { data: stations } = useStations();
  return useMountFormats(stations?.[0]?.id ?? "");
}

/** Creates a mount, or updates the one with the given `id`. */
export function useSaveMount(stationId: string) {
  const queryClient = useQueryClient();

  return useMutation({
    mutationFn: (request: { id: string; data: Partial<SaveMount> } | { id?: undefined; data: SaveMount }) =>
      request.id === undefined
        ? mountsService.create(stationId, request.data)
        : mountsService.update(stationId, request.id, request.data),
    onSuccess: () => {
      queryClient.invalidateQueries({ queryKey: ["mounts", stationId] });
      // Stations carry the path of their default mount.
      queryClient.invalidateQueries({ queryKey: ["stations"] });
    },
  });
}

export function useDeleteMount(stationId: string) {
  const queryClient = useQueryClient();

  return useMutation({
    mutationFn: (id: string) => mountsService.delete(stationId, id),
    onSuccess: () => {
      queryClient.invalidateQueries({ queryKey: ["mounts", stationId] });
    },
  });
}

/** Turns a mount path into the address listeners open. */
export function useMountUrl() {
  const configured = useAppConfig().data?.icecast_public_url ?? "";
  // Without `ICECAST_PUBLIC_URL` the server only knows itself as localhost.
  const host = configured.replace(/^http:\/\/localhost(?=:)/, `http://${window.location.hostname}`);
  return (path: string) => host.replace(/\/+$/, "") + path.split("/").map(encodeURIComponent).join("/");
}
