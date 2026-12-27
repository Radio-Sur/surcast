import { fireEvent } from "@testing-library/react";
import { HttpResponse, http } from "msw";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { HolidaysCard } from "@/components/schedule/holidays-card";
import { ScheduleSection } from "@/components/schedule/schedule-section";
import i18n from "@/i18n";
import { fakeScheduleEvent } from "@/mocks/data";
import { seedHoliday } from "@/mocks/handlers/holidays";
import { server } from "@/mocks/server";
import { render, screen, setupAuth, userEvent, waitFor, within } from "@/test/test-utils";
import type { ScheduleEvent } from "@/types";

beforeEach(async () => {
  await i18n.changeLanguage("en");
  setupAuth();
});

describe("ScheduleSection", () => {
  let event: ScheduleEvent;

  beforeEach(() => {
    // The Monday before Christmas.
    vi.useFakeTimers({ now: new Date("2026-12-21T12:00:00"), toFake: ["Date"] });
    event = fakeScheduleEvent({
      id: "e1",
      title: "Morning show",
      start_date: "2026-12-22",
      recurrence_type: "daily",
      holiday_rule: "skip",
    });
    server.use(
      http.get("/api/stations/s1/schedule-events", () => HttpResponse.json([event])),
      http.put("/api/stations/s1/schedule-events/e1", async ({ request }) => {
        event = { ...event, ...((await request.json()) as Partial<ScheduleEvent>) };
        return HttpResponse.json(event);
      }),
    );
  });

  afterEach(() => {
    vi.useRealTimers();
  });

  it("leaves out holidays, and skips a date and brings it back", async () => {
    seedHoliday({ station_id: "s1", name: "Christmas", date: "2020-12-25", yearly: true });
    const user = userEvent.setup();
    render(<ScheduleSection stationId="s1" playlists={[]} />);
    expect(await screen.findByText("Christmas")).toBeInTheDocument();
    // Tuesday to Sunday without Friday, and the list below the calendar.
    await waitFor(() => expect(screen.getAllByText("Morning show")).toHaveLength(6));

    await user.click(screen.getAllByText("Morning show")[2]);
    expect(await screen.findByText(/Thursday, December 24, 2026/)).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Skip this date" }));
    expect(await screen.findByText("skipped")).toBeInTheDocument();
    expect(event).toMatchObject({ excluded_dates: ["2026-12-24"], recurrence_type: "daily", start_date: "2026-12-22" });
    expect(screen.getByText(/skipped: Dec 24, 2026/)).toBeInTheDocument();

    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
    await user.click(screen.getByText("skipped"));
    await user.click(await screen.findByRole("button", { name: "Bring back" }));
    await waitFor(() => expect(screen.queryByText("skipped")).not.toBeInTheDocument());
    expect(event.excluded_dates).toEqual([]);
  });

  it("does not offer to skip when the event is opened from the list", async () => {
    const user = userEvent.setup();
    render(<ScheduleSection stationId="s1" playlists={[]} />);
    await user.click(await screen.findByRole("button", { name: /Edit.*Morning show/ }));
    expect(await screen.findByRole("dialog")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Skip this date" })).not.toBeInTheDocument();
  });
});

describe("HolidaysCard", () => {
  it("adds, changes and deletes a holiday", async () => {
    const user = userEvent.setup();
    render(<HolidaysCard stationId="s1" />);
    expect(await screen.findByText("There are no holidays yet.")).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Add holiday" }));
    const save = screen.getByRole("button", { name: "Save" });
    await user.type(screen.getByRole("textbox", { name: /Name/ }), " Leap day ");
    expect(save).toBeDisabled();
    fireEvent.change(screen.getByLabelText(/^Day/), { target: { value: "2028-02-29" } });
    await user.click(screen.getByRole("checkbox", { name: "Every year" }));
    expect(screen.getByText(/in leap years only/)).toBeInTheDocument();
    await user.click(save);
    const item = await screen.findByRole("listitem", { name: "Leap day" });
    expect(within(item).getByText("February 29, every year")).toBeInTheDocument();

    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
    await user.click(within(item).getByRole("button", { name: "Edit holiday: Leap day" }));
    await user.click(screen.getByRole("checkbox", { name: "Every year" }));
    await user.click(screen.getByRole("button", { name: "Save" }));
    expect(await screen.findByText("Tuesday, February 29, 2028")).toBeInTheDocument();

    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
    await user.click(screen.getByRole("button", { name: "Delete holiday: Leap day" }));
    await user.click(within(await screen.findByRole("dialog")).getByRole("button", { name: "Delete" }));
    expect(await screen.findByText("There are no holidays yet.")).toBeInTheDocument();
  });
});
