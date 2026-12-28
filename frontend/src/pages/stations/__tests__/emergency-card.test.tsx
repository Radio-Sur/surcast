import { HttpResponse, http } from "msw";
import { beforeEach, describe, expect, it } from "vitest";
import { fakePlaylist } from "@/mocks/data";
import { seedEmergency } from "@/mocks/handlers/emergency";
import { server } from "@/mocks/server";
import { EmergencyCard } from "@/pages/stations/emergency-card";
import { render, screen, setupAuth, userEvent, waitFor } from "@/test/test-utils";

const playlists = [fakePlaylist({ id: "p1", name: "Evergreens" }), fakePlaylist({ id: "p2", name: "Calm" })];
const toggle = () => screen.findByRole("switch", { name: "Play emergency audio instead of silence" });
const save = () => screen.getByRole("button", { name: "Save" });
const delay = () => screen.getByRole("spinbutton", { name: "Start after (seconds of silence)" });

let sent: unknown[];

beforeEach(() => {
  setupAuth();
  sent = [];
  server.use(
    http.put("/api/stations/s1/emergency", async ({ request }) => {
      sent.push(await request.clone().json());
    }),
  );
});

describe("EmergencyCard", () => {
  it("is off at first and needs a playlist and a sensible delay", async () => {
    render(<EmergencyCard stationId="s1" playlists={playlists} />);
    const user = userEvent.setup();
    expect(await toggle()).not.toBeChecked();
    expect(save()).toBeDisabled();

    await user.click(await toggle());
    expect(screen.getByText("Choose a playlist.")).toBeInTheDocument();
    expect(save()).toBeDisabled();
    await user.click(screen.getByRole("combobox", { name: /Playlist/ }));
    await user.click(await screen.findByRole("option", { name: "Calm" }));
    expect(save()).toBeEnabled();

    for (const wrong of ["2", "301", "4.5"]) {
      await user.clear(delay());
      await user.type(delay(), wrong);
      expect(screen.getByText("Enter a whole number from 3 to 300.")).toBeInTheDocument();
      expect(save()).toBeDisabled();
    }
    await user.clear(delay());
    await user.type(delay(), "20");
    await user.click(save());
    expect(await screen.findByText("Emergency audio settings saved")).toBeInTheDocument();
    expect(sent).toEqual([{ enabled: true, playlist_id: "p2", after_seconds: 20 }]);
    await waitFor(() => expect(save()).toBeDisabled());
  });

  it("can be turned off without seeing the playlist, which is kept", async () => {
    seedEmergency({ enabled: true, playlist_id: "hidden", after_seconds: 30 });
    render(<EmergencyCard stationId="s1" playlists={[]} />);
    const user = userEvent.setup();
    expect(await screen.findByText("The playlist chosen before")).toBeInTheDocument();
    await user.clear(delay());
    await user.click(await toggle());
    await user.click(save());
    await waitFor(() => expect(sent).toEqual([{ enabled: false, playlist_id: "hidden", after_seconds: 30 }]));
  });

  it("keeps the input when saving fails", async () => {
    seedEmergency({ playlist_id: "p1" });
    server.use(http.put("/api/stations/s1/emergency", () => HttpResponse.json({ code: "NOT_FOUND" }, { status: 404 })));
    render(<EmergencyCard stationId="s1" playlists={playlists} />);
    const user = userEvent.setup();
    await user.click(await toggle());
    await user.click(save());
    expect(await screen.findByRole("alert")).toBeInTheDocument();
    expect(await toggle()).toBeChecked();
    expect(save()).toBeEnabled();
  });
});
