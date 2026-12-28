import { configure, fireEvent } from "@testing-library/react";
import { delay, HttpResponse, http } from "msw";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { fakeSong, fakeSongDetails } from "@/mocks/data";
import { server } from "@/mocks/server";
import { SongsPage } from "@/pages/songs";
import { render, screen, setupAuth, userEvent, waitFor, within } from "@/test/test-utils";
import type { Song } from "@/types";

configure({ asyncUtilTimeout: 5000 });

/** Bodies of the requests that changed a song. */
let saved: unknown[];

beforeEach(() => {
  setupAuth();
  saved = [];
  server.use(
    http.get("/api/stations", () => HttpResponse.json([])),
    http.get("/api/files/folders", () => HttpResponse.json([])),
    http.put("/api/songs/:id", async ({ request }) => {
      saved.push(await request.json());
      return HttpResponse.json(fakeSong());
    }),
  );
});

const FIELDS = {
  title: "Turn Me On",
  artist: "Oliver Heldens / Hi-Lo",
  album: "",
  valid_from: null,
  valid_until: null,
};

function duet(overrides?: Partial<Song>): Song {
  return fakeSong({ ...FIELDS, id: "1", artists: ["Oliver Heldens", "Hi-Lo"], ...overrides });
}

function showSongs(...songs: Song[]) {
  server.use(http.get("/api/songs", () => HttpResponse.json(songs)));
  render(<SongsPage />, { route: "/songs" });
  return userEvent.setup();
}

async function edit(song: Song) {
  const user = showSongs(song);
  await user.click(await screen.findByRole("button", { name: "Edit" }));
  const dialog = within(await screen.findByRole("dialog"));
  return {
    user,
    dialog,
    typeCredit: (value: string) => fireEvent.change(dialog.getByLabelText("Artist"), { target: { value } }),
    save: () => user.click(dialog.getByRole("button", { name: "Save" })),
    names: () => dialog.queryAllByRole("button", { name: /^Rename / }).map((button) => button.textContent),
  };
}

describe("the artists of a song in the edit dialog", () => {
  it("shows what becomes of the typed text, and only the last answer counts", async () => {
    let answerFirst!: () => void;
    const first = new Promise<void>((resolve) => {
      answerFirst = resolve;
    });
    const asked: string[] = [];
    const answered: string[] = [];
    server.use(
      http.get("/api/songs/artists/split", async ({ request }) => {
        const credit = new URL(request.url).searchParams.get("credit") ?? "";
        asked.push(credit);
        if (credit === "A & B") await first;
        answered.push(credit);
        return HttpResponse.json({ artists: credit.split(" & ") });
      }),
    );
    const { typeCredit, names, save } = await edit(duet());
    expect(names()).toEqual(["Oliver Heldens", "Hi-Lo"]);

    typeCredit("A &");
    typeCredit("A & B");
    await waitFor(() => expect(asked).toEqual(["A & B"]));
    typeCredit("A & B & C");
    await waitFor(() => expect(names()).toEqual(["A", "B", "C"]));
    answerFirst();
    await waitFor(() => expect(answered).toEqual(["A & B & C", "A & B"]));
    expect(names()).toEqual(["A", "B", "C"]);

    await save();
    await waitFor(() => expect(saved).toEqual([{ ...FIELDS, artist: "A & B & C" }]));
  });

  it("corrects the list by keyboard and sends it in the new order", async () => {
    const { user, dialog, names, save } = await edit(duet());
    expect(dialog.getByRole("button", { name: "Move Oliver Heldens forward" })).toBeDisabled();
    dialog.getByRole("button", { name: "Move Hi-Lo forward" }).focus();
    await user.keyboard("{Enter}");
    expect(names()).toEqual(["Hi-Lo", "Oliver Heldens"]);
    expect(dialog.getByRole("status")).toHaveTextContent("Hi-Lo is now 1 of 2");
    // The pressed button is disabled now, so the way back has the focus.
    expect(dialog.getByRole("button", { name: "Move Hi-Lo back" })).toHaveFocus();
    expect(dialog.getByText("Corrected by hand.")).toBeInTheDocument();

    // A comma belongs to the name.
    await user.type(dialog.getByLabelText("Add artist"), "Earth, Wind & Fire{Enter}");
    expect(names()).toEqual(["Hi-Lo", "Oliver Heldens", "Earth, Wind & Fire"]);

    await user.click(dialog.getByRole("button", { name: "Rename Oliver Heldens" }));
    const field = dialog.getByRole("textbox", { name: "New name for Oliver Heldens" });
    await user.clear(field);
    await user.type(field, "Oliver H.{Enter}");
    expect(dialog.getByRole("button", { name: "Rename Oliver H." })).toHaveFocus();

    await save();
    await waitFor(() => expect(saved).toEqual([{ ...FIELDS, artists: ["Hi-Lo", "Oliver H.", "Earth, Wind & Fire"] }]));
  });

  it("removes an artist and keeps the corrected list while the text changes", async () => {
    const { user, dialog, typeCredit, names, save } = await edit(duet());
    await user.click(dialog.getByRole("button", { name: "Remove Hi-Lo" }));
    expect(dialog.getByRole("status")).toHaveTextContent("Hi-Lo removed");
    expect(dialog.getByRole("button", { name: "Remove Oliver Heldens" })).toHaveFocus();
    typeCredit("Oliver Heldens / HI-LO");
    expect(names()).toEqual(["Oliver Heldens"]);
    await save();
    await waitFor(() =>
      expect(saved).toEqual([{ ...FIELDS, artist: "Oliver Heldens / HI-LO", artists: ["Oliver Heldens"] }]),
    );
  });

  it("ends only the renaming with Escape", async () => {
    const { user, dialog, names } = await edit(duet());
    await user.click(dialog.getByRole("button", { name: "Rename Hi-Lo" }));
    await user.keyboard("x{Escape}");
    expect(names()).toEqual(["Oliver Heldens", "Hi-Lo"]);
    expect(dialog.getByRole("button", { name: "Rename Hi-Lo" })).toHaveFocus();
    expect(dialog.getByText(/^Recognised automatically/)).toBeInTheDocument();
  });

  it("saves a name that was typed but not added", async () => {
    const { user, dialog, save } = await edit(duet());
    await user.type(dialog.getByLabelText("Add artist"), "Guest");
    await save();
    await waitFor(() => expect(saved).toEqual([{ ...FIELDS, artists: ["Oliver Heldens", "Hi-Lo", "Guest"] }]));
  });

  it("goes back from a list made by hand to the automatic one", async () => {
    const { user, dialog, names, save } = await edit(duet({ artists: ["Somebody"], artists_source: "manual" }));
    expect(names()).toEqual(["Somebody"]);
    await user.click(dialog.getByRole("button", { name: "Back to automatic" }));
    await waitFor(() => expect(names()).toEqual(["Oliver Heldens", "Hi-Lo"]));
    expect(dialog.getByText(/Saving replaces the corrected list with this one/)).toBeInTheDocument();
    await save();
    await waitFor(() => expect(saved).toEqual([{ ...FIELDS, artists: [] }]));
  });

  it("splits the text again when every artist from the tags of the file is removed", async () => {
    const { user, dialog, save } = await edit(duet({ artists: ["Somebody"], artists_source: "tags" }));
    await user.click(dialog.getByRole("button", { name: "Remove Somebody" }));
    expect(dialog.getByText(/^Without any artist here/)).toBeInTheDocument();
    await save();
    await waitFor(() => expect(saved).toEqual([{ ...FIELDS, artists: [] }]));
  });

  it("says nothing about the list when a correction is taken back before saving", async () => {
    const { user, dialog, names, save } = await edit(duet());
    await user.click(dialog.getByRole("button", { name: "Remove Hi-Lo" }));
    await user.click(dialog.getByRole("button", { name: "Back to automatic" }));
    expect(names()).toEqual(["Oliver Heldens", "Hi-Lo"]);
    await save();
    await waitFor(() => expect(saved).toEqual([FIELDS]));
  });

  it("offers to keep a list made by hand when the text changes", async () => {
    const { user, dialog, typeCredit, names, save } = await edit(
      duet({ artists: ["Somebody"], artists_source: "manual" }),
    );
    typeCredit("One / Two");
    await waitFor(() => expect(names()).toEqual(["One", "Two"]));
    await user.click(dialog.getByRole("button", { name: "Keep the corrected list" }));
    expect(names()).toEqual(["Somebody"]);
    await save();
    await waitFor(() => expect(saved).toEqual([{ ...FIELDS, artist: "One / Two", artists: ["Somebody"] }]));
  });

  it("can be saved although the preview fails", async () => {
    server.use(http.get("/api/songs/artists/split", () => new HttpResponse(null, { status: 500 })));
    const { dialog, typeCredit, save } = await edit(duet());
    typeCredit("One / Two");
    expect(await dialog.findByText(/^Could not check which artists/)).toBeInTheDocument();
    await save();
    await waitFor(() => expect(saved).toEqual([{ ...FIELDS, artist: "One / Two" }]));
  });

  it("can be saved while the preview is on its way", async () => {
    const asked = vi.fn();
    server.use(
      http.get("/api/songs/artists/split", async () => {
        asked();
        await delay("infinite");
      }),
    );
    const { typeCredit, save } = await edit(duet());
    typeCredit("One / Two");
    await waitFor(() => expect(asked).toHaveBeenCalled());
    await save();
    await waitFor(() => expect(saved).toEqual([{ ...FIELDS, artist: "One / Two" }]));
  });

  it("does not mix a new name with the artists of the text before", async () => {
    server.use(
      http.get("/api/songs/artists/split", async () => {
        await delay("infinite");
      }),
    );
    const { user, dialog, typeCredit, save } = await edit(duet());
    await user.type(dialog.getByLabelText("Add artist"), "Guest");
    typeCredit("One / Two");
    expect(dialog.getByText(/It is left out if you save now/)).toBeInTheDocument();
    expect(dialog.getByLabelText("Add artist")).toBeDisabled();
    for (const name of ["Add", "Rename Hi-Lo", "Move Hi-Lo forward", "Remove Hi-Lo"]) {
      expect(dialog.getByRole("button", { name })).toBeDisabled();
    }
    await save();
    await waitFor(() => expect(saved).toEqual([{ ...FIELDS, artist: "One / Two" }]));
  });

  it("says that the list is saved as shown when a name is added after a failed preview", async () => {
    server.use(http.get("/api/songs/artists/split", () => new HttpResponse(null, { status: 500 })));
    const { user, dialog, typeCredit, names, save } = await edit(duet());
    typeCredit("One / Two");
    await dialog.findByText(/they are recognised when you save/);
    expect(names()).toEqual(["One / Two"]);
    await user.type(dialog.getByLabelText("Add artist"), "Guest");
    expect(dialog.queryByText(/they are recognised when you save/)).not.toBeInTheDocument();
    expect(dialog.getByText(/the list is saved as shown here/)).toBeInTheDocument();
    await save();
    await waitFor(() => expect(saved).toEqual([{ ...FIELDS, artist: "One / Two", artists: ["One / Two", "Guest"] }]));
  });

  it("opens a song without artists", async () => {
    const { names, save } = await edit(duet({ artist: "", artists: [] }));
    expect(names()).toEqual([]);
    await save();
    await waitFor(() => expect(saved).toEqual([{ ...FIELDS, artist: "" }]));
  });
});

describe("artists in the library", () => {
  const songs = [
    duet(),
    fakeSong({ id: "2", title: "Renegade", artist: "HI-LO" }),
    fakeSong({ id: "3", title: "September", artist: "Earth, Wind & Fire" }),
  ];

  it("filters by an artist, whatever was searched for, until the filter is removed", async () => {
    const user = showSongs(...songs);
    await screen.findByText("Turn Me On");
    await user.type(screen.getByPlaceholderText(/search/i), "turn");
    expect(screen.queryByText("Renegade")).not.toBeInTheDocument();

    await user.click(screen.getByRole("link", { name: "Songs by Hi-Lo" }));
    expect(await screen.findByText("Renegade")).toBeInTheDocument();
    expect(screen.getByText("Turn Me On")).toBeInTheDocument();
    expect(screen.queryByText("September")).not.toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Artist: Hi-Lo. Remove this filter" }));
    expect(await screen.findByText("September")).toBeInTheDocument();
  });

  it("does not take a name with commas apart", async () => {
    const user = showSongs(...songs);
    await user.click(await screen.findByRole("link", { name: "Songs by Earth, Wind & Fire" }));
    await waitFor(() => expect(screen.queryByText("Renegade")).not.toBeInTheDocument());
    expect(screen.getByText("September")).toBeInTheDocument();
  });

  it("shortens a long list and shows the rest on request", async () => {
    const user = showSongs(fakeSong({ artist: "A, B, C, D & E", artists: ["A", "B", "C", "D", "E"] }));
    const more = await screen.findByRole("button", { name: "Show more artists: D, E" });
    expect(more).toHaveTextContent("+2");
    expect(screen.queryByRole("link", { name: "Songs by D" })).not.toBeInTheDocument();
    await user.click(more);
    expect(screen.getByRole("link", { name: "Songs by E" })).toBeInTheDocument();
  });

  it("shows a song without artists", async () => {
    showSongs(fakeSong({ title: "Nobody", artist: "", album: "Album" }));
    const row = (await screen.findByText("Nobody")).closest("tr") as HTMLElement;
    expect(within(row).getByText("—")).toBeInTheDocument();
    expect(within(row).queryByRole("link")).not.toBeInTheDocument();
  });

  it("leads from the details of a song to the other songs of an artist", async () => {
    server.use(http.get("/api/songs/1/details", () => HttpResponse.json(fakeSongDetails(songs[0]))));
    const user = showSongs(...songs);
    const row = (await screen.findByText("Turn Me On")).closest("tr") as HTMLElement;
    await user.click(within(row).getByRole("button", { name: "Details" }));
    const dialog = within(await screen.findByRole("dialog"));
    await user.click(await dialog.findByRole("link", { name: "Songs by Hi-Lo" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
    expect(screen.getByText("Renegade")).toBeInTheDocument();
    expect(screen.queryByText("September")).not.toBeInTheDocument();
  });
});
