import { configure } from "@testing-library/react";
import { HttpResponse, http } from "msw";
import { beforeEach, describe, expect, it } from "vitest";
import i18n from "@/i18n";
import { server } from "@/mocks/server";
import { SongsPage } from "@/pages/songs";
import { render, screen, setupAuth, userEvent, waitFor, within } from "@/test/test-utils";
import type { DuplicateCandidate, DuplicateGroup, MergeSongs } from "@/types/duplicates";

configure({ asyncUtilTimeout: 5000 });

const ROUTE = "/songs?view=duplicates";

function candidate(overrides: Partial<DuplicateCandidate>): DuplicateCandidate {
  return {
    id: "a",
    title: "Smooth",
    artist: "Santana",
    album: "",
    duration: 245,
    file_path: "a.mp3",
    format: "mp3",
    file_size: 5_000_000,
    bitrate_kbps: 192,
    loudness: -9.5,
    has_cover: false,
    missing_since: null,
    valid_from: null,
    valid_until: null,
    created_at: "2026-01-01T00:00:00Z",
    playlists: [],
    stations: [],
    plays: 0,
    ...overrides,
  };
}

/** Serves these groups, and none of a merged or dismissed one. */
function serve(groups: DuplicateGroup[], unexamined = 0) {
  const merged: MergeSongs[] = [];
  const dismissed: string[][] = [];
  let left = groups;
  const drop = (id: string) => {
    left = left.filter((group) => !group.songs.some((song) => song.id === id));
  };
  server.use(
    http.get("/api/songs/duplicates", () =>
      HttpResponse.json({ groups: left, total: left.length, unexamined, page: 1, per_page: 20 }),
    ),
    http.post("/api/songs/duplicates/merge", async ({ request }) => {
      const body = (await request.json()) as MergeSongs;
      merged.push(body);
      drop(body.keep);
      return HttpResponse.json({ id: body.keep });
    }),
    http.post("/api/songs/duplicates/dismiss", async ({ request }) => {
      const { song_ids } = (await request.json()) as { song_ids: string[] };
      dismissed.push(song_ids);
      drop(song_ids[0]);
      return new HttpResponse(null, { status: 204 });
    }),
  );
  return { merged, dismissed };
}

const pair: DuplicateGroup = {
  kind: "same_audio",
  suggested_id: "b",
  songs: [
    candidate({ id: "a", file_path: "old/a.mp3" }),
    candidate({
      id: "b",
      file_path: "b.mp3",
      plays: 3,
      playlists: [{ id: "p", name: "Hits" }],
      stations: [{ id: "s", name: "Radio One" }],
    }),
  ],
};

beforeEach(async () => {
  await i18n.changeLanguage("en");
  setupAuth();
});

describe("duplicates", () => {
  it("shows what is needed to decide and merges after naming the files", async () => {
    const { merged } = serve([pair], 7);
    render(<SongsPage />, { route: ROUTE });
    const user = userEvent.setup();
    const group = await screen.findByRole("listitem", { name: "Santana – Smooth" });
    expect(screen.getByText(/The audio of 7 songs is still being examined/)).toBeInTheDocument();
    expect(within(group).getByText("Same audio")).toBeInTheDocument();
    expect(within(group).getByText(/MP3 · 192 kbps · 4\.8 MB · 4:05 · -9\.5 LUFS · no cover · 3 plays/)).toBeVisible();
    expect(within(group).getByText("Playlists: Hits · Stations: Radio One")).toBeInTheDocument();
    expect(within(group).getByRole("radio", { name: "Keep b.mp3" })).toBeChecked();
    // Nothing to leave out in a pair.
    expect(within(group).queryByRole("checkbox")).not.toBeInTheDocument();

    await user.click(within(group).getByRole("button", { name: "Merge" }));
    const dialog = await screen.findByRole("dialog", { name: "Merge these songs?" });
    expect(dialog).toHaveTextContent("b.mp3 stays");
    expect(within(dialog).getByText("This file will be deleted:")).toBeInTheDocument();
    expect(within(dialog).getByRole("listitem")).toHaveTextContent("old/a.mp3");
    expect(merged).toEqual([]);
    await user.click(within(dialog).getByRole("button", { name: "Merge" }));

    expect(await screen.findByText("No duplicates found.")).toBeInTheDocument();
    expect(merged).toEqual([{ keep: "b", remove: ["a"] }]);
    expect(await screen.findByText("Songs merged.")).toBeInTheDocument();
  });

  it("keeps the chosen song and leaves out others", async () => {
    const songs = [
      candidate({ id: "a", file_path: "a.mp3" }),
      candidate({ id: "b", file_path: "b.mp3" }),
      candidate({ id: "c", file_path: "c.mp3" }),
      // Shares the file of the song that stays.
      candidate({ id: "d", file_path: "a.mp3" }),
      candidate({ id: "e", file_path: "gone.mp3", missing_since: "2026-02-01T00:00:00Z" }),
    ];
    const { merged } = serve([{ kind: "similar", suggested_id: "b", songs }]);
    render(<SongsPage />, { route: ROUTE });
    const user = userEvent.setup();
    expect(await screen.findByRole("radio", { name: "Keep gone.mp3" })).toBeDisabled();
    await user.click(screen.getAllByRole("radio", { name: "Keep a.mp3" })[0]);
    await user.click(screen.getByRole("checkbox", { name: "Merge c.mp3" }));
    await user.click(screen.getByRole("button", { name: "Merge" }));
    const dialog = await screen.findByRole("dialog");
    expect(
      within(dialog)
        .getAllByRole("listitem")
        .map((item) => item.textContent),
    ).toEqual(["b.mp3"]);
    await user.click(within(dialog).getByRole("button", { name: "Merge" }));
    await waitFor(() => expect(merged).toEqual([{ keep: "a", remove: ["b", "d", "e"] }]));
  });

  it("marks songs that are not valid today and warns before one of them is kept", async () => {
    const songs = [
      candidate({ id: "a", file_path: "old.mp3", valid_until: "2020-12-31" }),
      candidate({ id: "b", file_path: "later.mp3", valid_from: "2999-01-01" }),
      candidate({ id: "c", file_path: "now.mp3", valid_from: "2020-01-01", valid_until: "2999-12-31" }),
    ];
    const { merged } = serve([{ kind: "same_audio", suggested_id: "c", songs }]);
    render(<SongsPage />, { route: ROUTE });
    const user = userEvent.setup();
    expect(await screen.findByText("Expired")).toBeInTheDocument();
    expect(screen.getByText("Not valid yet")).toBeInTheDocument();
    expect(screen.getAllByText(/^Airs only/)).toHaveLength(3);

    for (const [path, warning] of [
      ["now.mp3", null],
      ["old.mp3", /was valid until .*2020/],
      ["later.mp3", /is not valid before .*2999/],
    ] as const) {
      await user.click(screen.getByRole("radio", { name: `Keep ${path}` }));
      await user.click(screen.getByRole("button", { name: "Merge" }));
      const dialog = within(await screen.findByRole("dialog"));
      if (warning) expect(dialog.getByRole("alert")).toHaveTextContent(warning);
      else expect(dialog.queryByRole("alert")).not.toBeInTheDocument();
      await user.click(dialog.getByRole("button", { name: "Cancel" }));
      await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
    }
    expect(merged).toEqual([]);
  });

  it("plays one file at a time", async () => {
    serve([pair]);
    render(<SongsPage />, { route: ROUTE });
    const user = userEvent.setup();
    const players = () => Array.from(document.querySelectorAll("audio"), (player) => player.getAttribute("src"));
    await user.click(await screen.findByRole("button", { name: "Play old/a.mp3" }));
    expect(players()).toEqual(["/api/songs/a/file?token=mock-token"]);
    await user.click(screen.getByRole("button", { name: "Play b.mp3" }));
    expect(players()).toEqual(["/api/songs/b/file?token=mock-token"]);
    await user.click(screen.getByRole("button", { name: "Stop b.mp3" }));
    expect(players()).toEqual([]);
  });

  it("remembers what is not a duplicate", async () => {
    const { dismissed } = serve([pair]);
    render(<SongsPage />, { route: ROUTE });
    const user = userEvent.setup();
    await user.click(await screen.findByRole("button", { name: "Not a duplicate" }));
    expect(await screen.findByText("No duplicates found.")).toBeInTheDocument();
    expect(dismissed).toEqual([["a", "b"]]);
  });

  it("explains why a song on air is not merged", async () => {
    serve([pair]);
    server.use(
      http.post("/api/songs/duplicates/merge", () =>
        HttpResponse.json({ error: "x", code: "SONG_ON_AIR", category: "conflict" }, { status: 409 }),
      ),
    );
    render(<SongsPage />, { route: ROUTE });
    const user = userEvent.setup();
    await user.click(await screen.findByRole("button", { name: "Merge" }));
    await user.click(within(await screen.findByRole("dialog")).getByRole("button", { name: "Merge" }));
    expect(await screen.findByText(/The song is on air/)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Play b.mp3" })).toBeInTheDocument();
  });

  it("offers only what the account may do", async () => {
    setupAuth({
      role: "user",
      permissions: {
        all: false,
        global: ["library.view"],
        every_station: [],
        stations: {},
        every_playlist: [],
        playlists: {},
      },
    });
    serve([pair]);
    render(<SongsPage />, { route: ROUTE });
    expect(await screen.findByRole("button", { name: "Play b.mp3" })).toBeInTheDocument();
    for (const role of ["radio", "checkbox"]) expect(screen.queryByRole(role)).not.toBeInTheDocument();
    for (const name of ["Merge", "Not a duplicate"]) {
      expect(screen.queryByRole("button", { name })).not.toBeInTheDocument();
    }
  });

  it("is not offered to demo accounts", async () => {
    setupAuth({ role: "demo" });
    server.use(http.get("/api/songs", () => HttpResponse.json([])));
    render(<SongsPage />, { route: ROUTE });
    expect(await screen.findByText(/no songs yet/i)).toBeInTheDocument();
    expect(screen.queryByRole("tab")).not.toBeInTheDocument();
  });
});
