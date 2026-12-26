import { HttpResponse, http } from "msw";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { fakeClock, fakePlaylist } from "@/mocks/data";
import { seedAutoFill, seedClocks } from "@/mocks/handlers/auto-dj";
import { server } from "@/mocks/server";
import { AutoDJSection } from "@/pages/stations/auto-dj-section";
import { render, screen, setupAuth, userEvent, waitFor } from "@/test/test-utils";

const playlists = [fakePlaylist({ id: "p1", name: "Rock" }), fakePlaylist({ id: "p2", name: "Top 10", mode: "chart" })];

/** Bodies sent to the AutoDJ settings and to its playlists. */
let sent: unknown[];
let requested: string[];

beforeEach(() => {
  setupAuth();
  sent = [];
  requested = [];
  server.events.on("request:start", async ({ request }) => {
    const { pathname } = new URL(request.url);
    requested.push(pathname);
    if (pathname.includes("/auto-fill") && request.method !== "GET") sent.push(await request.clone().json());
  });
  server.use(http.get("/api/stations/:id/jingles/sets", () => HttpResponse.json([])));
});
afterEach(() => {
  server.events.removeAllListeners();
});

async function choose(user: ReturnType<typeof userEvent.setup>, label: string, option: RegExp) {
  await user.click(await screen.findByRole("combobox", { name: label }));
  await user.click(await screen.findByRole("option", { name: option }));
}

function open() {
  render(<AutoDJSection stationId="s1" playlists={playlists} />);
  return userEvent.setup();
}

describe("AutoDJ source", () => {
  it.each([
    [/^Global library/, "global_library"],
    [/^Several playlists/, "weighted_playlists"],
  ] as const)("saves %s at once", async (label, source_type) => {
    const user = open();
    await choose(user, "What it plays", label);
    await waitFor(() => expect(sent).toEqual([{ source_type }]));
  });

  it("saves a playlist or a clock only when one is chosen", async () => {
    seedClocks(fakeClock({ id: "c1", name: "Daytime" }));
    const user = open();
    await choose(user, "What it plays", /^One playlist/);
    expect(screen.getByText(/Until then AutoDJ keeps playing/)).toBeInTheDocument();
    await choose(user, "What it plays", /^A clock/);
    expect(sent).toEqual([]);

    await waitFor(() => expect(screen.getByRole("combobox", { name: "Clock" })).toBeEnabled());
    await choose(user, "Clock", /Daytime/);
    await waitFor(() => expect(sent).toEqual([{ source_type: "clock", clock_id: "c1" }]));
    // Its items have their own.
    expect(screen.queryByRole("combobox", { name: "Playback order" })).not.toBeInTheDocument();

    await choose(user, "What it plays", /^One playlist/);
    await choose(user, "Playlist", /Rock/);
    await waitFor(() => expect(sent[1]).toEqual({ source_type: "playlist", source_playlist_id: "p1" }));
  });

  it("forgets an unfinished choice when the saved source is chosen again", async () => {
    const user = open();
    await choose(user, "What it plays", /^One playlist/);
    await choose(user, "What it plays", /^Station library/);
    expect(screen.queryByRole("combobox", { name: "Playlist" })).not.toBeInTheDocument();
    expect(sent).toEqual([]);
  });

  it("points to the clocks section while there are none", async () => {
    const user = open();
    await choose(user, "What it plays", /^A clock/);
    expect(await screen.findByText(/There are no clocks yet/)).toBeInTheDocument();
  });

  it("offers no order for a chart", async () => {
    seedAutoFill({ source_type: "playlist", source_playlist_id: "p2" });
    open();
    expect(await screen.findByText(/always plays in its own order/)).toBeInTheDocument();
    expect(screen.queryByRole("combobox", { name: "Playback order" })).not.toBeInTheDocument();
  });

  it("adds, changes and removes playlists with shares", async () => {
    seedAutoFill({ source_type: "weighted_playlists" });
    const user = open();
    await choose(user, "Playlist", /Rock/);
    await user.click(screen.getByRole("button", { name: "Add" }));
    const share = await screen.findByRole("spinbutton", { name: /Share of the playlist/ });
    await user.clear(share);
    await user.type(share, "4{Enter}");
    await waitFor(() => expect(sent).toEqual([{ playlist_id: "p1", weight: 1 }, { weight: 4 }]));
  });
});

describe("AutoDJ rules", () => {
  it.each([
    [/^Shuffle/, "shuffle"],
    [/^Longest not played/, "oldest"],
    [/^In order/, "sequential"],
    [/^In reverse order/, "reverse"],
  ] as const)("saves the order %s", async (label, mode) => {
    const user = open();
    await choose(user, "Playback order", label);
    await waitFor(() => expect(sent).toEqual([{ mode }]));
  });

  it("saves the order random", async () => {
    seedAutoFill({ mode: "shuffle" });
    const user = open();
    expect(await screen.findByText(/Plays every song once, in random order/)).toBeInTheDocument();
    await choose(user, "Playback order", /^Random/);
    await waitFor(() => expect(sent).toEqual([{ mode: "random" }]));
  });

  it("saves each separation in minutes, switches it off and says that rules give way to silence", async () => {
    // Not one of the presets.
    seedAutoFill({ song_separation_minutes: 100 });
    const user = open();
    expect(await screen.findByRole("combobox", { name: "Same song" })).toHaveTextContent("100 minutes");
    await choose(user, "Same song", /^Off$/);
    await choose(user, "Same artist", /^90 minutes$/);
    await choose(user, "Same album", /^2 hours$/);
    await waitFor(() =>
      expect(sent).toEqual([
        { song_separation_minutes: 0 },
        { artist_separation_minutes: 90 },
        { album_separation_minutes: 120 },
      ]),
    );
    expect(screen.getByText(/breaks a rule rather than go silent/)).toBeInTheDocument();
  });

  it("keeps the separation when AutoDJ is off, as the schedule follows it too", async () => {
    const user = open();
    await user.click(await screen.findByRole("switch", { name: "Enable AutoDJ" }));
    await waitFor(() => expect(sent).toEqual([{ enabled: false }]));
    expect(screen.queryByRole("combobox", { name: "What it plays" })).not.toBeInTheDocument();
    expect(screen.getByRole("combobox", { name: "Same artist" })).toBeInTheDocument();
  });

  it("saves the sliders", async () => {
    seedAutoFill({ avoid_artist_repeat: true, min_song_gap: 3, songs_ahead: 4 });
    const user = open();
    const gap = await screen.findByRole("slider", { name: "Other artists in between: 3" });
    gap.focus();
    await user.keyboard("{ArrowRight}");
    screen.getByRole("slider", { name: "Songs ready in the queue: 4" }).focus();
    await user.keyboard("{ArrowLeft}");
    await waitFor(() => expect(sent).toEqual([{ min_song_gap: 4 }, { songs_ahead: 3 }]));
  });

  it("goes back to the stored setting and names the problem when saving fails", async () => {
    server.use(
      http.put("/api/stations/s1/auto-fill", () =>
        HttpResponse.json({ code: "CLOCK_INVALID", error: "raw backend text" }, { status: 400 }),
      ),
    );
    const user = open();
    await choose(user, "Playback order", /^Shuffle/);
    expect(await screen.findByText(/Check the clock/)).toBeInTheDocument();
    await waitFor(() => expect(screen.getByRole("combobox", { name: "Playback order" })).toHaveTextContent("Random"));
  });
});

it("neither shows nor requests clocks and rotations for demo accounts", async () => {
  setupAuth({ role: "demo" });
  const user = open();
  await screen.findByRole("combobox", { name: "Same song" });
  await waitFor(() => expect(screen.queryByRole("heading", { name: "Clocks" })).not.toBeInTheDocument());
  expect(screen.queryByRole("heading", { name: "Rotations" })).not.toBeInTheDocument();
  await user.click(screen.getByRole("combobox", { name: "What it plays" }));
  expect(screen.queryByRole("option", { name: "A clock" })).not.toBeInTheDocument();
});
