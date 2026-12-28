import { HttpResponse, http } from "msw";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { ScheduleEventDialog } from "@/components/schedule/schedule-event-dialog";
import { fakeClock, fakePlaylist, fakeScheduleEvent } from "@/mocks/data";
import { seedAutoFill, seedClocks } from "@/mocks/handlers/auto-dj";
import { server } from "@/mocks/server";
import { render, screen, setupAuth, userEvent, waitFor } from "@/test/test-utils";
import type { CreateScheduleEventRequest, Playlist, ScheduleEvent } from "@/types";

beforeEach(() => {
  server.resetHandlers();
  setupAuth();
});

const mockPlaylists: Playlist[] = [
  {
    id: "p1",
    name: "Morning Mix",
    slug: "morning-mix",
    mode: "standard" as const,
    description: "",
    song_count: 5,
    total_duration_seconds: 1800,
    record: false,
    record_clean: false,
    record_format: "mp3",
    record_bitrate_kbps: 192,
    tracklist: false,
    created_by: "1",
    created_at: "2026-01-01T00:00:00Z",
    updated_at: "2026-01-01T00:00:00Z",
  },
];

const mockEvents: ScheduleEvent[] = [];

describe("ScheduleEventDialog", () => {
  it("renders when open", () => {
    render(
      <ScheduleEventDialog
        open={true}
        editingEvent={null}
        stationId="s1"
        playlists={mockPlaylists}
        events={mockEvents}
        onClose={vi.fn()}
        onDelete={vi.fn()}
      />,
    );
    expect(screen.getByRole("heading", { name: /new event/i })).toBeInTheDocument();
  });

  it("does not render when closed", () => {
    render(
      <ScheduleEventDialog
        open={false}
        editingEvent={null}
        stationId="s1"
        playlists={mockPlaylists}
        events={mockEvents}
        onClose={vi.fn()}
        onDelete={vi.fn()}
      />,
    );
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  });

  it("shows date and time fields", () => {
    render(
      <ScheduleEventDialog
        open={true}
        editingEvent={null}
        stationId="s1"
        playlists={mockPlaylists}
        events={mockEvents}
        onClose={vi.fn()}
        onDelete={vi.fn()}
      />,
    );
    expect(screen.getByLabelText("Date")).toBeInTheDocument();
    expect(screen.getByLabelText("Start")).toBeInTheDocument();
    expect(screen.getByLabelText("End")).toBeInTheDocument();
  });

  it("shows create button", () => {
    render(
      <ScheduleEventDialog
        open={true}
        editingEvent={null}
        stationId="s1"
        playlists={mockPlaylists}
        events={mockEvents}
        onClose={vi.fn()}
        onDelete={vi.fn()}
      />,
    );
    expect(screen.getByRole("button", { name: /create/i })).toBeInTheDocument();
  });

  it("shows edit title when editing an event", () => {
    const editEvent = fakeScheduleEvent({ playlist_id: "p1", playlist_name: "Morning Mix" });
    render(
      <ScheduleEventDialog
        open={true}
        editingEvent={editEvent}
        stationId="s1"
        playlists={mockPlaylists}
        events={[editEvent]}
        onClose={vi.fn()}
        onDelete={vi.fn()}
      />,
    );
    expect(screen.getByRole("heading", { name: /edit event/i })).toBeInTheDocument();
  });
});

describe("saving an event", () => {
  const chart = fakePlaylist({ id: "p2", name: "Top 10", mode: "chart", song_count: 10, total_duration_seconds: 2400 });
  let saved: CreateScheduleEventRequest | undefined;

  beforeEach(() => {
    saved = undefined;
    seedClocks(fakeClock({ id: "c1", name: "Daytime" }));
    const save = async ({ request }: { request: Request }) => {
      saved = (await request.json()) as CreateScheduleEventRequest;
      return HttpResponse.json(fakeScheduleEvent());
    };
    server.use(
      http.post("/api/stations/s1/schedule-events", save),
      http.put("/api/stations/s1/schedule-events/:id", save),
    );
  });

  function open(editingEvent: ScheduleEvent | null = null, queueEndEstimate?: string) {
    const onClose = vi.fn();
    render(
      <ScheduleEventDialog
        open
        editingEvent={editingEvent}
        stationId="s1"
        playlists={[...mockPlaylists, chart]}
        events={[]}
        queueEndEstimate={queueEndEstimate}
        defaultDate="2099-01-05"
        defaultStartTime="09:00"
        onClose={onClose}
        onDelete={vi.fn()}
      />,
    );
    return { user: userEvent.setup(), onClose };
  }

  async function choose(user: ReturnType<typeof userEvent.setup>, label: string, option: RegExp) {
    await user.click(await screen.findByRole("combobox", { name: label }));
    await user.click(await screen.findByRole("option", { name: option }));
  }

  it("needs a clock for the source clock and sends no order of its own", async () => {
    const { user, onClose } = open();
    await choose(user, "What it plays", /^Clock/);
    expect(screen.queryByRole("combobox", { name: "Playback order" })).not.toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Create" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("Choose a clock");
    expect(saved).toBeUndefined();

    await waitFor(() => expect(screen.getByRole("combobox", { name: "Clock" })).toBeEnabled());
    await choose(user, "Clock", /Daytime/);
    await user.click(screen.getByRole("button", { name: "Create" }));
    await waitFor(() => expect(onClose).toHaveBeenCalled());
    expect(saved).toMatchObject({
      source_type: "clock",
      clock_id: "c1",
      playlist_id: null,
      auto_dj_mode: null,
      start_mode: "queue",
    });
  });

  it.each([
    [/After the current song/, "next", /song on air at 09:00 plays to its end/],
    [/Exactly on time/, "exact", /fades out just before 09:00/],
  ] as const)("explains and saves the start mode %s", async (label, start_mode, explanation) => {
    const { user, onClose } = open();
    expect(screen.getByText(/Everything already in the queue plays first/)).toBeInTheDocument();
    await choose(user, "Playlist", /Morning Mix/);
    await user.click(screen.getByRole("radio", { name: label }));
    expect(screen.getByText(explanation)).toHaveTextContent(/added by hand stay and play right after the first song/);
    await user.click(screen.getByRole("button", { name: "Create" }));
    await waitFor(() => expect(onClose).toHaveBeenCalled());
    expect(saved).toMatchObject({ start_mode, playlist_id: "p1", clock_id: null });
  });

  it("warns about a late start only while the event waits for the queue", async () => {
    vi.useFakeTimers({ now: new Date("2099-01-05T08:00:00"), toFake: ["Date"] });
    try {
      const { user } = open(null, "09:30");
      expect(screen.getByText(/queue lasts until about 09:30/)).toBeInTheDocument();
      await user.click(screen.getByRole("radio", { name: /Exactly on time/ }));
      expect(screen.queryByText(/queue lasts until about/)).not.toBeInTheDocument();
    } finally {
      vi.useRealTimers();
    }
  });

  it.each([
    [/^Longest not played/, "oldest"],
    [/^Shuffle/, "shuffle"],
  ] as const)("saves the order %s", async (label, auto_dj_mode) => {
    const { user, onClose } = open();
    await choose(user, "What it plays", /^Station library/);
    await choose(user, "Playback order", label);
    await user.click(screen.getByRole("button", { name: "Create" }));
    await waitFor(() => expect(onClose).toHaveBeenCalled());
    expect(saved).toMatchObject({ source_type: "station_library", auto_dj_mode });
  });

  it("returns a playlist to its own order", async () => {
    const { user, onClose } = open(
      fakeScheduleEvent({ start_date: "2099-01-05", playlist_id: "p1", auto_dj_mode: "random", start_mode: "next" }),
    );
    expect(screen.getByRole("radio", { name: /After the current song/ })).toBeChecked();
    await choose(user, "Playback order", /^As in the playlist/);
    await user.click(screen.getByRole("button", { name: "Update" }));
    await waitFor(() => expect(onClose).toHaveBeenCalled());
    expect(saved).toMatchObject({ auto_dj_mode: null, start_mode: "next", end_time: "09:30" });
  });

  it("leaves the end of a chart open, because AutoDJ fills the rest", async () => {
    const { user, onClose } = open();
    await choose(user, "Playlist", /Top 10/);
    expect(screen.getByText(/A chart plays once/)).toBeInTheDocument();
    expect(screen.queryByRole("combobox", { name: "Playback order" })).not.toBeInTheDocument();
    expect(screen.getByLabelText("End")).toBeEnabled();
    await user.click(screen.getByRole("button", { name: "Create" }));
    await waitFor(() => expect(onClose).toHaveBeenCalled());
    expect(saved).toMatchObject({ playlist_id: "p2", start_time: "09:00", end_time: "10:00" });
  });

  it("shows how many songs wait in the queue when the event has no setting of its own", async () => {
    seedAutoFill({ songs_ahead: 9 });
    const { user } = open();
    await choose(user, "What it plays", /^Station library/);
    expect(await screen.findByText("Songs ready in the queue: 9")).toBeInTheDocument();
    await choose(user, "Playback order", /^Shuffle/);
    expect(screen.getByText("Songs ready in the queue: 5")).toBeInTheDocument();
  });

  it("reports a rejected event by its code and stays open", async () => {
    server.use(
      http.post("/api/stations/s1/schedule-events", () =>
        HttpResponse.json({ code: "SCHEDULE_OVERLAP", error: "raw backend text" }, { status: 409 }),
      ),
    );
    const { user, onClose } = open();
    await choose(user, "Playlist", /Morning Mix/);
    await user.click(screen.getByRole("button", { name: "Create" }));
    expect(await screen.findByText("This time range overlaps an existing schedule or event.")).toBeInTheDocument();
    expect(onClose).not.toHaveBeenCalled();
  });

  it("saves on which days of the year an event takes place", async () => {
    const { user, onClose } = open();
    await choose(user, "Playlist", /Morning Mix/);
    await choose(user, "On holidays", /^Only on holidays/);
    expect(screen.getByText(/takes the place of other events/)).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Create" }));
    await waitFor(() => expect(onClose).toHaveBeenCalled());
    expect(saved).toMatchObject({ holiday_rule: "only" });
  });

  it("offers no clocks to demo accounts", async () => {
    setupAuth({ role: "demo" });
    const { user } = open();
    await user.click(screen.getByRole("combobox", { name: "What it plays" }));
    await waitFor(() => expect(screen.queryByRole("option", { name: "Clock" })).not.toBeInTheDocument());
  });
});
