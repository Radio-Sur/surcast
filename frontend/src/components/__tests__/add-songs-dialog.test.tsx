import { configure, fireEvent } from "@testing-library/react";
import { HttpResponse, http } from "msw";
import { beforeEach, expect, it, vi } from "vitest";
import { AddSongsDialog } from "@/components/add-songs-dialog";
import { countSongsByArtist } from "@/lib/artists";
import { fakeSong } from "@/mocks/data";
import { server } from "@/mocks/server";
import { render, screen, setupAuth, waitFor, within } from "@/test/test-utils";
import type { Song } from "@/types";

configure({ asyncUtilTimeout: 5000 });

const shared = fakeSong({
  id: "shared",
  title: "Turn Me On",
  artist: "Oliver Heldens / Hi-Lo",
  artists: ["Oliver Heldens", "Hi-Lo"],
  album: "Singles",
});
const songs = [
  shared,
  fakeSong({ id: "hilo", title: "Renegade", artist: "Hi-Lo", album: "Singles" }),
  fakeSong({ id: "oliver", title: "Gecko", artist: "Oliver Heldens", album: "Gecko EP" }),
];

const by = (name: string) => songs.filter((song) => song.artists.includes(name));

beforeEach(() => {
  // Without a session AuthProvider drops every query, the ones of the dialog included.
  setupAuth();
  server.use(
    http.get("/api/songs/artists", () =>
      HttpResponse.json({
        artists: ["Hi-Lo", "Oliver Heldens"].map((name) => ({ name, album_count: 1, song_count: by(name).length })),
        total: 2,
        page: 1,
        per_page: 15,
      }),
    ),
    http.get("/api/songs/search", ({ request }) => {
      const found = by(new URL(request.url).searchParams.get("artist") ?? "");
      return HttpResponse.json({ songs: found, total: found.length, page: 1, per_page: 200 });
    }),
    http.post("/api/songs/count", async ({ request }) => {
      const body = (await request.json()) as { artist_names: string[]; exclude_ids: string[] };
      const ids = new Set(body.artist_names.flatMap((name) => by(name).map((song) => song.id)));
      for (const id of body.exclude_ids) ids.delete(id);
      return HttpResponse.json({ count: ids.size });
    }),
  );
});

function open(existing: Song[] = []) {
  const onAdd = vi.fn().mockResolvedValue(undefined);
  render(
    <AddSongsDialog
      open
      onClose={vi.fn()}
      onAdd={onAdd}
      isPending={false}
      existingSongIds={new Set(existing.map((song) => song.id))}
      existingArtistCounts={countSongsByArtist(existing)}
      title="Add songs"
      searchPlaceholder="Search"
      addLabel={(count) => `Add ${count}`}
      emptyLabel="Nothing"
    />,
  );
  return onAdd;
}

/** The entry with this text, as long as its name stands there only once. */
const entry = (name: string) => screen.getByText(name).closest(".MuiListItemButton-root") as HTMLElement;

it("counts and adds a song of two chosen artists once, also when it is chosen itself", async () => {
  const onAdd = open();
  await screen.findByText("Hi-Lo");
  fireEvent.click(entry("Hi-Lo"));
  fireEvent.click((await screen.findByText("Singles")).closest(".MuiListItemButton-root") as HTMLElement);
  await screen.findByText("Turn Me On");

  // Through the artist whose entry is closed.
  fireEvent.click(within(entry("Oliver Heldens")).getByRole("checkbox"));
  expect(within(entry("Turn Me On")).getByRole("checkbox")).toBeChecked();
  expect(within(entry("Renegade")).getByRole("checkbox")).not.toBeChecked();
  expect(await screen.findByRole("button", { name: "Add 2" })).toBeEnabled();

  fireEvent.click(within(entry("Hi-Lo")).getByRole("checkbox"));
  expect(await screen.findByRole("button", { name: "Add 3" })).toBeEnabled();

  fireEvent.click(entry("Turn Me On"));
  await waitFor(() => expect(screen.getByText("Selected: 3")).toBeInTheDocument());
  fireEvent.click(screen.getByRole("button", { name: "Add 3" }));
  expect(onAdd).toHaveBeenCalledExactlyOnceWith({
    songIds: ["shared"],
    artistNames: ["Oliver Heldens", "Hi-Lo"],
    albumSelectors: [],
  });
});

it("knows that all songs an artist takes part in are there already", async () => {
  open([shared, songs[2]]);
  await screen.findByText("Oliver Heldens");
  expect(within(entry("Oliver Heldens")).getByText("Already added")).toBeInTheDocument();
  expect(within(entry("Hi-Lo")).queryByText("Already added")).not.toBeInTheDocument();
});
