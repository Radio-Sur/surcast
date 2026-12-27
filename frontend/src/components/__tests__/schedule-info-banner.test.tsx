import { describe, expect, it, vi } from "vitest";
import { ScheduleInfoBanner } from "@/components/schedule/schedule-info-banner";
import { fakeQueueItem, fakeScheduleEvent } from "@/mocks/data";
import { fakeHoliday } from "@/mocks/handlers/holidays";
import { render, screen } from "@/test/test-utils";
import type { ScheduleEntry } from "@/types";

describe("ScheduleInfoBanner", () => {
  it("shows skeleton when loading", () => {
    const { container } = render(
      <ScheduleInfoBanner schedules={undefined} isLoading={true} upcoming={[]} nowPlaying={null} elapsed={0} />,
    );
    expect(container.querySelector('[class*="MuiSkeleton"]')).toBeInTheDocument();
  });

  it("returns null when schedules is undefined", () => {
    const { container } = render(
      <ScheduleInfoBanner schedules={undefined} isLoading={false} upcoming={[]} nowPlaying={null} elapsed={0} />,
    );
    expect(container.firstChild).toBeNull();
  });

  it("shows empty message when no schedules exist", () => {
    render(<ScheduleInfoBanner schedules={[]} isLoading={false} upcoming={[]} nowPlaying={null} elapsed={0} />);
    expect(screen.getByText(/no scheduled events/i)).toBeInTheDocument();
  });

  it("announces a late start only for an entry that waits for the queue", () => {
    vi.useFakeTimers({ now: new Date("2026-01-05T11:50:00"), toFake: ["Date"] });
    try {
      const clock: ScheduleEntry = {
        ...fakeScheduleEvent({ source_type: "clock", clock_name: "Daytime", start_time: "12:00", end_time: "13:00" }),
        day_of_week: 0,
      };
      const upcoming = [{ ...fakeQueueItem(), duration: 1800 }];
      const banner = (start_mode: ScheduleEntry["start_mode"]) => (
        <ScheduleInfoBanner
          schedules={[{ ...clock, start_mode }]}
          isLoading={false}
          upcoming={upcoming}
          nowPlaying={null}
          elapsed={0}
        />
      );
      const { rerender } = render(banner("queue"));
      expect(screen.getByText(/Daytime at 12:00/)).toBeInTheDocument();
      expect(screen.getByText(/queue lasts until about 12:20/)).toBeInTheDocument();
      rerender(banner("exact"));
      expect(screen.queryByText(/queue lasts until about/)).not.toBeInTheDocument();
    } finally {
      vi.useRealTimers();
    }
  });

  it("leaves out skipped dates and holidays, and knows a night that began yesterday", () => {
    // A Monday.
    vi.useFakeTimers({ now: new Date("2026-01-05T01:00:00"), toFake: ["Date"] });
    try {
      const entry = (day_of_week: number, overrides: Partial<ScheduleEntry>): ScheduleEntry => ({
        ...fakeScheduleEvent({ source_type: "clock", clock_name: "Daytime", start_time: "12:00", end_time: "13:00" }),
        day_of_week,
        ...overrides,
      });
      const banner = (schedule: ScheduleEntry) => (
        <ScheduleInfoBanner
          schedules={[schedule]}
          holidays={[fakeHoliday({ date: "2026-01-05" })]}
          isLoading={false}
          upcoming={[]}
          nowPlaying={null}
          elapsed={0}
        />
      );
      const { rerender } = render(banner(entry(0, {})));
      expect(screen.getByText(/Daytime at 12:00/)).toBeInTheDocument();
      rerender(banner(entry(0, { holiday_rule: "skip" })));
      expect(screen.getByText("No upcoming schedules")).toBeInTheDocument();
      rerender(banner(entry(0, { excluded_dates: ["2026-01-05"] })));
      expect(screen.getByText("No upcoming schedules")).toBeInTheDocument();

      const night = { start_time: "23:00", end_time: "02:00" };
      rerender(banner(entry(6, night)));
      expect(screen.getByText("NOW PLAYING")).toBeInTheDocument();
      rerender(banner(entry(0, night)));
      expect(screen.queryByText("NOW PLAYING")).not.toBeInTheDocument();
    } finally {
      vi.useRealTimers();
    }
  });
});
