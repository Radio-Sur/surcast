import { HttpResponse, http } from "msw";
import { Route, Routes } from "react-router-dom";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { fakeDirectoryListing, fakeFileEntry, fakeFolderEntry, fakePlaylist, fakeSong } from "@/mocks/data";
import { server } from "@/mocks/server";
import { FilesPage } from "@/pages/files";
import { PlaylistDetailPage } from "@/pages/playlists/detail";
import { PlaylistsListPage } from "@/pages/playlists/list";
import { SongsPage } from "@/pages/songs";
import { render, screen, setupAuth, userEvent, within } from "@/test/test-utils";
import type { GlobalPermission, PlaylistPermission, StationPermission } from "@/types/accounts";

function signIn(
  global: GlobalPermission[],
  stations: Record<string, StationPermission[]> = {},
  playlists: Record<string, PlaylistPermission[]> = {},
) {
  setupAuth({
    role: "user",
    permissions: { all: false, global, every_station: [], stations, every_playlist: [], playlists },
  });
}

const viewed = { p1: ["playlist.view"] } satisfies Record<string, PlaylistPermission[]>;

const scanned = vi.fn();

beforeEach(() => {
  scanned.mockClear();
  server.use(
    http.get("/api/songs", () => HttpResponse.json([fakeSong({ title: "Song one" })])),
    http.post("/api/songs/scan", () => {
      scanned();
      return HttpResponse.json({ throttled: true });
    }),
    http.get("/api/files/folders", () => HttpResponse.json([])),
    http.get("/api/files", () =>
      HttpResponse.json(
        fakeDirectoryListing({
          folders: [fakeFolderEntry({ name: "Rock" })],
          files: [fakeFileEntry({ name: "a.txt" })],
        }),
      ),
    ),
    http.get("/api/stations", () =>
      HttpResponse.json([
        { id: "rock", name: "Rock FM", description: "" },
        { id: "jazz", name: "Jazz FM", description: "" },
      ]),
    ),
    http.get("/api/playlists", () => HttpResponse.json([fakePlaylist({ id: "p1", name: "Morning" })])),
    http.get("/api/playlists/:id", () =>
      HttpResponse.json(fakePlaylist({ id: "p1", slug: "morning", name: "Morning", song_count: 1 })),
    ),
    http.get("/api/playlists/:id/songs", () =>
      HttpResponse.json({
        songs: [
          {
            id: "ps1",
            file_name: "one.mp3",
            playlist_id: "p1",
            song_id: "s1",
            position: 0,
            title: "Song one",
            artist: "",
            artists: [],
            album: "",
            duration: 10,
            has_cover: false,
            mime_type: "audio/mpeg",
          },
        ],
        total: 1,
        page: 1,
        per_page: 50,
      }),
    ),
  );
});

function openPlaylist() {
  render(
    <Routes>
      <Route path="/playlists/:id" element={<PlaylistDetailPage />} />
    </Routes>,
    { route: "/playlists/morning" },
  );
}

describe("Songs", () => {
  it("only shows the library to accounts that may browse it", async () => {
    signIn(["library.view"]);
    render(<SongsPage />);
    const row = within((await screen.findByText("Song one", undefined, { timeout: 5000 })).closest("tr")!);
    expect(row.getAllByRole("button").map((button) => button.getAttribute("aria-label"))).toEqual(["Details"]);
    expect(screen.queryByRole("checkbox")).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /upload/i })).not.toBeInTheDocument();
    // Scanning changes the library, so the server would refuse it.
    expect(scanned).not.toHaveBeenCalled();
  });

  it("offers an upload only for stations the account may program", async () => {
    signIn(["library.view", "library.edit"], { rock: ["station.programming"], jazz: ["station.queue"] });
    render(<SongsPage />);
    await screen.findByText("Song one", undefined, { timeout: 5000 });
    expect(screen.queryByRole("button", { name: "Delete" })).not.toBeInTheDocument();
    await userEvent
      .setup({ delay: null, pointerEventsCheck: 0 })
      .click(screen.getByRole("button", { name: /upload/i }));
    expect(await screen.findByRole("checkbox", { name: "Rock FM" })).toBeInTheDocument();
    expect(screen.queryByRole("checkbox", { name: "Jazz FM" })).not.toBeInTheDocument();
  });
});

describe("Files", () => {
  it("separates moving from deleting", async () => {
    signIn(["library.view", "library.delete"]);
    render(<FilesPage />);
    const row = within((await screen.findByText("Rock", undefined, { timeout: 5000 })).closest("tr")!);
    expect(screen.queryByRole("button", { name: "New folder" })).not.toBeInTheDocument();
    await userEvent.setup({ delay: null, pointerEventsCheck: 0 }).click(row.getByRole("button"));
    const items = await screen.findAllByRole("menuitem");
    expect(items.map((item) => item.textContent)).toEqual(["Open", "Delete"]);
  });
});

describe("Playlists", () => {
  it("lists playlists without the means to change them", async () => {
    signIn(["library.view"], {}, viewed);
    render(<PlaylistsListPage />);
    const row = within((await screen.findByText("Morning", undefined, { timeout: 5000 })).closest("tr")!);
    expect(row.getAllByRole("button")).toHaveLength(1);
    expect(screen.queryByRole("button", { name: /new playlist/i })).not.toBeInTheDocument();
  });

  it("shows a playlist read-only", async () => {
    signIn(["library.view"], {}, viewed);
    openPlaylist();
    const row = within((await screen.findByText("Song one", undefined, { timeout: 5000 })).closest("tr")!);
    expect(row.queryByRole("button")).not.toBeInTheDocument();
    expect(screen.queryByRole("checkbox")).not.toBeInTheDocument();
    for (const name of [/^edit$/i, /add songs/i, /sort/i, /queue/i]) {
      expect(screen.queryByRole("button", { name })).not.toBeInTheDocument();
    }
  });

  it("queues a playlist only on stations whose queue the account manages", async () => {
    signIn(["library.view"], { rock: ["station.view"], jazz: ["station.queue"] }, viewed);
    openPlaylist();
    await userEvent
      .setup({ delay: null, pointerEventsCheck: 0 })
      .click(await screen.findByRole("button", { name: /queue/i }, { timeout: 5000 }));
    const dialog = within(await screen.findByRole("dialog"));
    expect(await dialog.findByText("Jazz FM")).toBeVisible();
    expect(dialog.queryByText("Rock FM")).not.toBeInTheDocument();
  });

  it("offers to delete only the playlists that may be deleted", async () => {
    signIn(["playlists.create"], {}, { p1: ["playlist.view", "playlist.delete"], p2: ["playlist.edit"] });
    server.use(
      http.get("/api/playlists", () =>
        HttpResponse.json([fakePlaylist({ id: "p1", name: "Morning" }), fakePlaylist({ id: "p2", name: "Evening" })]),
      ),
    );
    render(<PlaylistsListPage />);
    const buttons = async (name: string) =>
      within((await screen.findByText(name, undefined, { timeout: 5000 })).closest("tr")!).getAllByRole("button");
    expect(await buttons("Morning")).toHaveLength(2);
    expect(await buttons("Evening")).toHaveLength(1);
    expect(screen.getByRole("button", { name: /new playlist/i })).toBeInTheDocument();
  });

  it.each([
    ["playlist.songs", ["library.view"], ["Add Songs", "Sort by file name"], true],
    // Songs are chosen from the library.
    ["playlist.songs", [], ["Sort by file name"], true],
    ["playlist.edit", ["library.view"], ["Edit"], false],
    ["playlist.delete", ["library.view"], [], false],
  ] satisfies [PlaylistPermission, GlobalPermission[], string[], boolean][])(
    "opens with %s and %j what belongs to it",
    async (permission, global, buttons, songs) => {
      signIn(global, {}, { p1: [permission], other: ["playlist.songs", "playlist.edit"] });
      openPlaylist();
      const row = within((await screen.findByText("Song one", undefined, { timeout: 5000 })).closest("tr")!);
      const found = ["Add Songs", "Edit", "Sort by file name"].filter((name) => screen.queryByRole("button", { name }));
      expect(found).toEqual(buttons);
      expect(row.queryAllByRole("checkbox")).toHaveLength(songs ? 1 : 0);
    },
  );

  it("tells playlists with the same slug apart", async () => {
    signIn([], {}, { p1: ["playlist.view"], p2: ["playlist.view"] });
    server.use(
      http.get("/api/playlists", () =>
        HttpResponse.json([
          fakePlaylist({ id: "p1", slug: "hits", name: "Hits" }),
          fakePlaylist({ id: "p2", slug: "hits", name: "Hits!" }),
        ]),
      ),
      http.get("/api/playlists/:id", ({ params }) =>
        HttpResponse.json(fakePlaylist({ id: params.id as string, slug: "hits", name: `Opened ${params.id}` })),
      ),
    );
    render(
      <Routes>
        <Route path="/playlists" element={<PlaylistsListPage />} />
        <Route path="/playlists/:id" element={<PlaylistDetailPage />} />
      </Routes>,
      { route: "/playlists" },
    );
    await userEvent
      .setup({ delay: null, pointerEventsCheck: 0 })
      .click(await screen.findByText("Hits!", undefined, { timeout: 5000 }));
    expect(await screen.findByText("Opened p2")).toBeInTheDocument();
  });
});
