import { HttpResponse, http } from "msw";
import { afterEach, beforeEach, expect, it } from "vitest";
import { ClocksSection } from "@/components/auto-dj/clocks-section";
import { fakeClock, fakeClockItem, fakePlaylist, fakeScheduleEvent } from "@/mocks/data";
import { seedAutoFill, seedClocks } from "@/mocks/handlers/auto-dj";
import { server } from "@/mocks/server";
import { render, screen, setupAuth, userEvent, waitFor, within } from "@/test/test-utils";
import type { SaveClock } from "@/types/auto-dj";
import type { JingleSet } from "@/types/jingles";

const playlists = [
  // 200 seconds a song
  fakePlaylist({ id: "p1", name: "Hits", song_count: 10, total_duration_seconds: 2000 }),
  fakePlaylist({ id: "p2", name: "Classics", song_count: 2, total_duration_seconds: 600 }),
];

const jingleSet = {
  id: "j1",
  name: "Station IDs",
  // The disabled one never plays.
  jingles: [
    { id: "a", enabled: true, duration_ms: 20_000 },
    { id: "b", enabled: false, duration_ms: 900_000 },
  ],
} as JingleSet;

const daytime = fakeClock({
  id: "c1",
  name: "Daytime",
  items: [
    fakeClockItem({ id: "i1", source_type: "playlist", playlist_id: "p1", playlist_name: "Hits", count: 2 }),
    fakeClockItem({ id: "i2", source_type: "jingle_set", jingle_set_id: "j1", jingle_set_name: "Station IDs" }),
    fakeClockItem({
      id: "i3",
      source_type: "playlist",
      playlist_id: "p2",
      playlist_name: "Classics",
      mode: "oldest",
    }),
  ],
});

const hits = { source_type: "playlist", playlist_id: "p1", jingle_set_id: null, count: 2, mode: "shuffle" };
const ids = { source_type: "jingle_set", playlist_id: null, jingle_set_id: "j1", count: 1, mode: "shuffle" };
const classics = { source_type: "playlist", playlist_id: "p2", jingle_set_id: null, count: 1, mode: "oldest" };

let sent: { method: string; path: string; body: SaveClock | null }[];

beforeEach(() => {
  setupAuth();
  sent = [];
  server.events.on("request:start", async ({ request }) => {
    const { pathname } = new URL(request.url);
    if (!pathname.includes("/clocks") || request.method === "GET") return;
    const text = await request.clone().text();
    sent.push({ method: request.method, path: pathname, body: text ? JSON.parse(text) : null });
  });
  server.use(http.get("/api/stations/:id/jingles/sets", () => HttpResponse.json([jingleSet])));
});
afterEach(() => {
  server.events.removeAllListeners();
});

function open() {
  render(<ClocksSection stationId="s1" playlists={playlists} />);
  return userEvent.setup();
}

async function choose(
  user: ReturnType<typeof userEvent.setup>,
  within_: ReturnType<typeof within>,
  label: string,
  option: RegExp,
) {
  await user.click(within_.getByRole("combobox", { name: label }));
  await user.click(await screen.findByRole("option", { name: option }));
}

it("shows a round in proportion with its estimated length", async () => {
  seedClocks(daytime);
  open();
  expect(await screen.findByText("2 × Hits → Station IDs → Classics")).toBeInTheDocument();
  // 2 × 200 s + 20 s + 300 s
  expect(await screen.findByText("One round takes about 12 min")).toBeInTheDocument();
  expect(screen.getByLabelText("1. Hits ×2, about 7 min")).toHaveStyle({ flexGrow: 400 });
  expect(screen.getByLabelText("2. Station IDs ×1, about 20 s")).toHaveStyle({ flexGrow: 20 });
});

it("creates a clock and explains what is missing on the way", async () => {
  const user = open();
  await user.click(screen.getByRole("button", { name: "New clock" }));
  const dialog = within(await screen.findByRole("dialog"));
  const save = dialog.getByRole("button", { name: "Save" });
  await waitFor(() => expect(dialog.getByRole("button", { name: "Jingles" })).toBeEnabled());

  await user.type(dialog.getByRole("textbox", { name: /Name/ }), "  Night ");
  expect(save).toBeDisabled();
  // The only jingle set needs no choice.
  await user.click(dialog.getByRole("button", { name: "Jingles" }));
  expect(dialog.getByText(/Add at least one item with songs/)).toBeInTheDocument();
  expect(save).toBeDisabled();

  await user.click(dialog.getByRole("button", { name: "Playlist" }));
  expect(dialog.getByText(/Choose a playlist or a jingle set/)).toBeInTheDocument();
  await choose(user, dialog, "Playlist", /Hits/);
  expect(dialog.queryByText(/Choose a playlist or a jingle set/)).not.toBeInTheDocument();

  const count = dialog.getByRole("spinbutton", { name: "Songs" });
  await user.clear(count);
  await user.type(count, "51");
  expect(dialog.getByText("From 1 to 50")).toBeInTheDocument();
  expect(save).toBeDisabled();
  await user.clear(count);
  await user.type(count, "3");

  await user.click(dialog.getByRole("button", { name: "Station library" }));
  const library = within(dialog.getAllByRole("listitem").at(-1) as HTMLElement);
  await choose(user, library, "Playback order", /^Longest not played/);
  await user.click(save);

  await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
  expect(sent).toEqual([
    {
      method: "POST",
      path: "/api/stations/s1/clocks",
      body: {
        name: "Night",
        items: [
          ids,
          { ...hits, count: 3 },
          { source_type: "station_library", playlist_id: null, jingle_set_id: null, count: 1, mode: "oldest" },
        ],
      },
    },
  ]);
  expect(await screen.findByText("Night")).toBeInTheDocument();
});

it("reorders with the buttons, keeping the focus, and removes items", async () => {
  seedClocks(daytime);
  const user = open();
  await user.click(await screen.findByRole("button", { name: "Edit: Daytime" }));
  const dialog = within(await screen.findByRole("dialog"));

  await user.click(dialog.getByRole("button", { name: "Move down: 1. Hits" }));
  await waitFor(() => expect(dialog.getByRole("button", { name: "Move down: 2. Hits" })).toHaveFocus());
  await user.keyboard("{Enter}");
  // At the end the button goes off, so the other one takes over.
  await waitFor(() => expect(dialog.getByRole("button", { name: "Move up: 3. Hits" })).toHaveFocus());
  await user.click(dialog.getByRole("button", { name: /^Remove item 1:/ }));
  await user.click(dialog.getByRole("button", { name: "Save" }));

  await waitFor(() => expect(sent).toHaveLength(1));
  expect(sent[0]).toEqual({
    method: "PUT",
    path: "/api/stations/s1/clocks/c1",
    body: { name: "Daytime", items: [classics, hits] },
  });
});

it("duplicates a clock as a new one and names a taken name", async () => {
  seedClocks(daytime, fakeClock({ id: "c2", name: "Daytime (copy)" }));
  const user = open();
  await user.click(await screen.findByRole("button", { name: "Duplicate: Daytime" }));
  const dialog = within(await screen.findByRole("dialog"));
  await user.click(dialog.getByRole("button", { name: "Save" }));
  expect(await screen.findByText("Another clock already has this name")).toBeInTheDocument();

  const name = dialog.getByRole("textbox", { name: /Name/ });
  await user.clear(name);
  await user.type(name, "Evening");
  await user.click(dialog.getByRole("button", { name: "Save" }));
  await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
  expect(sent[1]).toEqual({
    method: "POST",
    path: "/api/stations/s1/clocks",
    body: { name: "Evening", items: [hits, ids, classics] },
  });
});

it("names what uses a clock and deletes only an unused one", async () => {
  seedClocks(daytime, fakeClock({ id: "c2", name: "Spare" }));
  seedAutoFill({ source_type: "clock", clock_id: "c1" });
  server.use(
    http.get("/api/stations/s1/schedule-events", () =>
      HttpResponse.json([
        fakeScheduleEvent({ source_type: "clock", clock_id: "c1", title: "Morning show" }),
        fakeScheduleEvent({ source_type: "clock", clock_id: "c1", start_date: "2026-02-01" }),
      ]),
    ),
  );
  const user = open();
  expect(await screen.findByText("Used by: AutoDJ, Morning show, 2026-02-01 · 09:00 – 10:00")).toBeInTheDocument();
  expect(screen.getByText("Not used anywhere yet")).toBeInTheDocument();

  await user.click(screen.getByRole("button", { name: "Delete: Daytime" }));
  const used = within(await screen.findByRole("dialog"));
  expect(used.getByText(/is in use, so it cannot be deleted/)).toBeInTheDocument();
  expect(used.getAllByRole("listitem").map((item) => item.textContent)).toContain("Morning show");
  expect(used.queryByRole("button", { name: "Delete" })).not.toBeInTheDocument();
  await user.click(used.getByRole("button", { name: "Close" }));
  await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());

  await user.click(screen.getByRole("button", { name: "Delete: Spare" }));
  await user.click(await screen.findByRole("button", { name: "Delete" }));
  await waitFor(() => expect(screen.queryByText("Spare")).not.toBeInTheDocument());
  expect(sent).toEqual([{ method: "DELETE", path: "/api/stations/s1/clocks/c2", body: null }]);
});

it("reports a clock that came into use in the meantime", async () => {
  seedClocks(daytime);
  server.use(
    http.delete("/api/stations/s1/clocks/c1", () =>
      HttpResponse.json({ code: "CLOCK_IN_USE", error: "raw backend text" }, { status: 409 }),
    ),
  );
  const user = open();
  await user.click(await screen.findByRole("button", { name: "Delete: Daytime" }));
  await user.click(await screen.findByRole("button", { name: "Delete" }));
  expect(await screen.findByText(/This clock is used by AutoDJ or the schedule/)).toBeInTheDocument();
});
