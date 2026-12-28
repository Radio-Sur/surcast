import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { songsService } from "@/lib/services/songs";
import type { ArtistNames } from "@/types";

export function useArtistNames() {
  return useQuery({
    queryKey: ["artist-names"],
    queryFn: () => songsService.artistNames(),
  });
}

export function useSaveArtistNames() {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: (names: string[]) => songsService.saveArtistNames(names),
    onSuccess: ({ names }) => {
      queryClient.setQueryData<ArtistNames>(["artist-names"], { names });
      // Credits are split in another way now, those of songs and those that are tried out.
      for (const key of ["songs", "station-songs", "playlists"]) {
        queryClient.invalidateQueries({ queryKey: [key] });
      }
    },
  });
}
