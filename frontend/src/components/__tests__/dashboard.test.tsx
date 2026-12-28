import { configure } from "@testing-library/react";
import { HttpResponse, http } from "msw";
import { beforeEach, describe, expect, it } from "vitest";
import { server } from "@/mocks/server";
import { DashboardPage } from "@/pages/dashboard";
import { render, screen, setupAuth, within } from "@/test/test-utils";

function signIn(global: string[]) {
  server.use(
    http.get("/api/auth/me", () =>
      HttpResponse.json({
        id: "u",
        username: "ola",
        display_name: "Ola",
        role: "user",
        permissions: { all: false, global, every_station: [], stations: {}, every_playlist: [], playlists: {} },
      }),
    ),
  );
}

configure({ asyncUtilTimeout: 5000 });
beforeEach(() => setupAuth());

describe("Dashboard", () => {
  it("tells connections from people, in total and per station", async () => {
    server.use(
      http.get("/api/stations", () =>
        HttpResponse.json([
          { id: "1", name: "Pop", description: "", slug: "pop" },
          { id: "2", name: "Rock", description: "", slug: "rock" },
        ]),
      ),
      http.get("/api/listeners/overview", () =>
        HttpResponse.json({
          range: "7d",
          total_now: 1234,
          unique_now: 987,
          stations: [
            { station_id: "1", name: "Pop FM", listeners: 1234, unique: 1, updated_at: null, online: true },
            { station_id: "2", name: "Rock FM", listeners: 0, unique: 0, updated_at: null, online: false },
          ],
          by_hour: [],
          by_weekday: [],
          series: [],
        }),
      ),
    );
    render(<DashboardPage />);
    expect((await screen.findByText("Connections now")).parentElement).toHaveTextContent("1,234");
    expect(screen.getByText("Unique listeners now").parentElement).toHaveTextContent("987");
    const pop = within(screen.getByText("Pop FM").parentElement as HTMLElement);
    expect(pop.getByText("1,234 connections")).toBeInTheDocument();
    expect(pop.getByText("1 unique listener")).toBeInTheDocument();
    expect(screen.getByText("Rock FM").parentElement).toHaveTextContent("Offline");
  });

  it("does not suggest creating a station to an account that cannot", async () => {
    signIn([]);
    server.use(http.get("/api/stations", () => HttpResponse.json([])));
    render(<DashboardPage />);
    expect(await screen.findByText(/Ask an administrator/)).toBeInTheDocument();
    expect(screen.queryByText(/Create your first radio station/)).not.toBeInTheDocument();
    expect(await screen.findByText("Welcome back, Ola")).toBeInTheDocument();
    expect(screen.queryByText("Connections now")).not.toBeInTheDocument();
  });

  it("offers creating a station to an account that may", async () => {
    signIn(["stations.create"]);
    server.use(http.get("/api/stations", () => HttpResponse.json([])));
    render(<DashboardPage />);
    expect(await screen.findByText(/Create your first radio station/)).toBeInTheDocument();
  });
});
