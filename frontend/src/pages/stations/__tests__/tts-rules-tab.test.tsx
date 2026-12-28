import { HttpResponse, http } from "msw";
import { beforeEach, describe, expect, it } from "vitest";
import { fakePlaylist, INSERTED } from "@/mocks/data";
import { server } from "@/mocks/server";
import { TtsRulesTab } from "@/pages/stations/tts-rules-tab";
import { render, screen, setupAuth, userEvent, waitFor, within } from "@/test/test-utils";
import type { TtsRule } from "@/types/tts";

const playlists = [fakePlaylist({ id: "p1", name: "Hits" })];

const rule: TtsRule = {
  id: "r1",
  station_id: "s1",
  template_id: "t1",
  name: "",
  enabled: true,
  trigger: "song",
  placement: "before",
  playlist_id: "p1",
  match_title: "",
  match_artist: "",
  match_album: "",
  every_n: 3,
  every_minutes: 60,
  days: [0, 1, 2, 3, 4],
  times: [],
  window_start: "06:00:00",
  window_end: "10:00:00",
  holiday_rule: "any",
  valid_from: null,
  valid_until: null,
  ...INSERTED,
  pregenerate: "none",
  pregenerate_songs: 5,
  created_at: "2026-01-01T00:00:00Z",
  updated_at: "2026-01-01T00:00:00Z",
};

let saved: unknown;

beforeEach(() => {
  setupAuth();
  saved = undefined;
  server.use(
    http.get("/api/stations/s1/tts/rules", () => HttpResponse.json([rule])),
    http.get("/api/stations/s1/tts/templates", () =>
      HttpResponse.json([{ id: "t1", name: "Announcement", kind: "handlebars" }]),
    ),
    http.post("/api/stations/s1/tts/rules", async ({ request }) => {
      saved = await request.json();
      return HttpResponse.json(rule, { status: 201 });
    }),
    http.put("/api/stations/s1/tts/rules/r1", async ({ request }) => {
      saved = await request.json();
      return HttpResponse.json(rule);
    }),
  );
});

async function choose(user: ReturnType<typeof userEvent.setup>, label: RegExp, option: string) {
  await user.click(await screen.findByRole("combobox", { name: label }));
  await user.click(await screen.findByRole("option", { name: option }));
}

describe("TtsRulesTab", () => {
  it("describes a rule in one sentence and switches it off without losing its settings", async () => {
    render(<TtsRulesTab stationId="s1" playlists={playlists} />);
    const user = userEvent.setup();
    expect(
      await screen.findByText("Before every 3rd song from the playlist Hits, on weekdays 6:00-10:00"),
    ).toBeInTheDocument();

    await user.click(await screen.findByRole("switch", { name: "Rule enabled: Announcement" }));
    const { id: _id, station_id: _station, created_at: _created, updated_at: _updated, ...settings } = rule;
    await waitFor(() => expect(saved).toEqual({ ...settings, enabled: false }));
  });

  it("sends only the fields of the chosen trigger", async () => {
    render(<TtsRulesTab stationId="s1" playlists={playlists} />);
    const user = userEvent.setup();
    await user.click(screen.getByRole("button", { name: "Add rule" }));
    await choose(user, /Template/, "Announcement");
    // Filled in for the song trigger, then abandoned.
    await choose(user, /Playlist/, "Hits");
    await user.type(screen.getByRole("textbox", { name: "Artist contains" }), "Queen");
    const everyN = screen.getByRole("spinbutton", { name: "Every n-th matching song" });
    await user.clear(everyN);
    await user.type(everyN, "4");

    await choose(user, /When/, "At set times");
    expect(screen.queryByRole("textbox", { name: "Artist contains" })).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Save" })).toBeDisabled();
    await user.click(screen.getByRole("button", { name: "Every hour" }));
    await user.click(screen.getByRole("button", { name: "Save" }));

    await waitFor(() =>
      expect(saved).toMatchObject({
        trigger: "schedule",
        playlist_id: null,
        match_artist: "",
        every_n: 1,
        window_start: null,
        window_end: null,
        pregenerate: "none",
      }),
    );
    const { times } = saved as TtsRule;
    expect(times).toHaveLength(24);
    expect(times[7]).toBe("07:00:00");
  });

  it("explains a pregeneration conflict, blocks saving and recovers when it is gone", async () => {
    server.use(
      http.post("/api/admin/tts/conflicts", async ({ request }) => {
        const { pregenerate } = (await request.json()) as TtsRule;
        return HttpResponse.json({ conflicts: pregenerate === "playlist" ? ["prev.title", "time"] : [] });
      }),
    );
    render(<TtsRulesTab stationId="s1" playlists={playlists} />);
    const user = userEvent.setup();
    await user.click(screen.getByRole("button", { name: "Add rule" }));
    await choose(user, /Template/, "Announcement");

    await user.click(screen.getByRole("combobox", { name: /Generate the audio/ }));
    expect(screen.queryByRole("option", { name: "The whole playlist before it starts" })).not.toBeInTheDocument();
    await user.keyboard("{Escape}");

    await choose(user, /Playlist/, "Hits");
    await choose(user, /Generate the audio/, "The whole playlist before it starts");
    const alert = await screen.findByRole("alert");
    expect(within(alert).getByText(/previous song can still change.*prev\.title/)).toBeInTheDocument();
    expect(within(alert).getByText(/exact time it airs.*time/)).toBeInTheDocument();
    expect(within(alert).getByText(/chart mode/)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Save" })).toBeDisabled();

    await choose(user, /Generate the audio/, "Several songs earlier");
    await waitFor(() => expect(screen.getByRole("button", { name: "Save" })).toBeEnabled());
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });

  it("explains why a rule that repeats every so many minutes cannot be generated in advance", async () => {
    server.use(http.post("/api/admin/tts/conflicts", () => HttpResponse.json({ conflicts: ["schedule"] })));
    render(<TtsRulesTab stationId="s1" playlists={playlists} />);
    const user = userEvent.setup();
    await user.click(screen.getByRole("button", { name: "Add rule" }));
    await choose(user, /Template/, "Announcement");
    await choose(user, /When/, "Every so many minutes");
    const minutes = screen.getByRole("spinbutton", { name: "How often, in minutes" });
    await user.clear(minutes);
    await user.type(minutes, "1441");
    expect(screen.getByRole("button", { name: "Save" })).toBeDisabled();
    await user.clear(minutes);
    await user.type(minutes, "20");
    await choose(user, /Generate the audio/, "Several songs earlier");
    expect(within(await screen.findByRole("alert")).getByText(/works every so many minutes/)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Save" })).toBeDisabled();

    await choose(user, /Generate the audio/, "Right before it airs");
    await user.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() =>
      expect(saved).toMatchObject({ trigger: "interval", every_minutes: 20, every_n: 1, playlist_id: null, times: [] }),
    );
  });

  it("lays TTS over a jingle and says so in the list", async () => {
    render(<TtsRulesTab stationId="s1" playlists={playlists} />);
    const user = userEvent.setup();
    await user.click(await screen.findByRole("button", { name: "Edit rule: Announcement" }));
    await user.click(screen.getByRole("button", { name: "Over the current audio" }));
    await choose(user, /Over what/, "The jingle or TTS next to the song");
    const offset = screen.getByRole("spinbutton", { name: "Seconds after the beginning" });
    await user.clear(offset);
    await user.type(offset, "0.5");
    server.use(http.get("/api/stations/s1/tts/rules", () => HttpResponse.json([saved])));
    await user.click(screen.getByRole("button", { name: "Save" }));
    expect(
      await screen.findByText(
        "Over the jingle or TTS before every 3rd song from the playlist Hits, on weekdays 6:00-10:00",
      ),
    ).toBeInTheDocument();
    expect(screen.getByText(/music 12 dB quieter$/)).toBeInTheDocument();
    expect(saved).toMatchObject({
      mode: "overlay",
      overlay_offset_ms: 500,
      duck_db: -12,
      overlay_target: "block",
      placement: "before",
      window_start: "06:00:00",
    });
  });

  it("shows that speech stays in recordings, and takes the mark back", async () => {
    const marked = { ...rule, keep_in_recordings: true };
    server.use(http.get("/api/stations/s1/tts/rules", () => HttpResponse.json([marked])));
    render(<TtsRulesTab stationId="s1" playlists={playlists} />);
    const user = userEvent.setup();
    expect(
      await screen.findByText(
        "Before every 3rd song from the playlist Hits, on weekdays 6:00-10:00, stays in recordings",
      ),
    ).toBeInTheDocument();
    await user.click(await screen.findByRole("button", { name: "Edit rule: Announcement" }));
    const keep = screen.getByRole("checkbox", { name: "Keep in recordings" });
    expect(keep).toBeChecked();
    await user.click(keep);
    await user.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(saved).toMatchObject({ keep_in_recordings: false, every_n: 3 }));
  });
});
