import { HttpResponse, http } from "msw";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { RotationsSection } from "@/components/auto-dj/rotations-section";
import i18n from "@/i18n";
import { fakePlaylist, fakeRotation } from "@/mocks/data";
import { seedRotations } from "@/mocks/handlers/auto-dj";
import { server } from "@/mocks/server";
import { render, screen, setupAuth, userEvent, waitFor, within } from "@/test/test-utils";

const playlists = [fakePlaylist({ id: "p1", name: "Hits" }), fakePlaylist({ id: "p2", name: "News" })];

let sent: { method: string; path: string; body: unknown }[];

beforeEach(() => {
  setupAuth();
  sent = [];
  server.events.on("request:start", async ({ request }) => {
    const { pathname } = new URL(request.url);
    if (!pathname.includes("/rotations") || request.method === "GET") return;
    const text = await request.clone().text();
    sent.push({ method: request.method, path: pathname, body: text ? JSON.parse(text) : null });
  });
});
afterEach(async () => {
  server.events.removeAllListeners();
  await i18n.changeLanguage("en");
});

function open() {
  render(<RotationsSection stationId="s1" playlists={playlists} />);
  return userEvent.setup();
}

async function choose(user: ReturnType<typeof userEvent.setup>, label: RegExp, option: RegExp) {
  await user.click(await screen.findByRole("combobox", { name: label }));
  await user.click(await screen.findByRole("option", { name: option }));
}

async function retype(user: ReturnType<typeof userEvent.setup>, label: string, value: string) {
  const field = screen.getByRole("spinbutton", { name: label });
  await user.clear(field);
  await user.type(field, value);
}

const weekdays = { days: [0, 1, 2, 3, 4], window_start: "06:00:00", window_end: "18:00:00" };

describe("sentences", () => {
  it.each([
    [{ pace: "songs", every: 5, ...weekdays }, "Every 5 songs one from Hits, weekdays 6:00-18:00"],
    [{ pace: "songs", every: 1 }, "After every song one from Hits"],
    [{ pace: "minutes", every: 30, days: [5, 6] }, "Every 30 minutes one from Hits, weekends"],
    [{ pace: "hourly", minute_of_hour: 0, days: [2, 0] }, "At every full hour one from Hits, Mon, Wed"],
    [{ pace: "hourly", minute_of_hour: 15 }, "Once an hour, after minute 15, one from Hits"],
  ] as const)("describes %o", async (settings, sentence) => {
    seedRotations(fakeRotation({ ...settings, days: [...("days" in settings ? settings.days : [])] }));
    open();
    expect(await screen.findByText(sentence)).toBeInTheDocument();
  });

  it.each([
    [1, "Po każdym utworze jeden z playlisty Hits"],
    [3, "Co 3 utwory jeden z playlisty Hits"],
    [5, "Co 5 utworów jeden z playlisty Hits"],
  ])("uses the Polish plural for %i songs", async (every, sentence) => {
    await i18n.changeLanguage("pl");
    seedRotations(fakeRotation({ every }));
    open();
    expect(await screen.findByText(sentence)).toBeInTheDocument();
  });
});

describe("editing", () => {
  const defaults = {
    name: "",
    enabled: true,
    playlist_id: "p1",
    pace: "songs",
    every: 5,
    minute_of_hour: 0,
    mode: "shuffle",
    days: [],
    window_start: null,
    window_end: null,
  };

  it("creates one that counts songs, with days and hours", async () => {
    const user = open();
    await user.click(screen.getByRole("button", { name: "Add rotation" }));
    const save = screen.getByRole("button", { name: "Save" });
    expect(save).toBeDisabled();
    await choose(user, /Playlist to add songs from/, /Hits/);
    await user.type(screen.getByRole("textbox", { name: "Name (optional)" }), "New releases");
    await retype(user, "Every how many songs", "0");
    expect(save).toBeDisabled();
    await retype(user, "Every how many songs", "7");
    await choose(user, /Playback order/, /^Longest not played/);
    await user.click(screen.getByRole("button", { name: "Sun" }));
    await user.click(screen.getByRole("button", { name: "Mon" }));
    await user.type(screen.getByLabelText("From"), "22:00");
    expect(screen.getByText("Enter both times or clear both.")).toBeInTheDocument();
    expect(save).toBeDisabled();
    await user.type(screen.getByLabelText("To"), "02:00");
    expect(screen.getByText(/Ends on the next day/)).toBeInTheDocument();
    await user.click(save);

    await waitFor(() => expect(sent).toHaveLength(1));
    expect(sent[0]).toEqual({
      method: "POST",
      path: "/api/stations/s1/rotations",
      body: {
        ...defaults,
        name: "New releases",
        every: 7,
        mode: "oldest",
        days: [0, 6],
        window_start: "22:00:00",
        window_end: "02:00:00",
      },
    });
    expect(await screen.findByText("New releases")).toBeInTheDocument();
  });

  it("creates one that counts minutes", async () => {
    const user = open();
    await user.click(screen.getByRole("button", { name: "Add rotation" }));
    await choose(user, /Playlist to add songs from/, /Hits/);
    await choose(user, /How often/, /Every few minutes/);
    await retype(user, "Every how many minutes", "30");
    await user.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(sent[0]?.body).toEqual({ ...defaults, pace: "minutes", every: 30 }));
  });

  it("creates an hourly one and drops the number of the other triggers", async () => {
    const user = open();
    await user.click(screen.getByRole("button", { name: "Add rotation" }));
    await choose(user, /Playlist to add songs from/, /Hits/);
    await retype(user, "Every how many songs", "9");
    await choose(user, /How often/, /Once an hour/);
    await retype(user, "Minute of the hour", "60");
    expect(screen.getByRole("button", { name: "Save" })).toBeDisabled();
    await retype(user, "Minute of the hour", "15");
    await user.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(sent[0]?.body).toEqual({ ...defaults, pace: "hourly", every: 1, minute_of_hour: 15 }));
  });

  it("changes a stored one and switches it off without losing its settings", async () => {
    seedRotations(fakeRotation({ id: "r1", ...weekdays }));
    const user = open();
    await user.click(await screen.findByRole("switch", { name: "Rotation enabled: Hits" }));
    await waitFor(() => expect(sent).toHaveLength(1));
    expect(sent[0]).toEqual({
      method: "PUT",
      path: "/api/stations/s1/rotations/r1",
      body: { ...defaults, ...weekdays, enabled: false },
    });
    await waitFor(() => expect(screen.getByRole("switch")).not.toBeChecked());

    await user.click(screen.getByRole("button", { name: "Edit: Hits" }));
    await choose(user, /Playlist to add songs from/, /News/);
    await user.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(sent).toHaveLength(2));
    expect(sent[1].body).toEqual({ ...defaults, ...weekdays, enabled: false, playlist_id: "p2" });
  });

  it("deletes one after asking", async () => {
    seedRotations(fakeRotation({ id: "r1" }));
    const user = open();
    await user.click(await screen.findByRole("button", { name: "Delete: Hits" }));
    await user.click(within(await screen.findByRole("dialog")).getByRole("button", { name: "Delete" }));
    expect(await screen.findByText("No rotations yet.")).toBeInTheDocument();
  });
});

describe("order", () => {
  const names = () => screen.getAllByRole("switch").map((control) => control.getAttribute("aria-label"));
  const [a, b, c] = ["A", "B", "C"].map((name) => `Rotation enabled: ${name}`);

  beforeEach(() => {
    seedRotations(...["A", "B", "C"].map((name) => fakeRotation({ id: name.toLowerCase(), name })));
  });

  it("is saved as a whole and shown at once", async () => {
    const user = open();
    await user.click(await screen.findByRole("button", { name: "Move up: C" }));
    await waitFor(() => expect(names()).toEqual([a, c, b]));
    await waitFor(() => expect(screen.getByRole("button", { name: "Move up: C" })).toHaveFocus());
    await user.keyboard("{Enter}");
    await waitFor(() => expect(names()).toEqual([c, a, b]));
    await waitFor(() =>
      expect(sent.map(({ body }) => body)).toEqual([
        { rotation_ids: ["a", "c", "b"] },
        { rotation_ids: ["c", "a", "b"] },
      ]),
    );
  });

  it("returns to the stored one when saving fails", async () => {
    server.use(
      http.put("/api/stations/s1/rotations/order", () =>
        HttpResponse.json({ code: "ROTATION_INVALID", error: "raw backend text" }, { status: 400 }),
      ),
    );
    const user = open();
    await user.click(await screen.findByRole("button", { name: "Move down: A" }));
    expect(await screen.findByText("The rotation has invalid settings")).toBeInTheDocument();
    await waitFor(() => expect(names()).toEqual([a, b, c]));
  });
});
