import { act } from "@testing-library/react";
import { HttpResponse, http } from "msw";
import { Route, Routes } from "react-router-dom";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { fakeLiveStreamStatus, fakeQueueItem, fakeStation, fakeStreamStatus } from "@/mocks/data";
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

describe("station permissions", () => {
  const signIn = (...permissions: StationPermission[]) =>
    setupAuth({
      role: "user",
      permissions: { all: false, global: [], every_station: [], stations: { s1: permissions } },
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

    await user.click(screen.getByRole("tab", { name: "Mount points" }));
    expect(screen.queryByRole("button", { name: "Add mount point" })).not.toBeInTheDocument();
  });

  it.each<[StationPermission, string[]]>([
    ["station.programming", ["Library", "Queue", "Schedule", "TTS", "Jingles", "Mount points"]],
    ["station.streamers", ["Library", "Queue", "DJ", "Mount points"]],
    ["station.recordings", ["Library", "Queue", "Recordings", "Mount points"]],
    ["station.reports", ["Library", "Queue", "Statistics", "Mount points"]],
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
