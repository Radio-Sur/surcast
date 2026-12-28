import { fireEvent } from "@testing-library/react";
import { HttpResponse, http } from "msw";
import { beforeEach, describe, expect, it, vi } from "vitest";
import i18n from "@/i18n";
import { fakeRole, fakeUser } from "@/mocks/accounts";
import { fakePlaylist } from "@/mocks/data";
import { seedRoles } from "@/mocks/handlers/roles";
import { seedUsers } from "@/mocks/handlers/users";
import { server } from "@/mocks/server";
import { UsersPage } from "@/pages/users";
import { render, screen, setupAuth, userEvent, waitFor, within } from "@/test/test-utils";

const presenter = fakeRole({
  id: "presenter",
  name: "Presenter",
  permissions: ["library.view"],
  stations: [{ station_id: "rock", permissions: ["station.view", "station.queue"] }],
  user_count: 2,
});

function record(method: "post" | "put", path: string) {
  const sent = vi.fn();
  server.use(
    http[method](path, async ({ request }) => {
      sent(await request.clone().json());
    }),
  );
  return sent;
}

async function openRoles() {
  const user = userEvent.setup({ delay: null, pointerEventsCheck: 0 });
  render(<UsersPage />);
  await user.click(await screen.findByRole("tab", { name: "Roles" }));
  return user;
}

const section = (name: RegExp) => within(screen.getByLabelText(name));

beforeEach(() => {
  setupAuth();
  seedUsers(fakeUser());
  seedRoles(presenter);
  server.use(
    http.get("/api/stations", () =>
      HttpResponse.json([
        { id: "rock", name: "Rock FM" },
        { id: "jazz", name: "Jazz FM" },
      ]),
    ),
    http.get("/api/playlists", () =>
      HttpResponse.json([fakePlaylist({ id: "hits", name: "Hits" }), fakePlaylist({ id: "news", name: "New songs" })]),
    ),
  );
});

describe("Role editor", () => {
  it("saves a new role with permissions for the library, all stations and one station", async () => {
    const sent = record("post", "/api/roles");
    const user = await openRoles();
    await user.click(await screen.findByText("New role", undefined, { timeout: 5000 }));
    fireEvent.change(screen.getByLabelText(/^role name/i), { target: { value: " Night shift " } });
    fireEvent.click(section(/^Library and system/).getByLabelText("Create playlists"));
    fireEvent.click(section(/^All stations/).getByLabelText("Statistics"));
    fireEvent.change(await screen.findByLabelText("Add a station"), { target: { value: "jazz" } });
    fireEvent.click(section(/^Jazz FM/).getByLabelText("Start and stop the broadcast"));
    await user.click(screen.getByText("Save"));
    expect(await screen.findByLabelText("Edit role Night shift")).toBeInTheDocument();
    expect(sent).toHaveBeenCalledWith({
      name: "Night shift",
      description: "",
      permissions: ["library.view", "playlists.create"],
      all_stations_permissions: ["station.view", "station.reports"],
      stations: [{ station_id: "jazz", permissions: ["station.view", "station.broadcast"] }],
      all_playlists_permissions: [],
      playlists: [],
    });
  });

  it("locks what another permission includes until that one is taken away", async () => {
    const user = await openRoles();
    await user.click(await screen.findByText("New role", undefined, { timeout: 5000 }));
    const library = section(/^Library and system/);
    const browse = library.getByLabelText("Browse the library");
    expect(browse).not.toBeChecked();
    fireEvent.click(library.getByLabelText("Delete music"));
    expect(browse).toBeChecked();
    expect(browse).toBeDisabled();
    fireEvent.click(library.getByLabelText("Delete music"));
    expect(browse).not.toBeChecked();
    expect(browse).toBeEnabled();
  });

  it("shows what a station inherits without storing it for the station", async () => {
    const sent = record("put", "/api/roles/presenter");
    const user = await openRoles();
    await user.click(await screen.findByLabelText("Edit role Presenter", undefined, { timeout: 5000 }));
    fireEvent.click(section(/^All stations/).getByLabelText("Recordings"));
    await user.click(await screen.findByText("Rock FM"));
    const inherited = section(/^Rock FM/).getByLabelText("Recordings");
    expect(inherited).toBeChecked();
    expect(inherited).toBeDisabled();
    await user.click(screen.getByText("Save"));
    await waitFor(() =>
      expect(sent).toHaveBeenCalledWith({
        name: "Presenter",
        description: "",
        permissions: ["library.view"],
        all_stations_permissions: ["station.view", "station.recordings"],
        stations: [{ station_id: "rock", permissions: ["station.view", "station.queue"] }],
        all_playlists_permissions: [],
        playlists: [],
      }),
    );
  });

  it("gives permissions on all playlists and more on a chosen one", async () => {
    const sent = record("post", "/api/roles");
    const user = await openRoles();
    await user.click(await screen.findByText("New role", undefined, { timeout: 5000 }));
    fireEvent.change(screen.getByLabelText(/^role name/i), { target: { value: "Hits editor" } });
    fireEvent.click(section(/^All playlists/).getByLabelText("View the playlist"));
    fireEvent.change(await screen.findByLabelText("Add a playlist"), { target: { value: "hits" } });
    const hits = section(/^Hits/);
    expect(hits.getByLabelText("View the playlist")).toBeDisabled();
    fireEvent.click(hits.getByLabelText("Change the songs"));
    await user.click(screen.getByText("Save"));
    expect(await screen.findByLabelText("Edit role Hits editor")).toBeInTheDocument();
    expect(sent).toHaveBeenCalledWith(
      expect.objectContaining({
        stations: [],
        all_playlists_permissions: ["playlist.view"],
        playlists: [{ playlist_id: "hits", permissions: ["playlist.view", "playlist.songs"] }],
      }),
    );
    expect(screen.getByText("1 playlist")).toBeInTheDocument();
  });

  it("keeps the playlists of a role that is changed otherwise", async () => {
    const playlists = [{ playlist_id: "news", permissions: ["playlist.view", "playlist.edit"] as const }];
    seedRoles({
      ...presenter,
      playlists: playlists.map((grant) => ({ ...grant, permissions: [...grant.permissions] })),
    });
    const sent = record("put", "/api/roles/presenter");
    const user = await openRoles();
    await user.click(await screen.findByLabelText("Edit role Presenter", undefined, { timeout: 5000 }));
    expect(await screen.findByText("New songs")).toBeInTheDocument();
    await user.click(screen.getByText("Save"));
    await waitFor(() => expect(sent).toHaveBeenCalledWith(expect.objectContaining({ playlists })));
  });

  it("leaves out removed stations and stations without permissions", async () => {
    const sent = record("put", "/api/roles/presenter");
    const user = await openRoles();
    await user.click(await screen.findByLabelText("Edit role Presenter", undefined, { timeout: 5000 }));
    fireEvent.change(await screen.findByLabelText("Add a station"), { target: { value: "jazz" } });
    fireEvent.click(section(/^Jazz FM/).getByLabelText("View the station"));
    await user.click(screen.getByText("Rock FM"));
    fireEvent.click(section(/^Rock FM/).getByText("Remove station from the role"));
    await user.click(screen.getByText("Save"));
    await waitFor(() => expect(sent).toHaveBeenCalledWith(expect.objectContaining({ stations: [] })));
  });

  it("says why there is no playlist to choose", async () => {
    server.use(http.get("/api/playlists", () => HttpResponse.json([])));
    const user = await openRoles();
    await user.click(await screen.findByText("New role", undefined, { timeout: 5000 }));
    expect(await screen.findByText(/^There are no playlists yet/)).toBeInTheDocument();
    expect(screen.queryByLabelText("Add a playlist")).not.toBeInTheDocument();
    expect(await screen.findByLabelText("Add a station")).toBeInTheDocument();
    expect(screen.queryByText(/^There are no stations yet/)).not.toBeInTheDocument();
  });

  it("explains a taken name and keeps the form", async () => {
    const user = await openRoles();
    await user.click(await screen.findByText("New role", undefined, { timeout: 5000 }));
    fireEvent.change(screen.getByLabelText(/^role name/i), { target: { value: "Presenter" } });
    await user.click(screen.getByText("Save"));
    expect(await screen.findByText("A role with this name already exists.")).toBeInTheDocument();
    expect(screen.getByLabelText(/^role name/i)).toHaveValue("Presenter");
  });
});

describe("Deleting a role", () => {
  it("names how many accounts lose it and deletes it after confirmation", async () => {
    const user = await openRoles();
    await user.click(await screen.findByLabelText("Delete role Presenter", undefined, { timeout: 5000 }));
    expect(await screen.findByText(/^2 accounts will lose this role/)).toBeVisible();
    await user.click(screen.getByText("Delete"));
    expect(await screen.findByText(/There are no roles yet/)).toBeInTheDocument();
  });

  it.each([
    [1, "1 konto straci tę rolę i dostęp, który ona daje."],
    [3, "3 konta stracą tę rolę i dostęp, który ona daje."],
    [5, "5 kont straci tę rolę i dostęp, który ona daje."],
    [22, "22 konta stracą tę rolę i dostęp, który ona daje."],
  ])("counts %i in Polish", (count, text) => {
    expect(i18n.t("users:role_delete_message", { count, lng: "pl" })).toBe(text);
  });
});
