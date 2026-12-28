import { fireEvent } from "@testing-library/react";
import { http } from "msw";
import { beforeEach, describe, expect, it } from "vitest";
import { fakeProgramRecording } from "@/mocks/data";
import { seedProgramRecording } from "@/mocks/handlers/program-recording";
import { server } from "@/mocks/server";
import { ProgramRecordingCard } from "@/pages/stations/program-recording-card";
import { render, screen, setupAuth, userEvent, waitFor, within } from "@/test/test-utils";

beforeEach(() => {
  setupAuth();
});

const toggle = () => screen.findByRole("switch", { name: "Record the whole program" });
const rows = () => screen.queryAllByRole("listitem");

describe("ProgramRecordingCard", () => {
  it("is off at first and saves what was changed", async () => {
    const sent: unknown[] = [];
    server.use(
      http.put("/api/stations/s1/program-recording", async ({ request }) => {
        sent.push(await request.clone().json());
      }),
    );
    render(<ProgramRecordingCard stationId="s1" />);
    const user = userEvent.setup();
    expect(await toggle()).not.toBeChecked();
    expect(screen.getByText("Off")).toBeInTheDocument();
    expect(screen.getByText(/may be subject to the rights of others/)).toBeInTheDocument();
    expect(await screen.findByText("No recordings yet.")).toBeInTheDocument();
    const save = screen.getByRole("button", { name: "Save" });
    expect(save).toBeDisabled();

    await user.click(await toggle());
    await user.click(screen.getByRole("combobox", { name: "New file every" }));
    await user.click(await screen.findByRole("option", { name: "15 min" }));
    const days = screen.getByRole("spinbutton", { name: "Keep for (days)" });
    await user.clear(days);
    expect(save).toBeDisabled();
    await user.type(days, "0");
    await user.click(save);
    expect(await screen.findByText("Starting")).toBeInTheDocument();
    expect(sent).toEqual([
      { enabled: true, format: "mp3", bitrate_kbps: 128, segment_minutes: 15, keep_days: 0, max_gb: 10 },
    ]);
    await waitFor(() => expect(save).toBeDisabled());
  });

  it("estimates the size of a day for the chosen quality", async () => {
    render(<ProgramRecordingCard stationId="s1" />);
    const user = userEvent.setup();
    expect(await screen.findByText("About 1.3 GB per day")).toBeInTheDocument();
    await user.click(await screen.findByRole("combobox", { name: "Bitrate" }));
    await user.click(await screen.findByRole("option", { name: /^320/ }));
    expect(screen.getByText("About 3.2 GB per day")).toBeInTheDocument();
    await user.click(screen.getByRole("combobox", { name: "Format" }));
    await user.click(await screen.findByRole("option", { name: "FLAC" }));
    expect(screen.getByText(/^About 9\.1 GB per day, depending/)).toBeInTheDocument();
  });

  it("explains why nothing is recorded", async () => {
    seedProgramRecording({
      enabled: true,
      state: "failed",
      error: "low_space: less than 1 GB is free on the disk of the recordings",
      used_bytes: 3 * 1024 ** 3,
    });
    render(<ProgramRecordingCard stationId="s1" />);
    expect(await screen.findByText("Not recording")).toBeInTheDocument();
    expect(screen.getByText(/^Less than 1 GB is free on the disk\./)).toBeInTheDocument();
    expect(screen.getByText("Used: 3.0 GB")).toBeInTheDocument();
  });

  it("offers finished files only", async () => {
    seedProgramRecording(
      { enabled: true, state: "recording" },
      fakeProgramRecording({ id: "now", started_at: "2026-01-15T11:00:00Z", ended_at: null }),
      fakeProgramRecording({ id: "f1", missing_ms: 1500, error: "disk full" }),
      fakeProgramRecording({
        id: "f0",
        started_at: "2026-01-15T09:00:00Z",
        error: "The server stopped during this recording",
        interrupted: true,
      }),
    );
    render(<ProgramRecordingCard stationId="s1" />);
    const user = userEvent.setup();
    await waitFor(() => expect(rows()).toHaveLength(3));
    const [running, finished, interrupted] = rows();
    expect(within(interrupted).getByRole("alert")).toHaveTextContent(/recovered and can be downloaded/);
    expect(within(interrupted).queryByText(/Recording error/)).not.toBeInTheDocument();
    expect(within(interrupted).getByRole("link", { name: "Download" })).toBeInTheDocument();
    expect(within(running).getByText("Recording")).toBeInTheDocument();
    expect(within(running).queryByRole("button")).not.toBeInTheDocument();
    expect(within(running).queryByRole("link")).not.toBeInTheDocument();

    expect(within(finished).getByText("1:00:00 · MP3 · 55.0 MB")).toBeInTheDocument();
    expect(within(finished).getByText(/^1\.5 s are missing/)).toBeInTheDocument();
    expect(within(finished).getByText("Recording error: disk full")).toBeInTheDocument();
    const url = "/api/stations/s1/program-recordings/f1/file?token=mock-token";
    expect(within(finished).getByRole("link", { name: "Download" })).toHaveAttribute("href", `${url}&download=1`);
    await user.click(within(finished).getByRole("button", { name: "Play the recording" }));
    expect(finished.querySelector("audio")).toHaveAttribute("src", url);

    await user.click(within(finished).getByRole("button", { name: "Delete the recording" }));
    await user.click(within(await screen.findByRole("dialog")).getByRole("button", { name: "Delete" }));
    await waitFor(() => expect(rows()).toHaveLength(2));
  });

  it("shows one day", async () => {
    seedProgramRecording(
      {},
      fakeProgramRecording({ started_at: "2026-01-16T10:00:00Z", ended_at: "2026-01-16T11:00:00Z" }),
      fakeProgramRecording(),
    );
    render(<ProgramRecordingCard stationId="s1" />);
    await waitFor(() => expect(rows()).toHaveLength(2));
    fireEvent.change(screen.getByLabelText("Day"), { target: { value: "2026-01-15" } });
    await waitFor(() => expect(rows()).toHaveLength(1));
    fireEvent.change(screen.getByLabelText("Day"), { target: { value: "2026-01-01" } });
    expect(await screen.findByText("There are no recordings of this day.")).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Show all days" }));
    await waitFor(() => expect(rows()).toHaveLength(2));
  });
});
