import { HttpResponse, http } from "msw";
import type { ArtistNames, SavedArtistNames } from "@/types";

export const artistsHandlers = [
  /** Knows " / " only. Tests that need more answer themselves. */
  http.get("/api/songs/artists/split", ({ request }) => {
    const credit = new URL(request.url).searchParams.get("credit") ?? "";
    return HttpResponse.json({ artists: credit.split(" / ").filter(Boolean) });
  }),

  http.get("/api/admin/artist-names", () => HttpResponse.json({ names: [] } satisfies ArtistNames)),

  http.put("/api/admin/artist-names", async ({ request }) => {
    const { names } = (await request.json()) as ArtistNames;
    return HttpResponse.json({ names, changed_songs: 0 } satisfies SavedArtistNames);
  }),
];
