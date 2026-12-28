import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { renewCovers } from "@/lib/cover-versions";
import { songsService } from "@/lib/services/songs";
import type {
  AlbumSelector,
  PaginatedArtists,
  PaginatedSongs,
  ScanReport,
  Song,
  SongDetails,
  UpdateSong,
} from "@/types";

function useInvalidateLibrary() {
  const queryClient = useQueryClient();
  return () => {
    queryClient.invalidateQueries({ queryKey: ["songs"] });
    queryClient.invalidateQueries({ queryKey: ["files"] });
  };
}

export function useSongs<T = Song[]>(select?: (songs: Song[]) => T) {
  return useQuery({
    queryKey: ["songs"],
    queryFn: () => songsService.list(),
    select,
  });
}

export function useSong(id: string) {
  return useQuery({
    queryKey: ["songs", id],
    queryFn: () => songsService.get(id),
    enabled: !!id,
  });
}

export function useSongDetails(id: string, options?: { enabled?: boolean }) {
  return useQuery<SongDetails>({
    queryKey: ["songs", id, "details"],
    queryFn: () => songsService.details(id),
    enabled: (options?.enabled ?? true) && !!id,
  });
}

export function useSongSearch(
  params: { q?: string; artist?: string; album?: string; page?: number; per_page?: number },
  options?: { enabled?: boolean },
) {
  return useQuery<PaginatedSongs>({
    queryKey: ["songs", "search", params],
    queryFn: () => songsService.search(params),
    placeholderData: (prev) => prev,
    ...(options?.enabled !== undefined ? { enabled: options.enabled } : {}),
  });
}

/** How many songs a choice adds, each one counted once, besides `songIds`, which are chosen one by one. */
export function useSongCount(
  params: { artistNames: string[]; albumSelectors: AlbumSelector[]; songIds: string[] },
  existing: Set<string>,
  options?: { enabled?: boolean },
) {
  return useQuery({
    queryKey: ["songs", "count", params, existing.size],
    queryFn: () =>
      songsService.countSongs({
        artist_names: params.artistNames,
        album_selectors: params.albumSelectors,
        exclude_ids: [...existing, ...params.songIds],
      }),
    placeholderData: (prev) => prev,
    enabled: options?.enabled,
  });
}

export function useArtists(params: { q?: string; page?: number; per_page?: number }, options?: { enabled?: boolean }) {
  return useQuery<PaginatedArtists>({
    queryKey: ["songs", "artists", params],
    queryFn: () => songsService.listArtists(params),
    placeholderData: (prev) => prev,
    ...(options?.enabled !== undefined ? { enabled: options.enabled } : {}),
  });
}

/** What becomes of a credit. While it is asked for, the answer before stays as placeholder. */
export function useArtistSplit(credit: string, options: { enabled: boolean }) {
  return useQuery({
    queryKey: ["songs", "artists", "split", credit],
    queryFn: () => songsService.splitArtists(credit),
    select: (split) => split.artists,
    placeholderData: (prev) => prev,
    retry: false,
    enabled: options.enabled && credit !== "",
  });
}

export function useDeleteSong() {
  const invalidate = useInvalidateLibrary();
  return useMutation({
    mutationFn: (id: string) => songsService.delete(id),
    onSuccess: invalidate,
  });
}

export function useDeleteSongsBatch() {
  const invalidate = useInvalidateLibrary();
  return useMutation({
    mutationFn: (ids: string[]) => songsService.deleteBatch(ids),
    onSuccess: invalidate,
  });
}

export function usePurgeMissingSongs() {
  const invalidate = useInvalidateLibrary();
  return useMutation({
    mutationFn: () => songsService.purgeMissing(),
    onSuccess: invalidate,
  });
}

export function useUploadSong() {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: (data: Parameters<typeof songsService.upload>[0]) => songsService.upload(data),
    onSuccess: () => queryClient.invalidateQueries({ queryKey: ["songs"] }),
  });
}

export function useUploadZip() {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: (data: { file: File; assign_to_all?: boolean; station_ids?: string[] }) => songsService.uploadZip(data),
    onSuccess: () => queryClient.invalidateQueries({ queryKey: ["songs"] }),
  });
}

export function useScanLibrary() {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: () => songsService.scan(),
    onSuccess: (report: ScanReport) => {
      if (!report.throttled && (report.added > 0 || report.renamed > 0 || report.marked_missing > 0)) {
        queryClient.invalidateQueries({ queryKey: ["songs"] });
      }
    },
  });
}

export function useUpdateSong() {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: async ({ id, data, writeToFile = false }: { id: string; data: UpdateSong; writeToFile?: boolean }) => {
      const song = await songsService.update(id, data);
      return writeToFile ? songsService.writeTags(id) : song;
    },
    // The library has changed even when the file could not be written.
    onSettled: () => queryClient.invalidateQueries({ queryKey: ["songs"] }),
  });
}

/** Replaces the cover in the file of a song, or removes it without a `file`. */
export function useChangeSongCover() {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: async ({ id, file }: { id: string; file: File | null }) => {
      if (file) await songsService.setCover(id, file);
      else await songsService.removeCover(id);
    },
    onSuccess: (_, { id }) => {
      const songs = queryClient.getQueryData<Song[]>(["songs"]) ?? [];
      const path = songs.find((song) => song.id === id)?.file_path;
      // Songs that share the file share the cover.
      const sharing = songs.filter((song) => song.id !== id && path && song.file_path === path);
      renewCovers([id, ...sharing.map((song) => song.id)]);
      for (const key of ["songs", "files", "playlists", "station-songs", "station-queue"]) {
        queryClient.invalidateQueries({ queryKey: [key] });
      }
    },
  });
}
