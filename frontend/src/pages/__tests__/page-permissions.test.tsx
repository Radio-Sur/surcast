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
import type { GlobalPermission, StationPermission } from "@/types/accounts";

function signIn(global: GlobalPermission[], stations: Record<string, StationPermission[]> = {}) {
  setupAuth({ role: "user", permissions: { all: false, global, every_station: [], stations } });
}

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
    http.get("/api/playlists", () => HttpResponse.json([fakePlaylist({ name: "Morning" })])),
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
    signIn(["library.view"]);
    render(<PlaylistsListPage />);
    const row = within((await screen.findByText("Morning", undefined, { timeout: 5000 })).closest("tr")!);
    expect(row.getAllByRole("button")).toHaveLength(1);
    expect(screen.queryByRole("button", { name: /new playlist/i })).not.toBeInTheDocument();
  });

  it("shows a playlist read-only", async () => {
    signIn(["library.view"]);
    openPlaylist();
    const row = within((await screen.findByText("Song one", undefined, { timeout: 5000 })).closest("tr")!);
    expect(row.queryByRole("button")).not.toBeInTheDocument();
    expect(screen.queryByRole("checkbox")).not.toBeInTheDocument();
    for (const name of [/^edit$/i, /add songs/i, /sort/i, /queue/i]) {
      expect(screen.queryByRole("button", { name })).not.toBeInTheDocument();
    }
  });

  it("queues a playlist only on stations whose queue the account manages", async () => {
    signIn(["library.view"], { rock: ["station.view"], jazz: ["station.queue"] });
    openPlaylist();
    await userEvent
      .setup({ delay: null, pointerEventsCheck: 0 })
      .click(await screen.findByRole("button", { name: /queue/i }, { timeout: 5000 }));
    const dialog = within(await screen.findByRole("dialog"));
    expect(await dialog.findByText("Jazz FM")).toBeVisible();
    expect(dialog.queryByText("Rock FM")).not.toBeInTheDocument();
  });
});
