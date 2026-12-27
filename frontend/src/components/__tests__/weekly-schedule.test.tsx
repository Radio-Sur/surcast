import { fireEvent } from "@testing-library/react";
import { HttpResponse, http } from "msw";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { ScheduleSection } from "@/components/schedule/schedule-section";
import i18n from "@/i18n";
import { fakePlaylist } from "@/mocks/data";
import { seedSchedule } from "@/mocks/handlers/schedule";
import { server } from "@/mocks/server";
import { render, screen, setupAuth, userEvent, waitFor, within } from "@/test/test-utils";
import type { CreateScheduleRequest } from "@/types";

const playlists = [fakePlaylist({ id: "p1", name: "Morning Mix" })];
const morning = { station_id: "s1", playlist_id: "p1", playlist_name: "Morning Mix" };

/** What was sent, in order. The requests go on to the usual handlers. */
let sent: Partial<CreateScheduleRequest>[];

const item = (name: RegExp) => screen.findByRole("listitem", { name });
const setTime = (label: string, value: string) =>
  fireEvent.change(within(screen.getByRole("dialog")).getByLabelText(label), { target: { value } });
const closed = () => waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());

beforeEach(async () => {
  await i18n.changeLanguage("en");
  setupAuth();
  // The Monday before Christmas.
  vi.useFakeTimers({ now: new Date("2026-12-21T12:00:00"), toFake: ["Date"] });
  sent = [];
  const record = async ({ request }: { request: Request }) => {
    sent.push(await request.clone().json());
  };
  server.use(http.post("/api/stations/s1/schedules", record), http.put("/api/stations/s1/schedules/:id", record));
});

afterEach(() => {
  vi.useRealTimers();
});

describe("weekly schedule", () => {
  it("makes one slot for each chosen day", async () => {
    const user = userEvent.setup();
    render(<ScheduleSection stationId="s1" playlists={playlists} />);
    expect(await screen.findByText("Nothing repeats every week yet.")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Add weekly slot" }));

    const save = screen.getByRole("button", { name: "Save" });
    await user.click(save);
    expect(screen.getByText("Choose at least one day")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Friday" }));
    await user.click(screen.getByRole("button", { name: "Monday" }));
    await user.click(save);
    expect(screen.getByText("Choose a playlist")).toBeInTheDocument();
    expect(sent).toEqual([]);

    await user.click(screen.getByRole("combobox", { name: "Playlist" }));
    await user.click(await screen.findByRole("option", { name: /Morning Mix/ }));
    setTime("Start", "22:00");
    setTime("End", "02:00");
    expect(screen.getByText("Continues next day")).toBeInTheDocument();
    await user.click(save);

    await closed();
    const slot = { start_time: "22:00", end_time: "02:00", playlist_id: "p1", source_type: "playlist" };
    expect(sent).toMatchObject([
      { ...slot, day_of_week: 0 },
      { ...slot, day_of_week: 4 },
    ]);
    expect(await item(/Monday 22:00/)).toBeInTheDocument();
    expect(await item(/Friday 22:00/)).toBeInTheDocument();
  });

  it("does not repeat the days that were saved before one was refused", async () => {
    let refuse = true;
    server.use(
      http.post("/api/stations/s1/schedules", async ({ request }) => {
        const body = (await request.clone().json()) as CreateScheduleRequest;
        if (refuse && body.day_of_week === 1)
          return HttpResponse.json({ error: "overlap", code: "SCHEDULE_OVERLAP" }, { status: 409 });
      }),
    );
    const user = userEvent.setup();
    render(<ScheduleSection stationId="s1" playlists={playlists} />);
    await screen.findByText("Nothing repeats every week yet.");
    await user.click(screen.getByRole("button", { name: "Add weekly slot" }));
    await user.click(screen.getByRole("combobox", { name: "What it plays" }));
    await user.click(await screen.findByRole("option", { name: "Station library" }));
    await user.click(screen.getByRole("button", { name: "Monday" }));
    await user.click(screen.getByRole("button", { name: "Tuesday" }));
    await user.click(screen.getByRole("button", { name: "Save" }));

    expect(await screen.findByText(/overlaps an existing schedule/)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Monday" })).toHaveAttribute("aria-pressed", "false");
    refuse = false;
    await user.click(screen.getByRole("button", { name: "Save" }));
    await closed();
    expect(sent.map(({ day_of_week }) => day_of_week)).toEqual([0, 1]);
  });

  it("moves a slot to another day and warns about the one in the way", async () => {
    seedSchedule({ ...morning, day_of_week: 1, excluded_dates: ["2026-12-29"] });
    seedSchedule({ ...morning, day_of_week: 2, start_time: "08:00", end_time: "09:30", playlist_name: "Early" });
    const user = userEvent.setup();
    render(<ScheduleSection stationId="s1" playlists={playlists} />);
    const slot = await item(/Morning Mix, Tuesday 09:00/);
    expect(within(slot).getByText(/skipped: Dec 29, 2026/)).toBeInTheDocument();
    await user.click(within(slot).getByRole("button", { name: /^Edit/ }));

    // The day stays when it is clicked again.
    await user.click(screen.getByRole("button", { name: "Tuesday" }));
    expect(screen.getByRole("button", { name: "Tuesday" })).toHaveAttribute("aria-pressed", "true");

    await user.click(screen.getByRole("button", { name: "Wednesday" }));
    expect(screen.getByText(/Overlaps "Early" \(Wednesday, 08:00–09:30\)/)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Save" })).toBeDisabled();
    setTime("Start", "09:30");
    await user.click(screen.getByRole("button", { name: "Save" }));

    await closed();
    expect(sent).toMatchObject([{ day_of_week: 2, start_time: "09:30", playlist_id: "p1", excluded_dates: [] }]);
    expect(await item(/Morning Mix, Wednesday 09:30/)).toBeInTheDocument();
  });

  it("skips one date from the calendar and brings it back", async () => {
    seedSchedule({ ...morning, day_of_week: 3 });
    const user = userEvent.setup();
    render(<ScheduleSection stationId="s1" playlists={playlists} />);
    await item(/Morning Mix, Thursday/);
    // The calendar comes before the list.
    await user.click(screen.getAllByText("Morning Mix")[0]);
    expect(await screen.findByText(/Thursday, December 24, 2026/)).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Skip this date" }));
    await closed();
    // Nothing else of the slot is touched.
    expect(sent).toEqual([{ excluded_dates: ["2026-12-24"] }]);

    await user.click(await screen.findByText("skipped"));
    await user.click(await screen.findByRole("button", { name: "Bring back" }));
    await waitFor(() => expect(screen.queryByText("skipped")).not.toBeInTheDocument());
    expect(sent[1]).toEqual({ excluded_dates: [] });
  });

  it("asks before it deletes a slot", async () => {
    seedSchedule({ ...morning, day_of_week: 6 });
    const user = userEvent.setup();
    render(<ScheduleSection stationId="s1" playlists={playlists} />);
    await user.click(within(await item(/Sunday/)).getByRole("button", { name: /^Delete/ }));
    const question = await screen.findByRole("dialog", { name: "Delete weekly slot?" });
    expect(within(question).getByText(/"Morning Mix" \(Sunday, 09:00–10:00\)/)).toBeInTheDocument();
    await user.click(within(question).getByRole("button", { name: "Delete" }));
    expect(await screen.findByText("Nothing repeats every week yet.")).toBeInTheDocument();
  });
});
