import { HttpResponse, http } from "msw";
import { Route, Routes } from "react-router-dom";
import { beforeEach, describe, expect, it } from "vitest";
import { server } from "@/mocks/server";
import { StationDetailPage } from "@/pages/stations/detail";
import { render, screen, setupAuth, userEvent, waitFor } from "@/test/test-utils";
import type { StationPermission } from "@/types/accounts";

beforeEach(() => {
  server.resetHandlers();
  setupAuth();
});

const mockStation = {
  id: "station-1",
  name: "Test Station",
  description: "A test station",
  slug: "test-station",
  default_mount: "/main.mp3",
  current_song_index: 0,
  prebuffer_bytes: 16384,
  played_limit: 100,
  default_fade_ms: 3000,
  created_by: "1",
  created_at: "2026-01-01T00:00:00Z",
  updated_at: "2026-01-01T00:00:00Z",
};

describe("Station Detail Page", () => {
  it("shows not found when station does not exist", async () => {
    server.use(
      http.get("/api/stations/station-1", () => HttpResponse.json(null, { status: 404 })),
      http.get("/api/stations/station-1/songs", () => HttpResponse.json([])),
      http.get("/api/stations/station-1/queue", () => HttpResponse.json([])),
      http.get("/api/songs", () => HttpResponse.json([])),
      http.get("/api/playlists", () => HttpResponse.json([])),
    );
    render(
      <Routes>
        <Route path="/stations/:id" element={<StationDetailPage />} />
      </Routes>,
      { route: "/stations/station-1" },
    );
    await waitFor(() => expect(screen.getByText("The requested resource was not found.")).toBeInTheDocument(), {
      timeout: 5000,
    });
  });

  it("renders station name and tabs", async () => {
    server.use(
      http.get("/api/stations/station-1", () => HttpResponse.json(mockStation)),
      http.get("/api/stations/station-1/songs", () => HttpResponse.json([])),
      http.get("/api/stations/station-1/queue", () => HttpResponse.json([])),
      http.get("/api/songs", () => HttpResponse.json([])),
      http.get("/api/playlists", () => HttpResponse.json([])),
    );
    render(
      <Routes>
        <Route path="/stations/:id" element={<StationDetailPage />} />
      </Routes>,
      { route: "/stations/station-1" },
    );
    await waitFor(() => expect(screen.getByText("Test Station")).toBeInTheDocument(), { timeout: 5000 });
    expect(screen.getByRole("tab", { name: /settings/i })).toBeInTheDocument();
    expect(screen.getByRole("tab", { name: /schedule/i })).toBeInTheDocument();
    expect(screen.getByRole("tab", { name: /library/i })).toBeInTheDocument();
    expect(screen.getByRole("tab", { name: /queue/i })).toBeInTheDocument();
  });

  it("shows start restart and edit buttons", async () => {
    server.use(
      http.get("/api/stations/station-1", () => HttpResponse.json(mockStation)),
      http.get("/api/stations/station-1/songs", () => HttpResponse.json([])),
      http.get("/api/stations/station-1/queue", () => HttpResponse.json([])),
      http.get("/api/songs", () => HttpResponse.json([])),
      http.get("/api/playlists", () => HttpResponse.json([])),
    );
    render(
      <Routes>
        <Route path="/stations/:id" element={<StationDetailPage />} />
      </Routes>,
      { route: "/stations/station-1" },
    );
    await waitFor(() => expect(screen.getByText("Test Station")).toBeInTheDocument(), { timeout: 5000 });
    expect(screen.getByRole("button", { name: "Start" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: /restart/i })).toBeInTheDocument();
  });

  it("opens the edit dialog from the header instead of navigating away", async () => {
    server.use(
      http.get("/api/stations/station-1", () => HttpResponse.json(mockStation)),
      http.get("/api/stations/station-1/songs", () => HttpResponse.json([])),
      http.get("/api/stations/station-1/queue", () => HttpResponse.json([])),
      http.get("/api/songs", () => HttpResponse.json([])),
      http.get("/api/playlists", () => HttpResponse.json([])),
    );
    render(
      <Routes>
        <Route path="/stations/:id" element={<StationDetailPage />} />
      </Routes>,
      { route: "/stations/station-1" },
    );
    await waitFor(() => expect(screen.getByText("Test Station")).toBeInTheDocument(), { timeout: 5000 });

    const user = userEvent.setup();
    await user.click(screen.getByRole("button", { name: /edit/i }));

    expect(await screen.findByRole("dialog")).toBeInTheDocument();
    expect(screen.getByRole("heading", { name: /edit station/i })).toBeInTheDocument();
    expect(screen.getByDisplayValue("Test Station")).toBeInTheDocument();
    expect(screen.getByDisplayValue("A test station")).toBeInTheDocument();
  });

  it("keeps schedule, clocks and rotations from accounts that may not change the program", async () => {
    server.use(
      http.get("/api/stations/station-1", () => HttpResponse.json(mockStation)),
      http.get("/api/stations/station-1/songs", () => HttpResponse.json([])),
      http.get("/api/stations/station-1/queue", () => HttpResponse.json([])),
      http.get("/api/songs", () => HttpResponse.json([])),
      http.get("/api/playlists", () => HttpResponse.json([])),
    );
    const open = (granted: StationPermission[]) => {
      setupAuth({
        role: "user",
        permissions: {
          all: false,
          global: [],
          every_station: [],
          stations: { "station-1": granted },
          every_playlist: [],
          playlists: {},
        },
      });
      return render(
        <Routes>
          <Route path="/stations/:id" element={<StationDetailPage />} />
        </Routes>,
        { route: "/stations/station-1" },
      );
    };

    const viewer = open(["station.view", "station.queue"]);
    expect(await screen.findByRole("tab", { name: /queue/i })).toBeInTheDocument();
    expect(screen.queryByRole("tab", { name: /schedule/i })).not.toBeInTheDocument();
    viewer.unmount();

    open(["station.view", "station.programming"]);
    await userEvent.click(await screen.findByRole("tab", { name: /schedule/i }));
    expect(await screen.findByRole("heading", { name: "Clocks" })).toBeInTheDocument();
    expect(screen.getByRole("heading", { name: "Rotations" })).toBeInTheDocument();
  });
});
