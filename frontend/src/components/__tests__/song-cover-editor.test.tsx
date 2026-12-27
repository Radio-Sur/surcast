import { HttpResponse, http } from "msw";
import { beforeEach, describe, expect, it, vi } from "vitest";
import i18n from "@/i18n";
import { fakeSong } from "@/mocks/data";
import { server } from "@/mocks/server";
import { SongsPage } from "@/pages/songs";
import { render, screen, setupAuth, userEvent, waitFor, within } from "@/test/test-utils";
import type { Song } from "@/types";

const cover = (name = "cover.png") => new File(["picture"], name, { type: "image/png" });

let songs: Song[];

beforeEach(async () => {
  await i18n.changeLanguage("en");
  setupAuth();
  songs = [
    fakeSong({ id: "a", title: "Alpha", artist: "First", file_path: "shared.mp3", has_cover: true }),
    fakeSong({ id: "b", title: "Beta", artist: "Second", file_path: "shared.mp3", has_cover: true }),
    fakeSong({ id: "c", title: "Gamma", artist: "Third", file_path: "other.mp3", has_cover: true }),
    fakeSong({ id: "d", title: "Delta", artist: "Fourth", file_path: "plain.mp3", has_cover: false }),
  ];
  server.use(
    http.get("/api/songs", () => HttpResponse.json(songs)),
    http.post("/api/songs/scan", () => HttpResponse.json({ throttled: true })),
    http.get("/api/stations", () => HttpResponse.json([])),
    http.get("/api/files/folders", () => HttpResponse.json([])),
  );
});

function answerCover(method: "put" | "delete", id: string, requests: string[]) {
  server.use(
    http[method](`/api/songs/${id}/cover`, ({ request }) => {
      requests.push(request.headers.get("content-type") ?? "");
      songs = songs.map((song) => (song.id === id ? { ...song, has_cover: method === "put" } : song));
      return HttpResponse.json(songs.find((song) => song.id === id));
    }),
  );
}

const row = async (title: string) => (await screen.findByText(title)).closest("tr") as HTMLElement;
const address = (element: HTMLElement) => element.querySelector("img")?.getAttribute("src");

async function edit(title: string) {
  const user = userEvent.setup();
  render(<SongsPage />, { route: "/songs" });
  await user.click(within(await row(title)).getByRole("button", { name: "Edit" }));
  return { user, dialog: await screen.findByRole("dialog") };
}

const fileInput = (dialog: HTMLElement) => dialog.querySelector('input[type="file"]') as HTMLInputElement;

describe("changing a cover", () => {
  it("shows the new picture at once, also for songs with the same file", async () => {
    const requests: string[] = [];
    answerCover("put", "a", requests);
    const { user, dialog } = await edit("Alpha");
    const before = { a: address(dialog), b: address(await row("Beta")), c: address(await row("Gamma")) };

    await user.upload(fileInput(dialog), cover());

    expect(await screen.findByText("Cover saved.")).toBeInTheDocument();
    expect(requests).toHaveLength(1);
    expect(requests[0]).toContain("multipart/form-data");
    await waitFor(() => expect(address(dialog)).not.toBe(before.a));
    expect(address(dialog)).toContain("/api/songs/a/cover?");
    expect(address(await row("Alpha"))).toBe(address(dialog));
    expect(address(await row("Beta"))).not.toBe(before.b);
    expect(address(await row("Gamma"))).toBe(before.c);
  });

  it("adds the first cover without closing the dialog", async () => {
    answerCover("put", "d", []);
    const { user, dialog } = await edit("Delta");
    expect(address(dialog)).toBeUndefined();
    expect(within(dialog).queryByRole("button", { name: "Remove cover" })).not.toBeInTheDocument();
    expect(within(dialog).getByRole("button", { name: "Add cover" })).toBeInTheDocument();

    await user.upload(fileInput(dialog), cover());

    expect(await within(dialog).findByRole("button", { name: "Change cover" })).toBeInTheDocument();
    expect(address(dialog)).toContain("/api/songs/d/cover?");
  });

  it("removes a cover", async () => {
    const requests: string[] = [];
    answerCover("delete", "c", requests);
    const { user, dialog } = await edit("Gamma");
    await user.click(within(dialog).getByRole("button", { name: "Remove cover" }));
    expect(await screen.findByText("Cover removed.")).toBeInTheDocument();
    expect(await within(dialog).findByRole("button", { name: "Add cover" })).toBeInTheDocument();
    expect(address(dialog)).toBeUndefined();
    expect(requests).toHaveLength(1);
  });

  it("does not send a picture that is too large", async () => {
    const requests: string[] = [];
    answerCover("put", "a", requests);
    const { user, dialog } = await edit("Alpha");
    const file = cover();
    Object.defineProperty(file, "size", { value: 10 * 1024 * 1024 + 1 });
    await user.upload(fileInput(dialog), file);
    expect(await screen.findByText("The image is larger than 10 MB.")).toBeInTheDocument();
    expect(requests).toHaveLength(0);
  });

  it("says why the file was not changed", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    server.use(
      http.put("/api/songs/a/cover", () =>
        HttpResponse.json({ error: "x", code: "SONG_FILE_READ_ONLY", category: "conflict" }, { status: 409 }),
      ),
    );
    const { user, dialog } = await edit("Alpha");
    const before = address(dialog);
    await user.upload(fileInput(dialog), cover());
    expect(await screen.findByText(/The server may not change files in this folder/)).toBeInTheDocument();
    expect(address(dialog)).toBe(before);
  });
});

describe("saving a song", () => {
  function recordRequests() {
    const requests: string[] = [];
    server.use(
      http.put("/api/songs/a", async ({ request }) => {
        requests.push("library");
        const changes = (await request.json()) as Partial<Song>;
        songs = songs.map((song) => (song.id === "a" ? { ...song, ...changes } : song));
        return HttpResponse.json(songs[0]);
      }),
      http.post("/api/songs/a/tags", () => {
        requests.push("file");
        return HttpResponse.json(songs[0]);
      }),
    );
    return requests;
  }

  it("changes only the library by default", async () => {
    const requests = recordRequests();
    const { user, dialog } = await edit("Alpha");
    await user.type(within(dialog).getByLabelText("Title"), " 2");
    await user.click(within(dialog).getByRole("button", { name: "Save" }));
    expect(await screen.findByText("Alpha 2")).toBeInTheDocument();
    expect(requests).toEqual(["library"]);
  });

  it("writes the tags after the library when asked to", async () => {
    const requests = recordRequests();
    const { user, dialog } = await edit("Alpha");
    await user.click(within(dialog).getByRole("checkbox", { name: "Also write to the file" }));
    await user.click(within(dialog).getByRole("button", { name: "Save" }));
    expect(await screen.findByText("Saved in the library and in the audio file.")).toBeInTheDocument();
    expect(requests).toEqual(["library", "file"]);
  });

  it("shows the changed library even when the file could not be written", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    const requests = recordRequests();
    server.use(
      http.post("/api/songs/a/tags", () =>
        HttpResponse.json({ error: "x", code: "SONG_TAGS_UNSUPPORTED", category: "validation" }, { status: 400 }),
      ),
    );
    const { user, dialog } = await edit("Alpha");
    await user.type(within(dialog).getByLabelText("Title"), " 2");
    await user.click(within(dialog).getByRole("checkbox", { name: "Also write to the file" }));
    await user.click(within(dialog).getByRole("button", { name: "Save" }));
    expect(await screen.findByText("Tags and covers cannot be written into this audio file.")).toBeInTheDocument();
    expect(await screen.findByText("Alpha 2")).toBeInTheDocument();
    expect(requests).toEqual(["library"]);
  });
});
