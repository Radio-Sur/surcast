import { httpClient } from "@/lib/api";
import { ErrorCode } from "@/lib/error-codes";
import type { HttpClient } from "@/lib/http-client";
import { acceptedFileName, type FileUpload, uploadFile } from "@/lib/upload-file";
import type { AzuracastArchive, AzuracastContents, AzuracastSelection, AzuracastStatus } from "@/types/azuracast";

export const ARCHIVE_ENDINGS = [".zip", ".tar.gz", ".tgz", ".tar.zst", ".tzst"];

const archiveUrl = (fileName: string) => `/admin/azuracast/${encodeURIComponent(fileName)}`;

export function createAzuracastService(client: HttpClient) {
  return {
    status: () => client.get<AzuracastStatus>("/admin/azuracast"),
    contents: (fileName: string) => client.get<AzuracastContents>(`${archiveUrl(fileName)}/contents`),
    /** The id of `last_import` once it has ended. */
    start: (fileName: string, selection: AzuracastSelection) =>
      client.post<{ id: string }>(`${archiveUrl(fileName)}/import`, selection),
    cancel: () => client.post<void>("/admin/azuracast/cancel"),
    remove: (fileName: string) => client.delete(archiveUrl(fileName)),
    upload: async (upload: FileUpload) => {
      const name = uploadName(upload.file.name);
      // The server would refuse it as well, but maybe only after many gigabytes.
      if (!name) throw Object.assign(new Error("Not an archive"), { code: ErrorCode.AZURACAST_NAME_INVALID });
      return uploadFile<AzuracastArchive>("/admin/azuracast/upload", name, "application/octet-stream", upload);
    },
  };
}

export const azuracastService = createAzuracastService(httpClient);

/** Nothing for files that are no archives. */
export function uploadName(name: string) {
  // Some browsers number downloads in the middle of a double ending: `name.tar(1).gz`.
  const numbered = name.replace(/(\.tar)( ?\(\d+\))(\.(?:gz|zst))$/i, "$2$1$3");
  const ending = ARCHIVE_ENDINGS.find((ending) => numbered.toLowerCase().endsWith(ending));
  return ending && acceptedFileName(numbered.slice(0, -ending.length), ending, "azuracast");
}
