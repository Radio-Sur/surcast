import { fireEvent } from "@testing-library/react";
import { HttpResponse, http } from "msw";
import { Route, Routes } from "react-router-dom";
import { beforeEach, describe, expect, it } from "vitest";
import { fakePlaylist, fakeStation } from "@/mocks/data";
import { server } from "@/mocks/server";
import { PlaylistDetailPage } from "@/pages/playlists/detail";
import { PlaylistsListPage } from "@/pages/playlists/list";
import { render, screen, setupAuth, userEvent, waitFor, within } from "@/test/test-utils";
import type { Playlist } from "@/types";

const RECORD = "Record when it is on air";
const CLEAN = "Without jingles and speech";
const SONGS = "Keep a list of the songs played";

const OFF = {
  record: false,
  record_clean: false,
  record_format: "mp3",
  record_bitrate_kbps: 192,
  tracklist: false,
};

let sent: unknown[];

beforeEach(() => {
  setupAuth();
  sent = [];
  server.use(
    http.get("/api/stations", () => HttpResponse.json([fakeStation({ id: "s1" })])),
    http.get("/api/playlists", () => HttpResponse.json([])),
    http.post("/api/playlists", async ({ request }) => {
      sent.push(await request.json());
      return HttpResponse.json(fakePlaylist(), { status: 201 });
    }),
  );
});

async function openEditor(overrides: Partial<Playlist> = {}) {
  const playlist = fakePlaylist({ id: "p1", slug: "p1", name: "Evening", description: "", ...overrides });
  server.use(
    http.get("/api/playlists/p1", () => HttpResponse.json(playlist)),
    http.get("/api/playlists/p1/songs", () => HttpResponse.json({ songs: [], total: 0, page: 1, per_page: 50 })),
    http.put("/api/playlists/p1", async ({ request }) => {
      sent.push(await request.json());
      return HttpResponse.json(playlist);
    }),
  );
  render(
    <Routes>
      <Route path="/playlists/:id" element={<PlaylistDetailPage />} />
    </Routes>,
    { route: "/playlists/p1" },
  );
  const user = userEvent.setup();
  await user.click(await screen.findByRole("button", { name: /edit/i }));
  return { user, dialog: await screen.findByRole("dialog") };
}

async function openCreator() {
  render(<PlaylistsListPage />, { route: "/playlists" });
  const user = userEvent.setup();
  await user.click(await screen.findByRole("button", { name: "New Playlist" }));
  const dialog = await screen.findByRole("dialog");
  fireEvent.change(within(dialog).getByLabelText("Name"), { target: { value: "Evening" } });
  return { user, dialog };
}

describe("recording settings of a playlist", () => {
  it("shows what depends on recording only while it is on, and saves a bitrate the format has", async () => {
    const { user, dialog } = await openEditor({ record_bitrate_kbps: 320 });
    expect(within(dialog).queryByRole("switch", { name: CLEAN })).not.toBeInTheDocument();
    expect(within(dialog).queryByRole("combobox", { name: "Format" })).not.toBeInTheDocument();
    await user.click(within(dialog).getByRole("switch", { name: SONGS }));

    await user.click(within(dialog).getByRole("switch", { name: RECORD }));
    const clean = within(dialog).getByRole("switch", { name: CLEAN });
    expect(clean).toHaveAccessibleDescription(/Listeners hear no difference/);
    await user.click(clean);
    await user.click(await within(dialog).findByRole("combobox", { name: "Format" }));
    // AAC ends at 256 kbit/s.
    await user.click(await screen.findByRole("option", { name: "AAC" }));
    await user.click(within(dialog).getByRole("button", { name: "Save" }));

    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
    expect(sent).toEqual([
      {
        name: "Evening",
        mode: "standard",
        record: true,
        record_clean: true,
        record_format: "aac",
        record_bitrate_kbps: 256,
        tracklist: true,
      },
    ]);
  });

  it("saves a playlist without recording", async () => {
    const { user, dialog } = await openEditor({ record: true });
    await user.click(within(dialog).getByRole("switch", { name: RECORD }));
    await user.click(within(dialog).getByRole("button", { name: "Save" }));
    await waitFor(() => expect(sent).toEqual([{ name: "Evening", mode: "standard", ...OFF }]));
  });

  it.each([
    ["AUDIO_FORMAT_UNSUPPORTED", 400, /This format does not support the selected bitrate/],
    ["PERMISSION_DENIED", 403, /Your account does not have permission to do this/],
  ])("keeps the dialog and the choice when the server answers %s", async (code, status, message) => {
    const { user, dialog } = await openEditor();
    server.use(http.put("/api/playlists/p1", () => HttpResponse.json({ code, error: "raw reason" }, { status })));
    await user.click(within(dialog).getByRole("switch", { name: RECORD }));
    await user.click(within(dialog).getByRole("button", { name: "Save" }));
    expect(await screen.findByText(message)).toBeInTheDocument();
    expect(within(screen.getByRole("dialog")).getByRole("switch", { name: RECORD })).toBeChecked();
  });

  it("sends no recording settings that were not changed", async () => {
    const { user, dialog } = await openEditor({ record: true, tracklist: true });
    fireEvent.change(within(dialog).getByLabelText("Name"), { target: { value: "Night" } });
    // There and back again is no change.
    await user.click(within(dialog).getByRole("switch", { name: SONGS }));
    await user.click(within(dialog).getByRole("switch", { name: SONGS }));
    await user.click(within(dialog).getByRole("button", { name: "Save" }));
    await waitFor(() => expect(sent).toEqual([{ name: "Night", mode: "standard" }]));
  });

  it("starts off for a new playlist", async () => {
    const { user, dialog } = await openCreator();
    expect(within(dialog).getByRole("switch", { name: RECORD })).not.toBeChecked();
    expect(within(dialog).getByRole("switch", { name: SONGS })).not.toBeChecked();
    await user.click(within(dialog).getByRole("button", { name: "Create" }));
    await waitFor(() => expect(sent).toEqual([{ name: "Evening", mode: "standard" }]));
  });

  it("creates a recorded playlist, and forgets the choice for the next one", async () => {
    const { user, dialog } = await openCreator();
    await user.click(within(dialog).getByRole("switch", { name: RECORD }));
    await user.click(within(dialog).getByRole("button", { name: "Create" }));
    await waitFor(() => expect(sent).toEqual([{ name: "Evening", mode: "standard", ...OFF, record: true }]));

    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
    await user.click(screen.getByRole("button", { name: "New Playlist" }));
    expect(await screen.findByRole("switch", { name: RECORD })).not.toBeChecked();
  });

  describe("without the permission for recordings", () => {
    beforeEach(() => {
      setupAuth({
        role: "user",
        permissions: {
          all: false,
          global: ["library.view", "playlists.create"],
          every_station: [],
          stations: { s1: ["station.view"] },
          every_playlist: ["playlist.view", "playlist.edit"],
          playlists: {},
        },
      });
    });

    it("shows the settings read-only, and still renames the playlist", async () => {
      const { user, dialog } = await openEditor({ record: true, record_clean: true });
      const group = within(dialog).getByRole("group", { name: "Recording" });
      expect(group).toHaveAccessibleDescription(/“Recordings” permission/);
      expect(within(group).getByRole("switch", { name: RECORD })).toBeChecked();
      for (const control of within(group).getAllByRole("switch")) expect(control).toBeDisabled();
      expect(await within(group).findByRole("combobox", { name: "Format" })).toHaveAttribute("aria-disabled", "true");

      fireEvent.change(within(dialog).getByLabelText("Name"), { target: { value: "Night" } });
      await user.click(within(dialog).getByRole("button", { name: "Save" }));
      await waitFor(() => expect(sent).toEqual([{ name: "Night", mode: "standard" }]));
    });

    it("creates a playlist without offering them", async () => {
      const { user, dialog } = await openCreator();
      expect(within(dialog).queryByRole("switch")).not.toBeInTheDocument();
      await user.click(within(dialog).getByRole("button", { name: "Create" }));
      await waitFor(() => expect(sent).toEqual([{ name: "Evening", mode: "standard" }]));
    });
  });

  it("does not exist for demo accounts", async () => {
    setupAuth({ role: "demo" });
    const { user, dialog } = await openCreator();
    expect(within(dialog).queryByRole("switch")).not.toBeInTheDocument();
    await user.click(within(dialog).getByRole("button", { name: "Create" }));
    await waitFor(() => expect(sent).toEqual([{ name: "Evening", mode: "standard" }]));
  });

  it("does not exist for demo accounts that edit a playlist", async () => {
    setupAuth({ role: "demo" });
    const { user, dialog } = await openEditor();
    expect(within(dialog).queryByRole("switch")).not.toBeInTheDocument();
    await user.click(within(dialog).getByRole("button", { name: "Save" }));
    await waitFor(() => expect(sent).toEqual([{ name: "Evening", mode: "standard" }]));
  });
});
