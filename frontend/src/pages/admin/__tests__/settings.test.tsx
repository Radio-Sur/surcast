import { configure } from "@testing-library/react";
import { HttpResponse, http } from "msw";
import { Route, Routes } from "react-router-dom";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { server } from "@/mocks/server";
import { AdminSettingsPage } from "@/pages/admin/settings";
import { render, screen, setupAuth, userEvent, waitFor, within } from "@/test/test-utils";
import type { SystemSettings } from "@/types/stats";

configure({ asyncUtilTimeout: 5000 });

let saved: SystemSettings[];

beforeEach(() => {
  setupAuth();
  saved = [];
  server.use(
    http.put("/api/admin/settings", async ({ request }) => {
      const settings = (await request.json()) as SystemSettings;
      saved.push(settings);
      return HttpResponse.json(settings);
    }),
  );
});

/** Stored: history 365 days, statistics 90 days, recordings forever. */
async function open() {
  render(<AdminSettingsPage />);
  const section = async (name: string) => within(await screen.findByRole("group", { name }));
  return {
    user: userEvent.setup(),
    history: await section("Play history"),
    statistics: await section("Listener statistics"),
    recordings: await section("Recordings"),
    logs: await section("Logs"),
  };
}

const saveButton = () => screen.getByRole("button", { name: "Save" });

describe("AdminSettingsPage", () => {
  it("shows a stored 0 as kept forever, along with the space in use", async () => {
    const { history, statistics, recordings } = await open();
    expect(recordings.getByRole("switch")).toBeChecked();
    expect(recordings.queryByRole("spinbutton")).not.toBeInTheDocument();
    expect(history.getByRole("switch")).not.toBeChecked();
    expect(history.getByRole("spinbutton")).toHaveValue(365);
    expect(saveButton()).toBeDisabled();

    expect(await history.findByText("Now: 1,200 entries, 2.0 MB")).toBeInTheDocument();
    expect(statistics.getByText("Now: 1 entry, 8.0 KB")).toBeInTheDocument();
    expect(recordings.getByText("Now: 3 files, 1.5 GB")).toBeInTheDocument();
  });

  it("stores 0 for forever without asking, because nothing gets deleted", async () => {
    const { user, history } = await open();
    await user.click(history.getByRole("switch"));
    await user.click(saveButton());
    await waitFor(() =>
      expect(saved).toEqual([
        { play_history_days: 0, listener_stats_days: 90, recordings_days: 0, audit_log_days: 365, log_days: 14 },
      ]),
    );
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    await waitFor(() => expect(saveButton()).toBeDisabled());
  });

  it("saves a longer period without asking", async () => {
    const { user, statistics } = await open();
    const days = statistics.getByRole("spinbutton");
    await user.clear(days);
    await user.type(days, "120");
    await user.click(saveButton());
    await waitFor(() => expect(saved[0]?.listener_stats_days).toBe(120));
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  });

  it("asks before a shorter period and names only the data that will go", async () => {
    const { user, history, statistics, recordings, logs } = await open();
    // Forever -> 30 days is shorter too, although 30 > 0.
    await user.click(recordings.getByRole("switch"));
    await user.clear(history.getByRole("spinbutton"));
    await user.type(history.getByRole("spinbutton"), "1");
    await user.clear(statistics.getByRole("spinbutton"));
    await user.type(statistics.getByRole("spinbutton"), "91");
    await user.clear(logs.getByRole("spinbutton"));
    await user.type(logs.getByRole("spinbutton"), "7");

    await user.click(saveButton());
    const dialog = within(await screen.findByRole("dialog"));
    expect(dialog.getAllByRole("listitem").map((item) => item.textContent)).toEqual([
      "play history older than 1 day",
      "recordings older than 30 days",
      "logs older than 7 days",
    ]);
    expect(saved).toEqual([]);

    await user.click(dialog.getByRole("button", { name: "Cancel" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
    expect(saved).toEqual([]);

    await user.click(saveButton());
    await user.click(await screen.findByRole("button", { name: "Save and delete" }));
    await waitFor(() =>
      expect(saved).toEqual([
        { play_history_days: 1, listener_stats_days: 91, recordings_days: 30, audit_log_days: 365, log_days: 7 },
      ]),
    );
    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
  });

  it("refuses 0, fractions and an empty field, which must never turn into forever", async () => {
    const { user, history } = await open();
    const days = history.getByRole("spinbutton");
    await user.clear(days);
    expect(saveButton()).toBeDisabled();
    for (const value of ["0", "1.5", "36501"]) {
      await user.clear(days);
      await user.type(days, value);
      expect(history.getByText(/whole number from 1 to 36500/)).toBeInTheDocument();
      expect(saveButton()).toBeDisabled();
    }
  });

  it("keeps the unsaved values when saving fails", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    server.use(http.put("/api/admin/settings", () => new HttpResponse(null, { status: 500 })));
    const { user, history } = await open();
    const days = history.getByRole("spinbutton");
    await user.clear(days);
    await user.type(days, "400");
    await user.click(saveButton());
    expect(await screen.findByRole("alert")).toBeInTheDocument();
    expect(days).toHaveValue(400);
    expect(saveButton()).toBeEnabled();
  });

  it("sends accounts without system.settings home without asking for the settings", async () => {
    const requested = vi.fn();
    server.use(
      http.get("/api/auth/me", () =>
        HttpResponse.json({
          id: "u",
          username: "ola",
          role: "user",
          permissions: {
            all: false,
            global: ["library.view"],
            every_station: [],
            stations: {},
            every_playlist: [],
            playlists: {},
          },
        }),
      ),
      http.get("/api/admin/settings", () => {
        requested();
        return new HttpResponse(null, { status: 403 });
      }),
    );
    render(
      <Routes>
        <Route path="/" element={<p>Home</p>} />
        <Route path="/admin/settings" element={<AdminSettingsPage />} />
      </Routes>,
      { route: "/admin/settings" },
    );
    expect(await screen.findByText("Home")).toBeInTheDocument();
    expect(requested).not.toHaveBeenCalled();
  });
});
