import { beforeEach, describe, expect, it, vi } from "vitest";
import i18n from "@/i18n";
import { rtlRender, screen, userEvent, within } from "@/test/test-utils";
import type { AzuracastContents } from "@/types/azuracast";
import { SelectionForm } from "../selection-form";
import { fakeContents, fakePlaylist, fakeSmallStation, fakeStation, NO_MEDIA } from "./fake-contents";

const ROCK = {
  id: 1,
  media: { mode: "all" },
  playlists: [11, 12, 13],
  settings: true,
  streamers: true,
  recordings: true,
  webhooks: true,
  history: true,
};
const JAZZ = {
  id: 2,
  media: { mode: "all" },
  playlists: [],
  settings: true,
  streamers: false,
  recordings: false,
  webhooks: false,
  history: false,
};

/** With a single station its section is open from the start. */
const ONLY_ROCK = fakeContents({ stations: [fakeStation()] });

function open(contents: AzuracastContents, pending = false) {
  const onSubmit = vi.fn();
  const onCancel = vi.fn();
  rtlRender(<SelectionForm contents={contents} pending={pending} onSubmit={onSubmit} onCancel={onCancel} />);
  return { user: userEvent.setup({ delay: null, pointerEventsCheck: 0 }), onSubmit, onCancel };
}

const checkbox = (name: string) => screen.getByRole("checkbox", { name });
const radio = (name: string) => screen.getByRole("radio", { name });
const button = (name: string) => screen.getByRole("button", { name });
const list = (name: string) => within(screen.getByRole("group", { name }));

beforeEach(async () => {
  await i18n.changeLanguage("en");
});

describe("SelectionForm", () => {
  it("submits everything but the settings of the server when nothing is changed", async () => {
    const { user, onSubmit } = open(fakeContents());
    expect(checkbox("Server settings")).not.toBeChecked();
    expect(checkbox("Server settings")).toHaveAccessibleDescription(/replace the current settings of Surcast/);
    expect(screen.getByText("Chosen: 2 stations, 6 songs, 9.0 MB")).toBeInTheDocument();
    await user.click(button("Import"));
    expect(onSubmit).toHaveBeenCalledWith({ accounts: true, settings: false, stations: [ROCK, JAZZ] });
  });

  it("leaves out a station that is switched off and keeps its details for later", async () => {
    const { user, onSubmit } = open(ONLY_ROCK);
    await user.click(checkbox("Webhooks"));
    expect(checkbox("Import Rock FM")).toBePartiallyChecked();
    await user.click(checkbox("Import Rock FM"));
    expect(checkbox("DJs")).toBeDisabled();
    await user.click(button("Import"));
    expect(onSubmit).toHaveBeenLastCalledWith({ accounts: true, settings: false, stations: [] });
    await user.click(checkbox("Import Rock FM"));
    await user.click(button("Import"));
    expect(onSubmit).toHaveBeenLastCalledWith({
      accounts: true,
      settings: false,
      stations: [{ ...ROCK, webhooks: false }],
    });
  });

  it("changes only the station whose section is used", async () => {
    const { user, onSubmit } = open(fakeContents());
    await user.click(screen.getByRole("button", { name: /^Jazz FM/ }));
    const jazz = within(screen.getByRole("region", { name: /^Jazz FM/ }));
    expect(jazz.getByRole("checkbox", { name: "DJs" })).toBeDisabled();
    await user.click(jazz.getByRole("checkbox", { name: "Station settings" }));
    await user.click(button("Import"));
    expect(onSubmit).toHaveBeenCalledWith({
      accounts: true,
      settings: false,
      stations: [ROCK, { ...JAZZ, settings: false }],
    });
  });

  it("imports one playlist with only its songs", async () => {
    const { user, onSubmit } = open(ONLY_ROCK);
    const playlists = list("Playlists");
    await user.click(playlists.getByRole("button", { name: "Select none" }));
    await user.click(playlists.getByRole("checkbox", { name: "Hits" }));
    await user.click(radio("Only songs in the chosen playlists"));
    expect(radio("Only songs in the chosen playlists")).toHaveAccessibleDescription("up to 3 songs, size not known");
    expect(screen.getByText("Chosen: 1 station, up to 3 songs, at least 3.0 MB")).toBeInTheDocument();
    await user.click(button("Import"));
    expect(onSubmit).toHaveBeenCalledWith({
      accounts: true,
      settings: false,
      stations: [{ ...ROCK, media: { mode: "playlists" }, playlists: [11] }],
    });
  });

  it("imports chosen folders, and no files when none is left", async () => {
    const { user, onSubmit } = open(ONLY_ROCK);
    await user.click(radio("Only these folders"));
    await user.click(list("Folders").getByRole("checkbox", { name: "New" }));
    expect(radio("Only these folders")).toHaveAccessibleDescription("4 songs, 4.0 MB");
    await user.click(button("Import"));
    expect(onSubmit).toHaveBeenLastCalledWith({
      accounts: true,
      settings: false,
      stations: [{ ...ROCK, media: { mode: "folders", folders: ["", "Old"] } }],
    });
    await user.click(list("Folders").getByRole("checkbox", { name: "Songs in no folder" }));
    await user.click(list("Folders").getByRole("checkbox", { name: "Old" }));
    await user.click(button("Import"));
    expect(onSubmit).toHaveBeenLastCalledWith({
      accounts: true,
      settings: false,
      stations: [{ ...ROCK, media: { mode: "none" } }],
    });
  });

  it("explains an archive without media and offers no files only", async () => {
    const { user, onSubmit } = open(fakeContents({ stations: [fakeStation({ media: NO_MEDIA })] }));
    expect(screen.getByText(/made without media/)).toBeInTheDocument();
    expect(radio("No files")).toBeChecked();
    for (const name of ["All songs", "Only songs in the chosen playlists", "Only these folders"]) {
      expect(radio(name)).toBeDisabled();
    }
    expect(checkbox("Import Rock FM")).not.toBePartiallyChecked();
    await user.click(button("Import"));
    expect(onSubmit).toHaveBeenCalledWith({
      accounts: true,
      settings: false,
      stations: [{ ...ROCK, media: { mode: "none" } }],
    });
  });

  it("shows playlists that cannot be imported with the reason and never submits them", async () => {
    const { user, onSubmit } = open(ONLY_ROCK);
    const playlists = list("Playlists");
    const relay = playlists.getByRole("checkbox", { name: "Relay" });
    expect(relay).toBeDisabled();
    expect(relay).toHaveAccessibleDescription(/from another server/);
    expect(playlists.getByRole("checkbox", { name: "Wishes" })).toHaveAccessibleDescription(/requests of listeners/);
    await user.click(playlists.getByRole("button", { name: "Select none" }));
    await user.click(playlists.getByRole("button", { name: "Select all" }));
    expect(relay).not.toBeChecked();
    await user.click(button("Import"));
    expect(onSubmit).toHaveBeenCalledWith({ accounts: true, settings: false, stations: [ROCK] });
  });

  it("changes only the matches while a long list is filtered", async () => {
    const playlists = Array.from({ length: 16 }, (_, id) => fakePlaylist({ id, name: `List ${id}` }));
    const { user, onSubmit } = open(fakeContents({ stations: [fakeSmallStation({ playlists })] }));
    await user.type(screen.getByRole("searchbox", { name: "Filter by name" }), "LIST 1");
    expect(list("Playlists").getAllByRole("checkbox")).toHaveLength(7);
    await user.click(button("Deselect matches"));
    await user.click(button("Import"));
    expect(onSubmit).toHaveBeenCalledWith({
      accounts: true,
      settings: false,
      stations: [{ ...JAZZ, playlists: [0, 2, 3, 4, 5, 6, 7, 8, 9] }],
    });
  });

  it("cannot be submitted while nothing is chosen", async () => {
    const { user, onCancel } = open(ONLY_ROCK);
    await user.click(checkbox("Accounts and roles"));
    expect(button("Import")).toBeEnabled();
    await user.click(checkbox("Import Rock FM"));
    expect(button("Import")).toBeDisabled();
    await user.click(checkbox("Server settings"));
    expect(button("Import")).toBeEnabled();
    await user.click(button("Cancel"));
    expect(onCancel).toHaveBeenCalledOnce();
  });

  it("cannot be submitted twice", () => {
    open(ONLY_ROCK, true);
    expect(button("Import")).toBeDisabled();
  });

  it.each([
    [1, 1, "Wybrano: 1 stacja, 1 utwór, 0 B"],
    [2, 3, "Wybrano: 2 stacje, 3 utwory, 0 B"],
    [5, 12, "Wybrano: 5 stacji, 12 utworów, 0 B"],
    [1, 22, "Wybrano: 1 stacja, 22 utwory, 0 B"],
  ])("sums up %i stations and %i songs in Polish", async (count, songs, summary) => {
    await i18n.changeLanguage("pl");
    const stations = Array.from({ length: count }, (_, id) => {
      const files = id === 0 ? songs : 0;
      return fakeSmallStation({ id, media: { songs: files, files, bytes: 0, folders: [] } });
    });
    open(fakeContents({ stations }));
    expect(screen.getByText(summary)).toBeInTheDocument();
  });
});
