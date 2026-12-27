import { httpClient } from "@/lib/api";
import type { HttpClient } from "@/lib/http-client";
import type { Song } from "@/types";
import type { DuplicatePage, MergeSongs } from "@/types/duplicates";

export function createDuplicatesService(client: HttpClient) {
  return {
    list: (page: number, perPage: number) =>
      client.get<DuplicatePage>(
        `/songs/duplicates?${new URLSearchParams({ page: String(page), per_page: String(perPage) })}`,
      ),
    merge: (data: MergeSongs) => client.post<Song>("/songs/duplicates/merge", data),
    dismiss: (songIds: string[]) => client.post("/songs/duplicates/dismiss", { song_ids: songIds }),
  };
}

export const duplicatesService = createDuplicatesService(httpClient);

/** Address of a song for `<audio>`, which cannot send headers. */
export function songFileUrl(songId: string, token: string | null) {
  return `/api/songs/${songId}/file?${new URLSearchParams({ token: token ?? "" })}`;
}
