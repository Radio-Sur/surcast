import { act, fireEvent } from "@testing-library/react";
import { beforeEach, describe, expect, it } from "vitest";
import { localTokenStorage } from "@/lib/token-storage";
import { fakeBroadcast, fakeStreamer } from "@/mocks/data";
import { seedBroadcasts, seedStreamers } from "@/mocks/handlers/live";
import { RecordingsTab } from "@/pages/stations/recordings-tab";
import { render, screen, setupAuth, userEvent, waitFor, within } from "@/test/test-utils";

beforeEach(() => {
  setupAuth();
});

const row = async (dj: string) => (await screen.findByText(dj)).closest("li") as HTMLElement;

describe("RecordingsTab", () => {
  it("offers a finished recording for playing, downloading and deleting", async () => {
    seedBroadcasts(fakeBroadcast({ id: "b1" }));
    render(<RecordingsTab stationId="s1" />);
    const user = userEvent.setup();
    const show = await row("DJ Nova");
    expect(within(show).getByText(/1:30:00 · MP3 · 5\.0 MB$/)).toBeInTheDocument();
    expect(within(show).getByRole("link", { name: "Download" })).toHaveAttribute(
      "href",
      "/api/stations/s1/broadcasts/b1/recording?token=mock-token&download=1",
    );

    await user.click(within(show).getByRole("button", { name: "Play the recording" }));
    expect(show.querySelector("audio")).toHaveAttribute(
      "src",
      "/api/stations/s1/broadcasts/b1/recording?token=mock-token",
    );

    await user.click(within(show).getByRole("button", { name: "Delete the recording" }));
    await user.click(within(await screen.findByRole("dialog")).getByRole("button", { name: "Delete" }));
    expect(await screen.findByText(/Not recorded$/)).toBeInTheDocument();
    expect(show.querySelector("audio")).toBeNull();
    expect(screen.queryByRole("link", { name: "Download" })).not.toBeInTheDocument();
  });

  it("continues a long recording from the same place after its token expired", async () => {
    seedBroadcasts(fakeBroadcast({ id: "b1" }));
    render(<RecordingsTab stationId="s1" />);
    const user = userEvent.setup();
    await user.click(await screen.findByRole("button", { name: "Play the recording" }));
    const audio = document.querySelector("audio") as HTMLAudioElement;
    act(() => localTokenStorage.setAccessToken("fresh"));
    expect(audio.src).toContain("token=mock-token");

    audio.currentTime = 1200;
    fireEvent.error(audio);
    await waitFor(() => expect(audio.src).toContain("token=fresh"));
    audio.currentTime = 0;
    fireEvent.loadedMetadata(audio);
    expect(audio.currentTime).toBe(1200);

    // The token is not the reason any more.
    fireEvent.error(audio);
    expect(await screen.findByText("The recording could not be played.")).toBeInTheDocument();
  });

  it("marks the current show and explains missing recordings", async () => {
    const recording = { format: "mp3" as const, bytes: 1024, error: null, available: false };
    seedBroadcasts(
      fakeBroadcast({ streamer_name: "Now", ended_at: null, recording }),
      fakeBroadcast({ streamer_name: "Broken", recording: { ...recording, error: "disk full" } }),
      fakeBroadcast({ streamer_name: "Expired", recording }),
    );
    render(<RecordingsTab stationId="s1" />);
    expect(within(await row("Now")).getByText("In progress")).toBeInTheDocument();
    expect(within(await row("Broken")).getByText("Recording error: disk full")).toBeInTheDocument();
    expect(within(await row("Expired")).getByText(/The file was deleted$/)).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Play the recording" })).not.toBeInTheDocument();
  });

  it("filters by DJ and starts again from the first page", async () => {
    seedStreamers(fakeStreamer({ id: "d1", display_name: "Nova" }), fakeStreamer({ id: "d2", display_name: "Echo" }));
    seedBroadcasts(
      ...Array.from({ length: 21 }, (_, i) => fakeBroadcast({ streamer_id: "d1", streamer_name: `Nova ${i}` })),
      fakeBroadcast({ streamer_id: "d2", streamer_name: "Echo show" }),
    );
    render(<RecordingsTab stationId="s1" />);
    const user = userEvent.setup();
    await screen.findByText("Nova 0");
    expect(screen.queryByText("Echo show")).not.toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: /next page/i }));
    expect(await screen.findByText("Echo show")).toBeInTheDocument();
    expect(screen.getByText("Nova 20")).toBeInTheDocument();

    await user.click(await screen.findByRole("combobox", { name: "DJ" }));
    await user.click(await screen.findByRole("option", { name: "Echo" }));
    await waitFor(() => expect(screen.queryByText("Nova 20")).not.toBeInTheDocument());
    expect(screen.getByText("Echo show")).toBeInTheDocument();
  });
});
