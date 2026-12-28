import { configure, fireEvent } from "@testing-library/react";
import { HttpResponse, http } from "msw";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { server } from "@/mocks/server";
import { AdminSettingsPage } from "@/pages/admin/settings";
import { render, screen, setupAuth, userEvent, waitFor, within } from "@/test/test-utils";
import type { ArtistNames } from "@/types";

configure({ asyncUtilTimeout: 5000 });

let stored: string[];
let saved: unknown[];

beforeEach(() => {
  setupAuth();
  stored = ["Kamp!", "Foo, Bar"];
  saved = [];
  server.use(
    http.get("/api/admin/artist-names", () => HttpResponse.json({ names: stored })),
    http.put("/api/admin/artist-names", async ({ request }) => {
      const body = (await request.json()) as ArtistNames;
      saved.push(body);
      stored = body.names;
      return HttpResponse.json({ names: stored, changed_songs: 3 });
    }),
    http.get("/api/songs/artists/split", ({ request }) => {
      const credit = new URL(request.url).searchParams.get("credit") ?? "";
      return HttpResponse.json({ artists: stored.includes(credit) ? [credit] : credit.split(", ") });
    }),
  );
});

afterEach(() => vi.restoreAllMocks());

async function open() {
  render(<AdminSettingsPage />);
  const card = within(await screen.findByRole("region", { name: "Names that are never split" }));
  await card.findByRole("button", { name: "Rename Kamp!" });
  return { user: userEvent.setup(), card };
}

it("adds a name with commas whole, removes one and tells how many songs changed", async () => {
  const { user, card } = await open();
  const save = card.getByRole("button", { name: "Save names" });
  expect(save).toBeDisabled();
  await user.click(card.getByRole("button", { name: "Remove Kamp!" }));
  await user.type(card.getByLabelText("Add name"), "Blood, Sweat & Beers");
  // Still in the field, which must not lose it.
  await user.click(save);
  await waitFor(() => expect(saved).toEqual([{ names: ["Foo, Bar", "Blood, Sweat & Beers"] }]));
  expect(await screen.findByText("Names saved. The artists of 3 songs have changed.")).toBeInTheDocument();
  expect(card.getByRole("button", { name: "Rename Blood, Sweat & Beers" })).toBeInTheDocument();
  await waitFor(() => expect(save).toBeDisabled());
});

it("cannot be changed while it is saved, because the answer replaces the names", async () => {
  let answer!: () => void;
  const answered = new Promise<void>((resolve) => {
    answer = resolve;
  });
  server.use(
    http.put("/api/admin/artist-names", async () => {
      await answered;
      return HttpResponse.json({ names: ["Foo, Bar"], changed_songs: 0 });
    }),
  );
  const { user, card } = await open();
  await user.click(card.getByRole("button", { name: "Remove Kamp!" }));
  await user.click(card.getByRole("button", { name: "Save names" }));
  await waitFor(() => expect(card.getByLabelText("Add name")).toBeDisabled());
  expect(card.getByRole("button", { name: "Remove Foo, Bar" })).toBeDisabled();
  answer();
  await waitFor(() => expect(card.getByLabelText("Add name")).toBeEnabled());
  expect(card.getByRole("button", { name: "Remove Foo, Bar" })).toBeEnabled();
});

it("keeps the names when the server refuses them", async () => {
  vi.spyOn(console, "error").mockImplementation(() => {});
  server.use(
    http.put("/api/admin/artist-names", () =>
      HttpResponse.json({ error: "invalid", code: "ARTIST_NAMES_INVALID" }, { status: 400 }),
    ),
  );
  const { user, card } = await open();
  await user.type(card.getByLabelText("Add name"), "One Too Many{Enter}");
  await user.click(card.getByRole("button", { name: "Save names" }));
  expect(await screen.findByRole("alert")).toHaveTextContent("Check the names.");
  expect(card.getByRole("button", { name: "Rename One Too Many" })).toBeInTheDocument();
  expect(card.getByRole("button", { name: "Save names" })).toBeEnabled();
});

it("tries a text out, and again with the names that were saved", async () => {
  const { user, card } = await open();
  const recognised = async () =>
    within(await card.findByRole("list", { name: "Recognised artists" }))
      .getAllByRole("listitem")
      .map((item) => item.textContent);
  fireEvent.change(card.getByLabelText("Text with artists"), { target: { value: "Salt, Pepper" } });
  expect(await recognised()).toEqual(["Salt", "Pepper"]);

  await user.type(card.getByLabelText("Add name"), "Salt, Pepper{Enter}");
  expect(card.getByText(/Names that are not saved yet/)).toBeInTheDocument();
  await user.click(card.getByRole("button", { name: "Save names" }));
  await waitFor(async () => expect(await recognised()).toEqual(["Salt, Pepper"]));
});

it("is for administrators only", async () => {
  const asked = vi.fn();
  setupAuth({
    role: "user",
    permissions: {
      all: false,
      global: ["system.settings"],
      every_station: [],
      stations: {},
      every_playlist: [],
      playlists: {},
    },
  });
  server.use(
    http.get("/api/admin/artist-names", () => {
      asked();
      return new HttpResponse(null, { status: 403 });
    }),
  );
  render(<AdminSettingsPage />);
  expect(await screen.findByRole("group", { name: "Play history" })).toBeInTheDocument();
  expect(screen.queryByRole("region", { name: "Names that are never split" })).not.toBeInTheDocument();
  expect(asked).not.toHaveBeenCalled();
});
