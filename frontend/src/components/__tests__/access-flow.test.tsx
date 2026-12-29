import { HttpResponse, http } from "msw";
import { act } from "react";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import App from "@/App";
import i18n from "@/i18n";
import { localTokenStorage } from "@/lib/token-storage";
import { fakeCurrentUser } from "@/mocks/accounts";
import { server } from "@/mocks/server";
import { rtlRender, screen, setupAuth, userEvent, waitFor, within } from "@/test/test-utils";
import type { Permissions } from "@/types/accounts";

function permissions(granted: Partial<Permissions>): Permissions {
  return { all: false, global: [], every_station: [], stations: {}, every_playlist: [], playlists: {}, ...granted };
}

function openApp(path: string) {
  window.history.pushState({}, "", path);
  rtlRender(<App />);
}

async function navigation() {
  const logo = await screen.findByRole("img", { name: "Surcast" }, { timeout: 5000 });
  const drawer = logo.closest<HTMLElement>(".MuiDrawer-paper")!;
  return within(drawer)
    .getAllByRole("button")
    .map((button) => button.textContent);
}

beforeEach(async () => {
  await i18n.changeLanguage("en");
  server.use(http.get("/api/stations", () => HttpResponse.json([])));
});

// The app keeps one query client; signing out while it is still mounted empties it for the next test.
afterEach(() => act(() => localTokenStorage.clear()));

describe("Navigation", () => {
  it("shows everything to administrators", async () => {
    setupAuth();
    openApp("/");
    expect(await navigation()).toEqual([
      "Dashboard",
      "Stations",
      "Music",
      "Files",
      "Playlists",
      "Users",
      "Icecast",
      "System",
      "TTS",
      "HTTPS",
      "Webhooks",
      "Backups",
      "Stereo Tool",
      "Logs",
    ]);
  });

  it("shows only the pages the roles open", async () => {
    setupAuth({ role: "user", permissions: permissions({ stations: { s1: ["station.queue"] } }) });
    openApp("/");
    expect(await navigation()).toEqual(["Dashboard", "Stations"]);
  });

  it.each([
    ["one playlist", { playlists: { p1: ["playlist.view"] } }],
    ["creating playlists", { global: ["playlists.create"] }],
  ] satisfies [string, Partial<Permissions>][])("opens the playlists for %s", async (_, granted) => {
    setupAuth({ role: "user", permissions: permissions(granted) });
    openApp("/");
    expect(await navigation()).toEqual(["Dashboard", "Playlists"]);
  });

  it("opens the server settings without making the account an administrator", async () => {
    setupAuth({ role: "user", permissions: permissions({ global: ["library.view", "system.settings"] }) });
    openApp("/");
    expect(await navigation()).toEqual(["Dashboard", "Music", "Files", "Icecast", "System", "HTTPS", "Webhooks"]);
  });

  it("offers demo accounts what they can use", async () => {
    setupAuth({ role: "demo" });
    openApp("/account");
    expect(await navigation()).toEqual(["Dashboard", "Stations", "Music", "Files", "Playlists", "Icecast"]);
    expect(screen.getByRole("heading", { name: "No access" })).toBeVisible();
  });
});

describe("Forbidden addresses", () => {
  it("explains the refusal, loads nothing and leads back", async () => {
    setupAuth({ role: "user", permissions: permissions({}) });
    let requests = 0;
    server.use(
      http.get("/api/users", () => {
        requests++;
        return HttpResponse.json([]);
      }),
    );
    openApp("/users");
    expect(await screen.findByRole("heading", { name: "No access" }, { timeout: 5000 })).toBeVisible();
    expect(window.location.pathname).toBe("/users");
    expect(requests).toBe(0);
    await userEvent.setup().click(screen.getByRole("link", { name: "Go to the dashboard" }));
    expect(await screen.findByRole("heading", { name: "Hi, admin!" })).toBeVisible();
  });

  it.each(["/songs", "/playlists/some-list", "/admin/icecast", "/admin/tts", "/stations/some-station"])(
    "refuses %s without the permission",
    async (path) => {
      setupAuth({ role: "user", permissions: permissions({}) });
      openApp(path);
      expect(await screen.findByRole("heading", { name: "No access" }, { timeout: 5000 })).toBeVisible();
    },
  );

  it("keeps the import from AzuraCast to administrators", async () => {
    setupAuth({ role: "user", permissions: permissions({ global: ["system.settings"] }) });
    openApp("/admin/azuracast");
    expect(await screen.findByRole("heading", { name: "No access" }, { timeout: 5000 })).toBeVisible();
  });
});

describe("An account without a role", () => {
  it("is told what to do and gets in once a role is assigned", async () => {
    setupAuth({ role: "user", display_name: "Ania", permissions: permissions({}) });
    openApp("/");
    expect(await screen.findByRole("heading", { name: "Hi, Ania!" }, { timeout: 5000 })).toBeVisible();
    server.use(
      http.get("/api/auth/me", () =>
        HttpResponse.json(fakeCurrentUser({ role: "user", permissions: permissions({ global: ["library.view"] }) })),
      ),
    );
    await userEvent.setup().click(screen.getByRole("button", { name: "Check again" }));
    await waitFor(() => expect(screen.queryByRole("heading", { name: "Hi, Ania!" })).not.toBeInTheDocument());
    expect(await navigation()).toContain("Music");
  });
});
