import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { azuracastService } from "@/lib/services/azuracast";
import type { FileUpload } from "@/lib/upload-file";
import type { AzuracastArchive, AzuracastSelection } from "@/types/azuracast";

const STATUS = ["azuracast", "status"];

export function useAzuracast() {
  return useQuery({
    queryKey: STATUS,
    queryFn: () => azuracastService.status(),
    // Often while something happens, otherwise to notice archives that were copied to the server.
    refetchInterval: ({ state: { data } }) =>
      data?.running || data?.archives.some(({ state }) => state === "reading") ? 1000 : 30_000,
  });
}

/** What is in an archive. It can only change together with the time of the file. */
export function useAzuracastContents({ file_name, modified_at }: AzuracastArchive) {
  return useQuery({
    queryKey: ["azuracast", "contents", file_name, modified_at],
    queryFn: () => azuracastService.contents(file_name),
    staleTime: Number.POSITIVE_INFINITY,
  });
}

export function useUploadArchive() {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: (upload: FileUpload) => azuracastService.upload(upload),
    onSuccess: () => queryClient.invalidateQueries({ queryKey: STATUS }),
  });
}

export function useDeleteArchive() {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: (fileName: string) => azuracastService.remove(fileName),
    onSuccess: () => queryClient.invalidateQueries({ queryKey: STATUS }),
  });
}

export function useStartImport() {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: ({ fileName, selection }: { fileName: string; selection: AzuracastSelection }) =>
      azuracastService.start(fileName, selection),
    onSuccess: () => queryClient.invalidateQueries({ queryKey: STATUS }),
  });
}

export function useCancelImport() {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: () => azuracastService.cancel(),
    onSuccess: () => queryClient.invalidateQueries({ queryKey: STATUS }),
  });
}
