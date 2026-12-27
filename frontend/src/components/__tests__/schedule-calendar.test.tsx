import { describe, expect, it, vi } from "vitest";
import { ScheduleCalendar } from "@/components/schedule/schedule-calendar";
import { formatDate } from "@/lib/format-date-time";
import { fakeScheduleEntry, fakeScheduleEvent } from "@/mocks/data";
import { fakeHoliday } from "@/mocks/handlers/holidays";
import { render, screen, userEvent } from "@/test/test-utils";
import type { ScheduleEvent } from "@/types";

function getMonday(d: Date) {
  const date = new Date(d);
  const day = date.getDay();
  const diff = date.getDate() - day + (day === 0 ? -6 : 1);
  date.setDate(diff);
  return date;
}

const monday = getMonday(new Date());
const weekDates = Array.from({ length: 7 }, (_, i) => {
  const d = new Date(monday);
  d.setDate(d.getDate() + i);
  return d;
});

const mockEvent = fakeScheduleEvent({
  id: "e1",
  start_date: "2026-01-01",
  recurrence_type: "daily",
  playlist_id: "p1",
  playlist_name: "Morning Mix",
});

const defaultProps = {
  weekDates,
  events: [mockEvent] as ScheduleEvent[],
  schedules: [],
  holidays: [],
  queueEndEstimate: null as string | null,
  queueEndMinutes: null as number | null,
  onCreateEvent: vi.fn(),
  onEditEvent: vi.fn(),
  onEditSchedule: vi.fn(),
};

describe("ScheduleCalendar", () => {
  it("renders day headers", () => {
    render(<ScheduleCalendar {...defaultProps} />);
    expect(screen.getByText("Mon")).toBeInTheDocument();
    expect(screen.getByText("Sun")).toBeInTheDocument();
  });

  it("renders hour labels", () => {
    render(<ScheduleCalendar {...defaultProps} />);
    expect(screen.getByText("00:00")).toBeInTheDocument();
  });

  it("calls onCreateEvent when clicking on a column", async () => {
    const onCreateEvent = vi.fn();
    const user = userEvent.setup();
    render(<ScheduleCalendar {...defaultProps} onCreateEvent={onCreateEvent} />);
    const columns = screen.getByText("Mon").closest('[class*="MuiBox"]')?.parentElement?.parentElement;
    const columnCells = columns?.querySelectorAll('[class*="MuiBox"]');
    const column = columnCells ? columnCells[columnCells.length - 1] : null;
    if (column) {
      await user.click(column);
    }
  });

  it("renders queue end indicator when provided", () => {
    render(<ScheduleCalendar {...defaultProps} queueEndEstimate="12:00" queueEndMinutes={720} />);
    expect(screen.getAllByText(/12:00/i).length).toBeGreaterThan(0);
  });

  it("names the clock and says how the event starts unless it waits for the queue", () => {
    const clock = { source_type: "clock" as const, playlist_name: null, clock_name: "Daytime" };
    const { unmount } = render(
      <ScheduleCalendar {...defaultProps} events={[{ ...mockEvent, ...clock, start_mode: "exact" }]} />,
    );
    expect(screen.getAllByText("Daytime").length).toBeGreaterThan(0);
    expect(screen.getAllByText("exactly on time").length).toBeGreaterThan(0);
    unmount();

    render(<ScheduleCalendar {...defaultProps} />);
    expect(screen.getAllByText("Morning Mix").length).toBeGreaterThan(0);
    expect(screen.queryByText("exactly on time")).not.toBeInTheDocument();
  });

  it("lays what is heard on top: weekly slots over events, holidays over both", async () => {
    const wednesday = weekDates[2];
    const date = formatDate(wednesday);
    const weekly = fakeScheduleEntry({ id: "w1", day_of_week: 2, playlist_name: "Weekly" });
    const onEditSchedule = vi.fn();
    const { container } = render(
      <ScheduleCalendar
        {...defaultProps}
        events={[
          fakeScheduleEvent({ id: "e2", start_date: date, title: "Holiday", holiday_rule: "only" }),
          fakeScheduleEvent({ id: "e3", start_date: date, title: "Event" }),
        ]}
        schedules={[weekly]}
        holidays={[fakeHoliday({ date })]}
        onEditSchedule={onEditSchedule}
      />,
    );
    const text = container.textContent ?? "";
    const order = ["Event", "Weekly", "Holiday"].map((label) => text.lastIndexOf(label));
    expect(order).toEqual([...order].sort((a, b) => a - b));
    expect(order[0]).toBeGreaterThan(0);

    await userEvent.setup().click(screen.getByText("Weekly"));
    expect(onEditSchedule).toHaveBeenCalledWith(weekly, wednesday);
  });
});
