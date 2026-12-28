import { configure, fireEvent } from "@testing-library/react";
import { HttpResponse, http } from "msw";
import { beforeEach, describe, expect, it, vi } from "vitest";
import i18n from "@/i18n";
import { fakePlaylist } from "@/mocks/data";
import { fakeJingle, seedJingleRule, seedJingleSet, seedJingleUploads } from "@/mocks/handlers/jingles";
import { server } from "@/mocks/server";
import { JinglesTab } from "@/pages/stations/jingles-tab";
import { render, screen, setupAuth, userEvent, waitFor, within } from "@/test/test-utils";
import type { JingleRule, SaveJingleRule, SaveJingleSet } from "@/types/jingles";

configure({ asyncUtilTimeout: 5000 });

const playlists = [fakePlaylist({ id: "p1", name: "Hits" })];
type User = ReturnType<typeof userEvent.setup>;

beforeEach(async () => {
  await i18n.changeLanguage("en");
  setupAuth();
});

function open() {
  render(<JinglesTab stationId="s1" playlists={playlists} />);
  return userEvent.setup();
}

async function choose(user: User, label: RegExp, option: string) {
  await user.click(await screen.findByRole("combobox", { name: label }));
  await user.click(await screen.findByRole("option", { name: option }));
}

const setItem = (name: string) => screen.findByRole("listitem", { name });

async function openMenu(user: User, item: HTMLElement, action: string) {
  await user.click(within(item).getAllByRole("button", { name: "Actions" })[0]);
  await user.click(await screen.findByRole("menuitem", { name: action }));
}

describe("jingle sets", () => {
  it("creates a set, opens it, changes it and deletes it with its rules", async () => {
    const user = open();
    expect(await screen.findByText("There are no jingles yet.")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Add rule" })).toBeDisabled();

    await user.click(screen.getByRole("button", { name: "Add set" }));
    const save = screen.getByRole("button", { name: "Save" });
    expect(save).toBeDisabled();
    await user.type(screen.getByRole("textbox", { name: /Name/ }), " Idents ");
    await choose(user, /Which jingle comes next/, "In order");
    await user.click(screen.getByRole("switch", { name: "Show listeners the name of the jingle" }));
    await user.click(save);
    const item = await setItem("Idents");
    expect(within(item).getByText("0 jingles · In order · listeners see the names")).toBeInTheDocument();
    expect(within(item).getByText(/This set is empty/)).toBeInTheDocument();

    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
    await openMenu(user, item, "Edit");
    const name = screen.getByRole("textbox", { name: /Name/ });
    expect(name).toHaveValue("Idents");
    await user.clear(name);
    await user.type(name, "Adverts");
    await user.click(screen.getByRole("button", { name: "Save" }));
    const renamed = await setItem("Adverts");
    expect(within(renamed).getByText(/In order · listeners see the names/)).toBeInTheDocument();

    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
    await openMenu(user, renamed, "Delete");
    await user.click(within(await screen.findByRole("dialog")).getByRole("button", { name: "Delete" }));
    expect(await screen.findByText("There are no jingles yet.")).toBeInTheDocument();
  });

  it("keeps the dialog open when the name is taken, and counts the rules lost with a set", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    seedJingleSet({ id: "a", station_id: "s1", name: "Idents" });
    seedJingleRule({ station_id: "s1", set_id: "a" });
    const user = open();
    await user.click(await screen.findByRole("button", { name: "Add set" }));
    await user.type(screen.getByRole("textbox", { name: /Name/ }), "Idents");
    await user.click(screen.getByRole("button", { name: "Save" }));
    expect(await screen.findByText("This station already has a jingle set with this name")).toBeInTheDocument();
    await user.click(within(screen.getByRole("dialog")).getByRole("button", { name: "Cancel" }));

    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
    await openMenu(user, await setItem("Idents"), "Delete");
    expect(await screen.findByText(/1 rule that uses it will be deleted as well/)).toBeInTheDocument();
  });

  it("marks a set to stay in recordings", async () => {
    const set = seedJingleSet({ id: "a", station_id: "s1", name: "Openings", show_title: true });
    let body: SaveJingleSet | undefined;
    server.use(
      http.put("/api/stations/s1/jingles/sets/a", async ({ request }) => {
        body = (await request.json()) as SaveJingleSet;
        return HttpResponse.json({ ...set, ...body });
      }),
    );
    const user = open();
    await openMenu(user, await setItem("Openings"), "Edit");
    const keep = screen.getByRole("switch", { name: "Keep in recordings" });
    expect(keep).not.toBeChecked();
    await user.click(keep);
    await user.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() =>
      expect(body).toEqual({
        name: "Openings",
        playback_order: "shuffle",
        show_title: true,
        keep_in_recordings: true,
      }),
    );
  });

  it("uploads the good file of two and explains why the other one was refused", async () => {
    seedJingleSet({ station_id: "s1", name: "Idents" });
    seedJingleUploads({ name: "Morning" }, { name: "notes.txt", refused: "JINGLE_FILE_INVALID" }, { name: "Evening" });
    const user = open();
    const files = [new File(["x"], "Morning.mp3"), new File(["x"], "notes.txt")];
    fireEvent.drop(await screen.findByTestId("jingle-dropzone"), { dataTransfer: { files } });
    expect(await screen.findByRole("listitem", { name: "Morning" })).toBeInTheDocument();
    expect(
      await screen.findByText(/notes\.txt was not added\. The file is damaged or is not audio/),
    ).toBeInTheDocument();
    await waitFor(() => expect(screen.queryByRole("button", { name: "Cancel sending" })).not.toBeInTheDocument());

    await user.click(within(screen.getByRole("alert")).getByRole("button", { name: "Close" }));
    expect(screen.queryByText(/notes\.txt/)).not.toBeInTheDocument();
    await user.upload(screen.getByLabelText("Add files", { selector: "input" }), new File(["x"], "Evening.wav"));
    expect(await screen.findByRole("listitem", { name: "Evening" })).toBeInTheDocument();
  });

  it("goes on with the other files when a request fails, and stops when cancelled", async () => {
    seedJingleSet({ station_id: "s1", name: "Idents" });
    let requests = 0;
    let release = () => {};
    server.use(
      http.post("/api/stations/s1/jingles/sets/:id/jingles", async () => {
        requests++;
        if (requests === 1) return HttpResponse.json({ code: "INTERNAL" }, { status: 500 });
        await new Promise<void>((resolve) => {
          release = resolve;
        });
        return HttpResponse.json({ jingles: [], errors: [] }, { status: 201 });
      }),
    );
    const user = open();
    const files = ["a.mp3", "b.mp3", "c.mp3"].map((name) => new File(["x"], name));
    fireEvent.drop(await screen.findByTestId("jingle-dropzone"), { dataTransfer: { files } });
    expect(await screen.findByText(/a\.mp3 was not added\. A server error occurred/)).toBeInTheDocument();
    await waitFor(() => expect(requests).toBe(2));
    expect(screen.getByText("c.mp3: waiting")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Cancel sending" }));
    await waitFor(() => expect(screen.queryByRole("status")).not.toBeInTheDocument());
    release();
    expect(requests).toBe(2);
    expect(screen.getByText(/a\.mp3 was not added/)).toBeInTheDocument();
  });

  it("plays, renames, moves, switches off, orders and deletes jingles", async () => {
    const names = ["One", "Two", "Three"];
    seedJingleSet({
      id: "a",
      station_id: "s1",
      name: "Idents",
      playback_order: "sequential",
      jingles: names.map((name, i) => fakeJingle({ id: `j${i}`, name, duration_ms: 64_600 })),
    });
    seedJingleSet({ id: "b", station_id: "s1", name: "Adverts" });
    const user = open();
    await user.click(within(await setItem("Idents")).getByRole("button", { name: /3 jingles/ }));
    const row = (name: string) => screen.findByRole("listitem", { name });
    const order = () =>
      screen.getAllByRole("button", { name: /^Listen: |^Close the player: / }).map((b) => b.ariaLabel);

    expect(within(await row("One")).getByText(/^1:05 · /)).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Listen: One" }));
    await user.click(screen.getByRole("button", { name: "Listen: Two" }));
    const players = document.querySelectorAll("audio");
    expect(players).toHaveLength(1);
    expect(players[0]).toHaveAttribute("src", "/api/stations/s1/jingles/items/j1/file?token=mock-token");
    await user.click(screen.getByRole("button", { name: "Close the player: Two" }));

    await openMenu(user, await row("Three"), "Move up");
    await waitFor(() => expect(order()).toEqual(["Listen: One", "Listen: Three", "Listen: Two"]));

    await user.click(screen.getByRole("switch", { name: "Use the jingle: One" }));
    await waitFor(() => expect(screen.getByRole("switch", { name: "Use the jingle: One" })).not.toBeChecked());

    await openMenu(user, await row("Two"), "Edit");
    const name = screen.getByRole("textbox", { name: /Name/ });
    await user.clear(name);
    await user.type(name, "Sale");
    await choose(user, /Jingle set/, "Adverts");
    await user.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(order()).toEqual(["Listen: One", "Listen: Three"]));
    expect(within(await setItem("Adverts")).getByText(/^1 jingle · /)).toBeInTheDocument();

    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
    await openMenu(user, await row("One"), "Delete");
    await user.click(within(await screen.findByRole("dialog")).getByRole("button", { name: "Delete" }));
    await waitFor(() => expect(order()).toEqual(["Listen: Three"]));
  }, 20_000);
});

describe("dates of a jingle", () => {
  it("shows and changes when it may be on air", async () => {
    seedJingleSet({
      id: "a",
      station_id: "s1",
      name: "Idents",
      jingles: [fakeJingle({ name: "Carol", valid_until: "2020-12-26" }), fakeJingle({ name: "Usual" })],
    });
    const user = open();
    const row = (name: string) => screen.findByRole("listitem", { name });
    expect(within(await row("Carol")).getByText("Expired")).toBeInTheDocument();
    expect(within(await row("Carol")).getByText(/until Dec 26, 2020/)).toBeInTheDocument();
    expect(within(await row("Usual")).queryByText("Expired")).not.toBeInTheDocument();

    await openMenu(user, await row("Carol"), "Edit");
    fireEvent.change(screen.getByLabelText("Valid until"), { target: { value: "" } });
    fireEvent.change(screen.getByLabelText("Valid from"), { target: { value: "2099-12-01" } });
    await user.click(screen.getByRole("button", { name: "Save" }));
    expect(await within(await row("Carol")).findByText("Not valid yet")).toBeInTheDocument();
  });
});

describe("jingle rules", () => {
  let saved: SaveJingleRule | undefined;

  beforeEach(() => {
    saved = undefined;
    seedJingleSet({ id: "a", station_id: "s1", name: "Idents", jingles: [fakeJingle()] });
    server.events.removeAllListeners();
    server.events.on("request:start", async ({ request }) => {
      if (request.method !== "GET" && request.url.includes("/jingles/rules")) {
        saved = (await request.clone().json()) as SaveJingleRule;
      }
    });
  });

  it.each<[string, (user: User) => Promise<void>, Partial<SaveJingleRule>, string]>([
    [
      "A song meets the conditions",
      async (user) => {
        const every = screen.getByRole("spinbutton", { name: "Every n-th matching song" });
        await user.clear(every);
        await user.type(every, "3");
      },
      { trigger: "song", every_n: 3, placement: "before", playlist_id: null },
      "Before every 3rd song",
    ],
    [
      "A playlist starts",
      (user) => choose(user, /Playlist/, "Hits"),
      { trigger: "playlist_start", playlist_id: "p1", placement: "before" },
      "At the start of the playlist Hits",
    ],
    [
      "A playlist ends",
      (user) => choose(user, /Playlist/, "Hits"),
      { trigger: "playlist_end", playlist_id: "p1", placement: "after" },
      "At the end of the playlist Hits",
    ],
    [
      "At set times",
      async (user) => {
        fireEvent.change(screen.getByLabelText("New time"), { target: { value: "07:30" } });
        await user.click(screen.getByRole("button", { name: "Add time" }));
      },
      { trigger: "schedule", times: ["07:30:00"] },
      "At 7:30, once the current song ends",
    ],
    [
      "Every so many minutes",
      async (user) => {
        const minutes = screen.getByRole("spinbutton", { name: "How often, in minutes" });
        await user.clear(minutes);
        await user.type(minutes, "30");
      },
      { trigger: "interval", every_minutes: 30 },
      "Every 30 minutes, once the current song ends",
    ],
  ])("creates a rule for: %s", async (trigger, fill, expected, sentence) => {
    const user = open();
    await waitFor(() => expect(screen.getByRole("button", { name: "Add rule" })).toBeEnabled());
    await user.click(screen.getByRole("button", { name: "Add rule" }));
    await choose(user, /When/, trigger);
    await fill(user);
    await user.click(screen.getByRole("button", { name: "Save" }));
    expect(await screen.findByText(sentence)).toBeInTheDocument();
    // The only set is chosen from the start.
    expect(saved).toMatchObject({ set_id: "a", enabled: true, mode: "insert", ...expected });
  });

  it("starts an overlay at the due time without asking where, and beside a song asks for it", async () => {
    const user = open();
    await waitFor(() => expect(screen.getByRole("button", { name: "Add rule" })).toBeEnabled());
    await user.click(screen.getByRole("button", { name: "Add rule" }));
    await user.click(screen.getByRole("button", { name: "Over the current audio" }));
    await choose(user, /Where/, "Over the end of the song");
    const offset = screen.getByRole("spinbutton", { name: "Ends how many seconds before the end" });
    await user.clear(offset);
    await user.type(offset, "61");
    expect(screen.getByText("Enter a number from 0 to 60.")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Save" })).toBeDisabled();

    // An offset that is not used does not stand in the way.
    await choose(user, /When/, "Every so many minutes");
    expect(screen.queryByRole("combobox", { name: /Where|Over what/ })).not.toBeInTheDocument();
    expect(screen.getByText("It starts on time, without waiting for the end of the song.")).toBeInTheDocument();
    fireEvent.change(screen.getByRole("slider"), { target: { value: 0 } });
    expect(screen.getByText(/The music is not turned down/)).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Save" }));
    expect(await screen.findByText("Every hour, over whatever is playing")).toBeInTheDocument();
    expect(screen.getByText(/music as loud as before$/)).toBeInTheDocument();
    expect(saved).toMatchObject({ mode: "overlay", overlay_offset_ms: 1000, duck_db: 0, trigger: "interval" });
  });

  it("lays a jingle between two songs, with its own times and without ducking", async () => {
    const user = open();
    await waitFor(() => expect(screen.getByRole("button", { name: "Add rule" })).toBeEnabled());
    await user.click(screen.getByRole("button", { name: "Add rule" }));
    await user.click(screen.getByRole("button", { name: "Between two songs" }));
    await choose(user, /Where/, "Between this song and the next one");
    expect(screen.getByText(/^Longer than 15 s: it starts 5 s before the song ends/)).toBeInTheDocument();
    expect(screen.getByText(/^Shorter than 15 s/)).toBeInTheDocument();

    const leadIn = screen.getByRole("spinbutton", { name: /^Starts how many seconds/ });
    const leadOut = screen.getByRole("spinbutton", { name: /^Ends how many seconds/ });
    await user.clear(leadOut);
    await user.type(leadOut, "61");
    expect(screen.getByRole("button", { name: "Save" })).toBeDisabled();
    for (const lead of [leadIn, leadOut]) {
      await user.clear(lead);
      await user.type(lead, "0");
    }
    // Every clip is longer than nothing.
    expect(screen.queryByText(/^Shorter than/)).not.toBeInTheDocument();
    await user.type(leadIn, "{Backspace}2.5");

    await user.click(screen.getByRole("switch", { name: "Turn the music down" }));
    expect(screen.queryByRole("slider")).not.toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Save" }));
    expect(await screen.findByText("Going out of every song")).toBeInTheDocument();
    expect(screen.getByText(/music as loud as before$/)).toBeInTheDocument();
    expect(saved).toMatchObject({
      mode: "bridge",
      placement: "after",
      lead_in_ms: 2500,
      lead_out_ms: 0,
      duck: false,
      duck_db: -12,
    });
  });

  it("keeps what the panel does not know when a rule is edited", async () => {
    const rule = seedJingleRule({
      station_id: "s1",
      set_id: "a",
      name: "Ident",
      enabled: false,
      playlist_id: "hidden",
      times: [],
      window_start: "06:00:30",
      window_end: "10:00:00",
      days: [5, 6],
      volume: 3,
    } as Partial<JingleRule>);
    const user = open();
    await user.click(await screen.findByRole("button", { name: "Edit rule: Ident" }));
    expect(screen.getByRole("combobox", { name: /Playlist/ })).toHaveTextContent("The playlist chosen before");
    await user.type(screen.getByRole("textbox", { name: "Artist contains" }), "Queen");
    await user.click(screen.getByRole("button", { name: "Save" }));
    const { id: _id, station_id: _station, created_at: _created, updated_at: _updated, ...data } = rule;
    await waitFor(() => expect(saved).toEqual({ ...data, match_artist: "Queen" }));
  });

  it("keeps the jingles of a rule in recordings, and says so in the list", async () => {
    seedJingleRule({ station_id: "s1", set_id: "a", name: "Opening" });
    const user = open();
    expect(await screen.findByText("Before every song")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Edit rule: Opening" }));
    await user.click(screen.getByRole("checkbox", { name: "Keep in recordings" }));
    await user.click(screen.getByRole("button", { name: "Save" }));
    expect(await screen.findByText("Before every song, stays in recordings")).toBeInTheDocument();
    expect(saved).toMatchObject({ mode: "insert", keep_in_recordings: true });
  });

  it("saves the holiday rule and the dates of a rule, and names them in the list", async () => {
    seedJingleRule({ station_id: "s1", set_id: "a", name: "Carols" });
    const user = open();
    await user.click(await screen.findByRole("button", { name: "Edit rule: Carols" }));
    await choose(user, /On holidays/, "Left out");
    fireEvent.change(screen.getByLabelText("Valid from"), { target: { value: "2020-12-24" } });
    fireEvent.change(screen.getByLabelText("Valid until"), { target: { value: "2020-12-23" } });
    expect(screen.getByRole("button", { name: "Save" })).toBeDisabled();
    fireEvent.change(screen.getByLabelText("Valid until"), { target: { value: "2020-12-26" } });
    await user.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() =>
      expect(saved).toMatchObject({ holiday_rule: "skip", valid_from: "2020-12-24", valid_until: "2020-12-26" }),
    );
    expect(await screen.findByText(/not on holidays, Dec 24, 2020 – Dec 26, 2020/)).toBeInTheDocument();
    expect(screen.getByText("Expired")).toBeInTheDocument();
  });

  it("warns about a rule whose jingles are all out of date", async () => {
    seedJingleSet({ id: "b", station_id: "s1", name: "Carols", jingles: [fakeJingle({ valid_until: "2020-12-26" })] });
    seedJingleRule({ station_id: "s1", set_id: "b" });
    open();
    expect(await screen.findByText(/jingles of this set are expired or not valid yet/)).toBeInTheDocument();
  });

  it("warns about a rule whose set has nothing to play, and deletes it", async () => {
    seedJingleSet({ id: "b", station_id: "s1", name: "Adverts", jingles: [fakeJingle({ enabled: false })] });
    seedJingleRule({ station_id: "s1", set_id: "b" });
    const user = open();
    expect(await screen.findByText("No jingle of this set is switched on, so nothing plays.")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Delete rule: Adverts" }));
    server.events.removeAllListeners();
    await user.click(within(await screen.findByRole("dialog")).getByRole("button", { name: "Delete" }));
    expect(await screen.findByText("No rules yet.")).toBeInTheDocument();
  });
});
