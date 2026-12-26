import { type QueryClient, useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { webSettingsService } from "@/lib/services/web-settings";
import type { CertificateUpload, WebSettings, WebSettingsUpdate } from "@/types/web";

const KEY = ["web-settings"];

export function useWebSettings() {
  return useQuery({
    queryKey: KEY,
    queryFn: () => webSettingsService.get(),
  });
}

/** Every change answers with the settings now in effect. */
function store(queryClient: QueryClient, saved: WebSettings) {
  queryClient.setQueryData(KEY, saved);
  // The address of the streams depends on them.
  queryClient.invalidateQueries({ queryKey: ["app-config"] });
}

export function useSaveWebSettings() {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: (update: WebSettingsUpdate) => webSettingsService.save(update),
    onSuccess: (saved) => store(queryClient, saved),
  });
}

export function useUploadCertificate() {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: (upload: CertificateUpload) => webSettingsService.uploadCertificate(upload),
    onSuccess: (saved) => store(queryClient, saved),
  });
}

export function useCreateCertificate() {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: (names: string[]) => webSettingsService.createCertificate(names),
    onSuccess: (saved) => store(queryClient, saved),
  });
}
