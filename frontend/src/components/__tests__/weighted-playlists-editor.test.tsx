import { expect, it, vi } from "vitest";
import { WeightedPlaylistsEditor } from "@/components/weighted-playlists-editor";
import { fakePlaylist } from "@/mocks/data";
import { render, screen, userEvent } from "@/test/test-utils";

const playlists = [fakePlaylist({ id: "p1", name: "Rock" }), fakePlaylist({ id: "p2", name: "Jazz" })];
const rock = { id: "e1", playlist_id: "p1", playlist_name: "Rock", weight: 3 };
const jazz = { id: "e2", playlist_id: "p2", playlist_name: "Jazz", weight: 1 };

function setup(entries = [rock, jazz]) {
  const props = { onAdd: vi.fn(), onUpdateWeight: vi.fn(), onRemove: vi.fn() };
  render(<WeightedPlaylistsEditor playlists={playlists} entries={entries} isAdding={false} {...props} />);
  return { ...props, user: userEvent.setup() };
}

it("warns that nothing would play without a playlist", () => {
  setup([]);
  expect(screen.getByRole("alert")).toHaveTextContent("AutoDJ has nothing to play");
});

it("shows what the shares amount to and saves only a valid changed one", async () => {
  const { user, onUpdateWeight } = setup();
  expect(screen.getByText("75% of songs")).toBeInTheDocument();
  expect(screen.getByText("25% of songs")).toBeInTheDocument();

  const share = screen.getByRole("spinbutton", { name: "Share of the playlist Rock" });
  await user.clear(share);
  await user.type(share, "0{Enter}");
  expect(share).toHaveValue(3);
  await user.clear(share);
  await user.tab();
  expect(onUpdateWeight).not.toHaveBeenCalled();
  await user.clear(share);
  await user.type(share, "5");
  await user.tab();
  expect(onUpdateWeight.mock.calls).toEqual([["e1", 5]]);
});

it("offers only playlists that are not on the list yet", async () => {
  const { user, onAdd } = setup([rock]);
  await user.click(screen.getByRole("combobox", { name: "Playlist" }));
  expect(screen.queryByRole("option", { name: "Rock" })).not.toBeInTheDocument();
  await user.click(screen.getByRole("option", { name: "Jazz" }));
  const share = screen.getByRole("spinbutton", { name: "Share" });
  await user.clear(share);
  await user.type(share, "2");
  await user.click(screen.getByRole("button", { name: "Add" }));
  expect(onAdd).toHaveBeenCalledWith("p2", 2);
});
