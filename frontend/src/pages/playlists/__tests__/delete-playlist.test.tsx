import { HttpResponse, http } from "msw";
import { beforeEach, describe, expect, it, vi } from "vitest";
import i18n from "@/i18n";
import { fakePlaylist } from "@/mocks/data";
import { server } from "@/mocks/server";
import { PlaylistsListPage } from "@/pages/playlists/list";
import { render, screen, setupAuth, userEvent, waitFor, within } from "@/test/test-utils";
import type { PlaylistUsage, PlaylistUse } from "@/types";

const deleted = vi.fn();

const use = (overrides: Partial<PlaylistUse>): PlaylistUse => ({
  kind: "auto_dj",
  name: "",
  day_of_week: null,
  station_id: "s1",
  station_name: "Rock FM",
  deleted: false,
  ...overrides,
});

const usage: PlaylistUsage = {
  uses: [
    use({ kind: "tts_rule", name: "Hour", deleted: true }),
    use({ kind: "schedule", name: "06:00-09:00", day_of_week: 0 }),
    use({ station_id: "s2", station_name: "Jazz FM" }),
  ],
  hidden_stations: 2,
};

beforeEach(async () => {
  await i18n.changeLanguage("en");
  deleted.mockClear();
  setupAuth();
  server.use(
    http.get("/api/playlists", () => HttpResponse.json([fakePlaylist({ id: "p1", name: "Morning" })])),
    http.delete("/api/playlists/p1", () => {
      deleted();
      return new HttpResponse(null, { status: 204 });
    }),
  );
});

async function openDialog() {
  const user = userEvent.setup();
  render(<PlaylistsListPage />, { route: "/playlists" });
  const row = (await screen.findByText("Morning")).closest("tr") as HTMLElement;
  await user.click(within(row).getAllByRole("button")[1]);
  return { user, dialog: await screen.findByRole("dialog") };
}

const lists = (dialog: HTMLElement) =>
  within(dialog)
    .getAllByRole("list")
    .map((list) =>
      within(list)
        .getAllByRole("listitem")
        .map((item) => item.textContent),
    );

describe("deleting a playlist", () => {
  it("tells what goes with it, and deletes it all the same", async () => {
    server.use(http.get("/api/playlists/p1/usage", () => HttpResponse.json(usage)));
    const { user, dialog } = await openDialog();
    expect(await within(dialog).findByText("Will be deleted together with the playlist:")).toBeInTheDocument();
    expect(within(dialog).getByText("Will stay, but without this playlist:")).toBeInTheDocument();
    expect(lists(dialog)).toEqual([
      ["Rock FM: TTS rule – Hour"],
      ["Rock FM: weekly schedule – Mon 06:00-09:00", "Jazz FM: AutoDJ"],
    ]);
    expect(within(dialog).getByText(/^2 more stations/)).toBeInTheDocument();

    await user.click(within(dialog).getByRole("button", { name: "Delete" }));
    await waitFor(() => expect(deleted).toHaveBeenCalledTimes(1));
  });

  it("speaks Polish", async () => {
    await i18n.changeLanguage("pl");
    server.use(http.get("/api/playlists/p1/usage", () => HttpResponse.json(usage)));
    const { dialog } = await openDialog();
    expect(await within(dialog).findByText("Zostaną usunięte razem z playlistą:")).toBeInTheDocument();
    expect(within(dialog).getByText("Rock FM: reguła TTS – Hour")).toBeInTheDocument();
    expect(within(dialog).getByText(/^Używają jej jeszcze 2 stacje/)).toBeInTheDocument();
  });

  it("can be confirmed only after the check, and warns of nothing when nothing uses it", async () => {
    let answer = () => {};
    const waiting = new Promise<void>((resolve) => {
      answer = resolve;
    });
    server.use(
      http.get("/api/playlists/p1/usage", async () => {
        await waiting;
        return HttpResponse.json({ uses: [], hidden_stations: 0 });
      }),
    );
    const { dialog } = await openDialog();
    const confirm = within(dialog).getByRole("button", { name: "Delete" });
    expect(confirm).toBeDisabled();
    answer();
    await waitFor(() => expect(confirm).toBeEnabled());
    expect(within(dialog).queryByRole("alert")).not.toBeInTheDocument();
  });

  it("stays possible when the check fails", async () => {
    server.use(http.get("/api/playlists/p1/usage", () => HttpResponse.json({ error: "x" }, { status: 500 })));
    const { user, dialog } = await openDialog();
    expect(await within(dialog).findByText(/Could not check what uses this playlist/)).toBeInTheDocument();
    await user.click(within(dialog).getByRole("button", { name: "Delete" }));
    await waitFor(() => expect(deleted).toHaveBeenCalledTimes(1));
  });
});
