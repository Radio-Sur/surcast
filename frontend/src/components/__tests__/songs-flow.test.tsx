import { HttpResponse, http } from "msw";
import { beforeEach, describe, expect, it } from "vitest";
import { fakeSong, fakeSongDetails } from "@/mocks/data";
import { server } from "@/mocks/server";
import { SongsPage } from "@/pages/songs";
import { render, screen, setupAuth, userEvent, waitFor } from "@/test/test-utils";

beforeEach(() => {
  server.resetHandlers();
  setupAuth();
});

describe("Songs Page", () => {
  it("shows empty library when no songs exist", async () => {
    server.use(http.get("/api/songs", () => HttpResponse.json([])));
    server.use(http.get("/api/stations", () => HttpResponse.json([])));
    render(<SongsPage />, { route: "/songs" });
    await waitFor(() => expect(screen.getByText(/no songs/i)).toBeInTheDocument(), { timeout: 5000 });
  });

  it("renders song list when songs are available", async () => {
    server.use(
      http.get("/api/songs", () =>
        HttpResponse.json([
          {
            id: "1",
            title: "Song A",
            artist: "Artist A",
            artists: ["Artist A"],
            album: "Album A",
            duration: 200,
            has_cover: false,
            station_ids: [],
          },
          {
            id: "2",
            title: "Song B",
            artist: "Artist B",
            artists: ["Artist B"],
            album: "Album B",
            duration: 180,
            has_cover: false,
            station_ids: [1],
          },
        ]),
      ),
      http.get("/api/stations", () => HttpResponse.json([])),
    );
    render(<SongsPage />, { route: "/songs" });
    await waitFor(() => expect(screen.getByText("Song A")).toBeInTheDocument(), { timeout: 5000 });
    expect(screen.getByText("Artist A")).toBeInTheDocument();
  });

  it("filters songs by search input", async () => {
    server.use(
      http.get("/api/songs", () =>
        HttpResponse.json([
          {
            id: "1",
            title: "Bohemian Rhapsody",
            artist: "Queen",
            artists: ["Queen"],
            album: "A Night at the Opera",
            duration: 354,
            has_cover: false,
            station_ids: [],
          },
          {
            id: "2",
            title: "Imagine",
            artist: "John Lennon",
            artists: ["John Lennon"],
            album: "Imagine",
            duration: 183,
            has_cover: false,
            station_ids: [],
          },
        ]),
      ),
      http.get("/api/stations", () => HttpResponse.json([])),
    );
    render(<SongsPage />, { route: "/songs" });
    await waitFor(() => expect(screen.getByText("Bohemian Rhapsody")).toBeInTheDocument(), { timeout: 5000 });
    const searchInput = screen.getByPlaceholderText(/search/i);
    const user = userEvent.setup();
    await user.type(searchInput, "Bohemian");
    expect(screen.getByText("Bohemian Rhapsody")).toBeInTheDocument();
    expect(screen.queryByText("Imagine")).not.toBeInTheDocument();
  });

  it("opens upload dialog when clicking upload button", async () => {
    server.use(http.get("/api/songs", () => HttpResponse.json([])));
    server.use(http.get("/api/stations", () => HttpResponse.json([])));
    render(<SongsPage />, { route: "/songs" });
    await waitFor(() => expect(screen.getByText(/no songs/i)).toBeInTheDocument(), { timeout: 5000 });
    const user = userEvent.setup();
    await user.click(screen.getByRole("button", { name: /upload/i }));
    expect(screen.getByRole("dialog")).toBeInTheDocument();
  });

  it("opens delete dialog and deletes a song", async () => {
    let deleteCalled = false;
    server.use(
      http.get("/api/songs", () =>
        HttpResponse.json([
          {
            id: "1",
            title: "Song A",
            artist: "Artist A",
            artists: ["Artist A"],
            album: "Album A",
            duration: 200,
            has_cover: false,
            station_ids: [],
          },
        ]),
      ),
      http.get("/api/stations", () => HttpResponse.json([])),
      http.delete("/api/songs/1", () => {
        deleteCalled = true;
        return HttpResponse.json({ success: true });
      }),
    );
    render(<SongsPage />, { route: "/songs" });
    await waitFor(() => expect(screen.getByText("Song A")).toBeInTheDocument(), { timeout: 5000 });
    const user = userEvent.setup();
    const deleteBtn = screen.getAllByRole("button").find((b) => b.querySelector('[data-testid="DeleteIcon"]'));
    expect(deleteBtn).toBeTruthy();
    await user.click(deleteBtn!);
    await screen.findByRole("dialog");
    await user.click(screen.getByRole("button", { name: /delete/i }));
    await waitFor(() => expect(deleteCalled).toBe(true), { timeout: 3000 });
  });

  it("cancels song delete dialog", async () => {
    server.use(
      http.get("/api/songs", () =>
        HttpResponse.json([
          {
            id: "1",
            title: "Song A",
            artist: "Artist A",
            artists: ["Artist A"],
            album: "Album A",
            duration: 200,
            has_cover: false,
            station_ids: [],
          },
        ]),
      ),
      http.get("/api/stations", () => HttpResponse.json([])),
    );
    render(<SongsPage />, { route: "/songs" });
    await waitFor(() => expect(screen.getByText("Song A")).toBeInTheDocument(), { timeout: 5000 });
    const user = userEvent.setup();
    const deleteBtn = screen.getAllByRole("button").find((b) => b.querySelector('[data-testid="DeleteIcon"]'));
    await user.click(deleteBtn!);
    expect(screen.getByRole("dialog")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: /cancel/i }));
    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument(), { timeout: 3000 });
  });

  it("shows only missing songs when the missing filter is active", async () => {
    server.use(
      http.get("/api/songs", () =>
        HttpResponse.json([
          {
            id: "1",
            title: "Present Song",
            artist: "Artist A",
            artists: ["Artist A"],
            album: "Album A",
            duration: 200,
            has_cover: false,
            station_ids: [],
            file_path: "present.mp3",
            missing_since: null,
          },
          {
            id: "2",
            title: "Gone Song",
            artist: "Artist B",
            artists: ["Artist B"],
            album: "Album B",
            duration: 180,
            has_cover: false,
            station_ids: [],
            file_path: "gone.mp3",
            missing_since: "2026-02-01T00:00:00Z",
          },
        ]),
      ),
      http.get("/api/stations", () => HttpResponse.json([])),
    );
    render(<SongsPage />, { route: "/songs" });
    await waitFor(() => expect(screen.getByText("Present Song")).toBeInTheDocument(), { timeout: 5000 });
    const user = userEvent.setup();
    const toggle = screen.getByRole("button", { name: /show missing only/i });
    await user.click(toggle);
    // Active filter uses the accent fill with contrast text, not accent text
    // on an accent background.
    expect(toggle).toHaveClass("MuiChip-filled", "MuiChip-colorPrimary");
    expect(getComputedStyle(toggle).color).not.toBe(getComputedStyle(toggle).backgroundColor);
    expect(screen.getByText("Gone Song")).toBeInTheDocument();
    expect(screen.queryByText("Present Song")).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: /delete all missing/i })).toBeInTheDocument();
  });

  it("opens the song details dialog with file metadata", async () => {
    server.use(
      http.get("/api/songs", () =>
        HttpResponse.json([
          {
            id: "1",
            title: "Song A",
            artist: "Artist A",
            artists: ["Artist A"],
            album: "Album A",
            duration: 200,
            has_cover: false,
            station_ids: [],
            file_path: "folder/song-a.mp3",
            missing_since: null,
          },
        ]),
      ),
      http.get("/api/songs/1/details", () =>
        HttpResponse.json(fakeSongDetails({ id: "1", title: "Song A", file_path: "folder/song-a.mp3" })),
      ),
      http.get("/api/stations", () => HttpResponse.json([])),
    );
    render(<SongsPage />, { route: "/songs" });
    await waitFor(() => expect(screen.getByText("Song A")).toBeInTheDocument(), { timeout: 5000 });
    const user = userEvent.setup();
    const infoBtn = screen.getAllByRole("button").find((b) => b.querySelector('[data-testid="InfoOutlinedIcon"]'));
    expect(infoBtn).toBeTruthy();
    await user.click(infoBtn!);
    await waitFor(() => expect(screen.getByText("folder/song-a.mp3")).toBeInTheDocument(), { timeout: 5000 });
  });

  it("asks before it deletes the selected songs, and only those that are shown", async () => {
    const deleted: string[][] = [];
    const songs = [
      fakeSong({ id: "1", title: "Alpha", file_path: "a.mp3" }),
      fakeSong({ id: "2", title: "Beta", file_path: "b.mp3" }),
      fakeSong({ id: "3", title: "Beta Two", file_path: "c.mp3" }),
    ];
    server.use(
      http.get("/api/songs", () => HttpResponse.json(songs)),
      http.get("/api/stations", () => HttpResponse.json([])),
      http.delete("/api/songs/batch", async ({ request }) => {
        deleted.push(((await request.json()) as { ids: string[] }).ids);
        return new HttpResponse(null, { status: 204 });
      }),
    );
    render(<SongsPage />, { route: "/songs" });
    const user = userEvent.setup();
    await user.click(await screen.findByRole("checkbox", { name: "Alpha" }, { timeout: 5000 }));
    await user.click(screen.getByRole("checkbox", { name: "Beta" }));
    expect(screen.getByRole("button", { name: "Delete selected (2)" })).toBeInTheDocument();

    // Alpha is selected, but nobody sees it any more.
    await user.type(screen.getByPlaceholderText(/search/i), "beta");
    await user.click(screen.getByRole("button", { name: "Delete selected (1)" }));
    const dialog = await screen.findByRole("dialog");
    expect(dialog).toHaveTextContent("1 song will be permanently deleted");
    expect(dialog).toHaveTextContent("Its audio file will be deleted, too.");
    await user.click(screen.getByRole("button", { name: "Cancel" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
    expect(deleted).toEqual([]);

    await user.click(screen.getByRole("button", { name: "Delete selected (1)" }));
    await user.click(await screen.findByRole("button", { name: "Delete" }));
    await waitFor(() => expect(deleted).toEqual([["2"]]));
    expect(await screen.findByText("Deleted 1 song.")).toBeInTheDocument();
  });

  it("selects all songs that are shown", async () => {
    const songs = [fakeSong({ id: "1", title: "Alpha" }), fakeSong({ id: "2", title: "Beta" })];
    server.use(
      http.get("/api/songs", () => HttpResponse.json(songs)),
      http.get("/api/stations", () => HttpResponse.json([])),
    );
    render(<SongsPage />, { route: "/songs" });
    const user = userEvent.setup();
    const all = await screen.findByRole("checkbox", { name: "Select all" }, { timeout: 5000 });
    await screen.findByText("Alpha");
    await user.type(screen.getByPlaceholderText(/search/i), "alpha");
    await user.click(all);
    expect(all).toBeChecked();
    expect(screen.getByRole("button", { name: "Delete selected (1)" })).toBeInTheDocument();
    await user.clear(screen.getByPlaceholderText(/search/i));
    expect(all).not.toBeChecked();
    expect(screen.getByRole("checkbox", { name: "Beta" })).not.toBeChecked();
  });
});
