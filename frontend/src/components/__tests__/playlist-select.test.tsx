import { describe, expect, it, vi } from "vitest";
import { PlaylistSelect } from "@/components/playlist-select";
import { fakePlaylist } from "@/mocks/data";
import { render, screen, userEvent } from "@/test/test-utils";

const playlists = [fakePlaylist({ id: "p1", name: "Hits" }), fakePlaylist({ id: "p2", name: "News" })];

describe("PlaylistSelect", () => {
  it("keeps a chosen playlist the account may not see, by its name if that is known", async () => {
    const onChange = vi.fn();
    const field = { label: "Playlist", playlists, onChange };
    const { rerender } = render(
      <PlaylistSelect {...field} value="hidden" saved={{ playlist_id: "hidden", playlist_name: "Secret" }} />,
    );
    const box = screen.getByRole("combobox", { name: "Playlist" });
    expect(box).toHaveTextContent("Secret");
    // The name belongs to another playlist.
    rerender(<PlaylistSelect {...field} value="hidden" saved={{ playlist_id: "other", playlist_name: "Secret" }} />);
    expect(box).toHaveTextContent("The playlist chosen before");

    await userEvent.click(box);
    const options = await screen.findAllByRole("option");
    expect(options.map((option) => option.textContent)).toEqual(["The playlist chosen before", "Hits", "News"]);
    await userEvent.click(options[2]);
    expect(onChange).toHaveBeenCalledWith("p2");
    rerender(<PlaylistSelect {...field} value="p2" />);
    await userEvent.click(box);
    expect(await screen.findAllByRole("option")).toHaveLength(2);
  });
});
