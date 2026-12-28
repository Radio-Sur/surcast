import { act } from "@testing-library/react";
import { HttpResponse, http } from "msw";
import { Route, Routes } from "react-router-dom";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { fakeEmergencyStatus, fakeLiveStreamStatus, fakeQueueItem, fakeStation, fakeStreamStatus } from "@/mocks/data";
import { fakeJingle, seedJingleSet } from "@/mocks/handlers/jingles";
import { server } from "@/mocks/server";
import { StationDetailPage } from "@/pages/stations/detail";
import { StationsListPage } from "@/pages/stations/list";
import { render, screen, setupAuth, userEvent, waitFor, within } from "@/test/test-utils";
import type { StreamStatus } from "@/types";
import type { StationPermission } from "@/types/accounts";

let socket: FakeSocket;

class FakeSocket {
  static OPEN = 1;
  readyState = 1;
  sent: string[] = [];
  onopen: (() => void) | null = null;
  onmessage: ((event: { data: string }) => void) | null = null;

  constructor() {
    socket = this;
    queueMicrotask(() => this.onopen?.());
  }

  send(data: string) {
    this.sent.push(data);
    if (JSON.parse(data).type === "auth") this.onmessage?.({ data: '{"type":"auth_ok"}' });
  }

  close() {}
}

beforeEach(() => {
  // MSW wraps the socket of the test setup, so messages would not arrive.
  vi.stubGlobal("WebSocket", FakeSocket);
  const station = fakeStation({ id: "s1", name: "Test station" });
  server.use(
    http.get("/api/stations", () => HttpResponse.json([station])),
    http.get("/api/stations/s1", () => HttpResponse.json(station)),
    http.get("/api/stations/s1/songs", () => HttpResponse.json({ songs: [], total: 0 })),
    http.get("/api/stations/s1/schedules", () => HttpResponse.json([])),
  );
});

async function push(message: Record<string, unknown>) {
  await waitFor(() => expect(socket.sent.some((sent) => JSON.parse(sent).type === "subscribe")).toBe(true));
  act(() => socket.onmessage?.({ data: JSON.stringify({ station_id: "s1", ...message }) }));
}

const pushStatus = (status: StreamStatus) => push({ type: "status", data: { type: "state", data: status } });

const queue = ["Finished", "Cut off", "After the show"].map((title, i) => fakeQueueItem({ id: `q${i}`, title }));

const playing = fakeStreamStatus({ queue_item_id: "q1", song_index: 1, total: 3 });
const live = fakeLiveStreamStatus({ streamer_name: "Nova", title: "Night set" }, { elapsed: 3725, song_index: 2 });

function openStation() {
  render(
    <Routes>
      <Route path="/stations/:id" element={<StationDetailPage />} />
    </Routes>,
    { route: "/stations/s1" },
  );
  return userEvent.setup();
}

describe("trouble with the playback", () => {
  it("shows in the header until the queue plays again", async () => {
    setupAuth();
    const user = openStation();
    const failed = fakeStreamStatus({ playing: false, queue_item_id: "q1", total: 3, recovering: true });
    await pushStatus(failed);
    expect(await screen.findByText("RESTORING PLAYBACK")).toBeInTheDocument();
    await pushStatus({ ...failed, emergency: fakeEmergencyStatus({ title: "Calm" }) });
    expect(await screen.findByText("EMERGENCY AUDIO")).toBeInTheDocument();
    // Asks before it stops, instead of starting the station once more.
    await user.click(screen.getByRole("button", { name: "Stop" }));
    expect(await screen.findByRole("dialog")).toBeInTheDocument();
    await pushStatus(playing);
    expect(await screen.findByText("ON AIR")).toBeInTheDocument();
    expect(screen.queryByText("RESTORING PLAYBACK")).not.toBeInTheDocument();
    expect(screen.queryByText("EMERGENCY AUDIO")).not.toBeInTheDocument();
  });
});

describe("a DJ on air", () => {
  it("replaces the current song and its controls, and gives them back after the show", async () => {
    setupAuth();
    const disconnect = vi.fn(() => new HttpResponse(null, { status: 204 }));
    server.use(http.post("/api/stations/s1/live/disconnect", disconnect));
    const user = openStation();
    await user.click(await screen.findByRole("tab", { name: /queue/i }));
    await push({ type: "queue_update", data: queue });
    await pushStatus(playing);
    expect(await screen.findByText("NOW PLAYING")).toBeInTheDocument();
    expect(screen.getByTestId("SkipNextIcon")).toBeInTheDocument();
    expect(screen.queryByText("LIVE")).not.toBeInTheDocument();

    await pushStatus(live);
    expect(screen.getAllByText("LIVE")).toHaveLength(2);
    expect(screen.getByText("Nova · Night set · 1:02:05")).toBeInTheDocument();
    expect(screen.queryByText("NOW PLAYING")).not.toBeInTheDocument();
    expect(screen.queryByTestId("SkipNextIcon")).not.toBeInTheDocument();
    expect(screen.getByText("PLAYED (2)")).toBeInTheDocument();
    expect(screen.getByText("UPCOMING (1)")).toBeInTheDocument();
    expect(screen.getByText("The queue will continue after the show.")).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Disconnect DJ" }));
    const dialog = await screen.findByRole("dialog");
    expect(disconnect).not.toHaveBeenCalled();
    await user.click(within(dialog).getByRole("button", { name: "Disconnect DJ" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
    expect(disconnect).toHaveBeenCalledTimes(1);

    await pushStatus(fakeStreamStatus({ queue_item_id: "q2", song_index: 2, total: 3 }));
    expect(screen.queryByText("LIVE")).not.toBeInTheDocument();
    expect(screen.getByText("NOW PLAYING")).toBeInTheDocument();
    expect(screen.getByTestId("SkipNextIcon")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Disconnect DJ" })).not.toBeInTheDocument();
  });

  it("is mentioned before the station is stopped or restarted", async () => {
    setupAuth();
    const user = openStation();
    await screen.findByText("Test station");
    await pushStatus(playing);
    await user.click(await screen.findByRole("button", { name: "Stop" }));
    expect(within(await screen.findByRole("dialog")).queryByRole("alert")).not.toBeInTheDocument();
    await pushStatus(live);
    expect(within(screen.getByRole("dialog")).getByRole("alert")).toHaveTextContent(
      "Nova is on air and will be disconnected.",
    );
  });

  it("is shown in the list of stations", async () => {
    setupAuth();
    render(<StationsListPage />, { route: "/stations" });
    await screen.findByText("Test station");
    await pushStatus(live);
    expect(screen.getByText("LIVE")).toBeInTheDocument();
    expect(screen.getByText("Nova · Night set · 1:02:05")).toBeInTheDocument();
  });
});

describe("the jingle deck", () => {
  beforeEach(() => {
    setupAuth();
    seedJingleSet({
      station_id: "s1",
      name: "Idents",
      jingles: [
        fakeJingle({ id: "j1", name: "Morning" }),
        fakeJingle({ id: "j2", name: "Old", enabled: false }),
        fakeJingle({ id: "j3", name: "Christmas", valid_until: "2020-12-26" }),
      ],
    });
    seedJingleSet({ station_id: "s1", name: "Nothing in it" });
  });

  const openQueue = async () => {
    const user = openStation();
    await user.click(await screen.findByRole("tab", { name: /queue/i }));
    return { user, toggle: await screen.findByRole("button", { name: "Jingle deck" }) };
  };

  it("opens while a DJ is on air, and plays and stops over the show", async () => {
    const requests: unknown[] = [];
    server.use(
      http.post("/api/stations/s1/jingles/play", async ({ request }) => {
        requests.push(await request.json());
        return new HttpResponse(null, { status: 204 });
      }),
      http.post("/api/stations/s1/jingles/stop", () => {
        requests.push("stop");
        return new HttpResponse(null, { status: 204 });
      }),
    );
    const { user, toggle } = await openQueue();
    await pushStatus(playing);
    expect(toggle).toHaveAttribute("aria-expanded", "false");
    expect(screen.queryByRole("button", { name: "Stop jingle" })).not.toBeInTheDocument();

    await pushStatus(live);
    expect(toggle).toHaveAttribute("aria-expanded", "true");
    const button = await screen.findByRole("button", { name: /^Morning/ });
    expect(screen.getByText(/A DJ hears it only on the stream/)).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /^(Old|Christmas)/ })).not.toBeInTheDocument();
    expect(screen.queryByRole("group", { name: "Nothing in it" })).not.toBeInTheDocument();

    await user.click(button);
    expect(button).toHaveAttribute("aria-pressed", "true");
    await waitFor(() => expect(requests).toEqual([{ jingle_id: "j1" }]));
    await user.click(screen.getByRole("button", { name: "Stop jingle" }));
    await waitFor(() => expect(button).toHaveAttribute("aria-pressed", "false"));
    expect(requests).toEqual([{ jingle_id: "j1" }, "stop"]);

    // Closed by hand, it stays closed.
    await user.click(toggle);
    await pushStatus(live);
    expect(toggle).toHaveAttribute("aria-expanded", "false");
  });

  it.each<[string, number, string, string]>([
    ["the station is not started", 409, "STREAM_NOT_PLAYING", "There is no active stream."],
    ["its file is missing", 404, "NOT_FOUND", "The requested resource was not found."],
  ])("shows an error and marks no button when %s", async (_, status, code, message) => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    server.use(http.post("/api/stations/s1/jingles/play", () => HttpResponse.json({ code }, { status })));
    const { user, toggle } = await openQueue();
    await user.click(toggle);
    const button = await screen.findByRole("button", { name: /^Morning/ });
    await user.click(button);
    expect(await screen.findByText(message)).toBeInTheDocument();
    await waitFor(() => expect(button).toHaveAttribute("aria-pressed", "false"));
  });

  it("cannot be used before the station is started", async () => {
    const station = fakeStation({ id: "s1", name: "Test station", is_started: false });
    server.use(http.get("/api/stations/s1", () => HttpResponse.json(station)));
    const { user, toggle } = await openQueue();
    await user.click(toggle);
    expect(await screen.findByText("Start the station to play jingles.")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: /^Morning/ })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Stop jingle" })).toBeDisabled();
  });
});

describe("station permissions", () => {
  const signIn = (...permissions: StationPermission[]) =>
    setupAuth({
      role: "user",
      permissions: {
        all: false,
        global: [],
        every_station: [],
        stations: { s1: permissions },
        every_playlist: [],
        playlists: {},
      },
    });
  const tabNames = async () => {
    await screen.findByText("Test station");
    return screen.getAllByRole("tab").map((tab) => tab.textContent?.replace(/ \(\d+\)$/, ""));
  };

  it("shows a viewer the station without any way to change it", async () => {
    signIn("station.view");
    const user = openStation();
    expect(await tabNames()).toEqual(["Library", "Queue", "Mount points"]);
    expect(screen.queryByRole("button", { name: /^(Start|Stop|Restart|Edit)$/ })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Add from Main Library" })).not.toBeInTheDocument();

    await user.click(screen.getByRole("tab", { name: /queue/i }));
    await push({ type: "queue_update", data: queue });
    await pushStatus(playing);
    expect(await screen.findByText("After the show")).toBeInTheDocument();
    expect(screen.queryByTestId("SkipNextIcon")).not.toBeInTheDocument();
    expect(screen.queryByTestId("DeleteIcon")).not.toBeInTheDocument();
    expect(screen.queryByRole("checkbox")).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Add from Library" })).not.toBeInTheDocument();
    await pushStatus(live);
    expect(screen.queryByRole("button", { name: "Disconnect DJ" })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Jingle deck" })).not.toBeInTheDocument();

    await user.click(screen.getByRole("tab", { name: "Mount points" }));
    expect(screen.queryByRole("button", { name: "Add mount point" })).not.toBeInTheDocument();
  });

  it.each<[StationPermission, string[]]>([
    ["station.programming", ["Library", "Queue", "Schedule", "TTS", "Jingles", "Ads", "Mount points"]],
    ["station.streamers", ["Library", "Queue", "DJ", "Mount points"]],
    ["station.recordings", ["Library", "Queue", "Recordings", "Mount points"]],
    ["station.reports", ["Library", "Queue", "Ads", "Statistics", "Mount points"]],
    ["station.settings", ["Library", "Queue", "Mount points", "Settings"]],
    ["station.webhooks", ["Library", "Queue", "Mount points", "Webhooks"]],
  ])("opens the tabs of %s", async (permission, expected) => {
    signIn(permission);
    openStation();
    expect(await tabNames()).toEqual(expected);
  });

  it("allows actions in the list per station", async () => {
    signIn("station.settings");
    server.use(
      http.get("/api/stations", () =>
        HttpResponse.json([fakeStation({ id: "s1", name: "Mine" }), fakeStation({ id: "s2", name: "Other" })]),
      ),
    );
    render(<StationsListPage />, { route: "/stations" });
    const mine = (await screen.findByText("Mine")).closest("tr") as HTMLElement;
    const other = screen.getByText("Other").closest("tr") as HTMLElement;
    await waitFor(() => expect(within(mine).getByRole("button", { name: "Edit" })).toBeEnabled());
    expect(within(mine).getByRole("button", { name: "Delete" })).toBeDisabled();
    expect(within(other).getByRole("button", { name: "Edit" })).toBeDisabled();
    expect(screen.queryByRole("button", { name: "Add Station" })).not.toBeInTheDocument();
  });
});
