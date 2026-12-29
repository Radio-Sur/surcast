import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { backupsService } from "@/lib/services/backups";
import type { FileUpload } from "@/lib/upload-file";
import type { BackupContents, BackupSettings, BackupStatus } from "@/types/backups";

const KEY = ["backups"];

export function useBackups() {
  return useQuery({
    queryKey: KEY,
    queryFn: () => backupsService.status(),
    // Often while one is made, otherwise to notice scheduled ones.
    refetchInterval: ({ state }) => (state.data?.running ? 1000 : 30_000),
  });
}

/** Asks until the restore `id` was carried out. The server does not answer in between. */
export function useRestoreResult(id: string) {
  const { data } = useQuery({
    queryKey: [...KEY, "restore", id],
    queryFn: () => backupsService.status(),
    select: ({ last_restore }) => (last_restore?.id === id ? last_restore : undefined),
    retry: false,
    refetchInterval: 2000,
    refetchIntervalInBackground: true,
    networkMode: "always",
    gcTime: 0,
  });
  return data;
}

export function useSaveBackupSettings() {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: (settings: BackupSettings) => backupsService.saveSettings(settings),
    onSuccess: (settings) => {
      queryClient.setQueryData<BackupStatus>(KEY, (status) => status && { ...status, settings });
      // For the time of the next backup.
      return queryClient.invalidateQueries({ queryKey: KEY });
    },
  });
}

export function useCreateBackup() {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: (contents: BackupContents) => backupsService.create(contents),
    onSuccess: () => queryClient.invalidateQueries({ queryKey: KEY }),
  });
}

export function useDeleteBackup() {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: (fileName: string) => backupsService.remove(fileName),
    onSuccess: () => queryClient.invalidateQueries({ queryKey: KEY }),
  });
}

export function useUploadBackup() {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: (upload: FileUpload) => backupsService.upload(upload),
    onSuccess: () => queryClient.invalidateQueries({ queryKey: KEY }),
  });
}

export function useRestoreBackup() {
  return useMutation({
    mutationFn: (fileName: string) => backupsService.restore(fileName),
  });
}
