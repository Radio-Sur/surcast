import { act, fireEvent } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import i18n from "@/i18n";
import { localTokenStorage } from "@/lib/token-storage";
import { fakeBroadcast, fakeStreamer, fakeTracklist } from "@/mocks/data";
import { seedBroadcasts, seedStreamers, seedTracklist } from "@/mocks/handlers/live";
import { RecordingsTab } from "@/pages/stations/recordings-tab";
import { render, screen, setupAuth, userEvent, waitFor, within } from "@/test/test-utils";

beforeEach(() => {
  setupAuth();
});

afterEach(() => {
  vi.restoreAllMocks();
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
    const recording = {
      format: "mp3" as const,
      bytes: 1024,
      error: null,
      interrupted: false,
      available: false,
      duration_ms: null,
    };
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

  it("offers what was saved before the server stopped", async () => {
    const recording = {
      format: "mp3" as const,
      bytes: 1024,
      error: "The server stopped during this recording",
      interrupted: true,
      available: true,
      duration_ms: null,
    };
    seedBroadcasts(
      fakeBroadcast({ id: "b1", streamer_name: "Cut", recording }),
      fakeBroadcast({ streamer_name: "Lost", recording: { ...recording, bytes: 0, available: false } }),
    );
    render(<RecordingsTab stationId="s1" />);
    const cut = within(await row("Cut"));
    expect(cut.getByRole("alert")).toHaveTextContent(/recovered and can be downloaded, but the end may be missing/);
    expect(cut.getByRole("link", { name: "Download" })).toHaveAttribute("href", expect.stringContaining("download=1"));
    const lost = within(await row("Lost"));
    expect(lost.getByRole("alert")).toHaveTextContent(/before anything was saved/);
    expect(lost.queryByRole("link", { name: "Download" })).not.toBeInTheDocument();
    expect(screen.queryByText(/Recording error/)).not.toBeInTheDocument();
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

describe("Shows of playlists", () => {
  const evening = { kind: "playlist" as const, streamer_id: null, playlist_id: "p1", streamer_name: "Evening" };

  async function openList() {
    render(<RecordingsTab stationId="s1" />);
    const user = userEvent.setup();
    await user.click(await screen.findByRole("button", { name: "Track list" }));
    return { user, dialog: await screen.findByRole("dialog") };
  }

  const findSongs = (dialog: HTMLElement) => within(dialog).findAllByRole("button", { name: /Turn Me On|Second Song/ });

  it("tells what kind of show it was and how long its recording is", async () => {
    const recording = {
      format: "flac" as const,
      bytes: 1024,
      error: null,
      interrupted: false,
      available: true,
      duration_ms: 3_725_000,
    };
    seedBroadcasts(
      fakeBroadcast({ ...evening, recording, recording_clean: true }),
      fakeBroadcast({ recording, recording_clean: false }),
    );
    render(<RecordingsTab stationId="s1" />);
    const playlist = await row("Evening");
    expect(within(playlist).getByText("Playlist")).toBeInTheDocument();
    expect(within(playlist).getByText("Without jingles")).toBeInTheDocument();
    expect(within(playlist).getByText(/1:30:00 · Recording: 1:02:05 · FLAC/)).toBeInTheDocument();
    const dj = await row("DJ Nova");
    expect(within(dj).getByText("DJ")).toBeInTheDocument();
    expect(within(dj).queryByText("Without jingles")).not.toBeInTheDocument();
  });

  it.each([
    { state: "never made", recording: null, details: /Songs: 3 · Not recorded$/ },
    {
      state: "deleted",
      recording: {
        format: "mp3" as const,
        bytes: 1024,
        error: null,
        interrupted: false,
        available: false,
        duration_ms: 5_400_000,
      },
      details: /Songs: 3 · The file was deleted$/,
    },
  ])("lists what was played in a show whose recording was $state", async ({ recording, details }) => {
    seedBroadcasts(fakeBroadcast({ ...evening, id: "b1", recording, track_count: 3 }));
    seedTracklist("b1", fakeTracklist());
    const { dialog } = await openList();
    expect(await within(dialog).findAllByText("Turn Me On")).toHaveLength(2);
    expect(within(dialog).queryByRole("button", { name: /Turn Me On/ })).not.toBeInTheDocument();
    expect(within(dialog).queryByText("0:03")).not.toBeInTheDocument();

    const show = await row("Evening");
    expect(within(show).getByText(details)).toBeInTheDocument();
    expect(within(show).queryByText("Without jingles")).not.toBeInTheDocument();
    expect(show.querySelector("a")).toBeNull();
  });

  it("filters by the kind of show", async () => {
    seedStreamers(fakeStreamer({ id: "d1", display_name: "Nova" }));
    seedBroadcasts(fakeBroadcast({ streamer_id: "d1" }), fakeBroadcast(evening));
    render(<RecordingsTab stationId="s1" />);
    const user = userEvent.setup();
    await screen.findByText("Evening");
    const choose = async (filter: string, option: string) => {
      await user.click(await screen.findByRole("combobox", { name: filter }));
      await user.click(await screen.findByRole("option", { name: option }));
    };

    await choose("DJ", "Nova");
    await waitFor(() => expect(screen.queryByText("Evening")).not.toBeInTheDocument());
    // A DJ chosen before would leave nothing of the playlists.
    await choose("Kind of show", "Playlists");
    expect(await screen.findByText("Evening")).toBeInTheDocument();
    await waitFor(() => expect(screen.queryByText("DJ Nova")).not.toBeInTheDocument());
    expect(screen.queryByRole("combobox", { name: "DJ" })).not.toBeInTheDocument();

    await choose("Kind of show", "DJs");
    expect(await screen.findByText("DJ Nova")).toBeInTheDocument();
    await waitFor(() => expect(screen.queryByText("Evening")).not.toBeInTheDocument());
  });

  it("explains how to get shows of playlists when there are none", async () => {
    seedBroadcasts(fakeBroadcast());
    render(<RecordingsTab stationId="s1" />);
    const user = userEvent.setup();
    await screen.findByText("DJ Nova");
    await user.click(screen.getByRole("combobox", { name: "Kind of show" }));
    await user.click(await screen.findByRole("option", { name: "Playlists" }));
    expect(await screen.findByText(/Turn on recording or the list of songs when you edit a playlist/)).toBeVisible();
  });

  it("plays the recording from the chosen song", async () => {
    const play = vi.spyOn(HTMLMediaElement.prototype, "play").mockResolvedValue();
    seedBroadcasts(fakeBroadcast({ ...evening, id: "b1", track_count: 3 }));
    seedTracklist("b1", fakeTracklist());
    const { user, dialog } = await openList();
    const songs = await findSongs(dialog);
    expect(songs).toHaveLength(3);
    const time = new Date("2026-01-01T20:00:03.120Z").toLocaleTimeString(i18n.language, { timeStyle: "medium" });
    expect(songs[0]).toHaveTextContent(time.replace(/\s/g, " "));
    expect(songs[0]).toHaveTextContent("Oliver Heldens, Hi-Lo");
    expect(songs[0]).toHaveTextContent("0:03");
    expect(songs[1]).toHaveTextContent("3:03");

    await user.click(songs[0]);
    const audio = document.querySelector("audio") as HTMLAudioElement;
    expect(audio).toHaveAttribute("src", "/api/stations/s1/broadcasts/b1/recording?token=mock-token");
    fireEvent.loadedMetadata(audio);
    expect(audio.currentTime).toBe(3.12);

    Object.defineProperty(audio, "readyState", { value: HTMLMediaElement.HAVE_METADATA });
    await user.click(songs[1]);
    expect(document.querySelector("audio")).toBe(audio);
    expect(audio.currentTime).toBe(183.5);
    expect(play).toHaveBeenCalledTimes(1);

    await user.click(within(dialog).getByRole("button", { name: "Stop playing" }));
    expect(document.querySelector("audio")).toBeNull();
  });

  it("tries again from the chosen song after the player failed", async () => {
    seedBroadcasts(fakeBroadcast({ ...evening, id: "b1", track_count: 3 }));
    seedTracklist("b1", fakeTracklist());
    const { user, dialog } = await openList();
    const songs = await findSongs(dialog);
    await user.click(songs[0]);
    fireEvent.error(document.querySelector("audio") as HTMLAudioElement);
    expect(document.querySelector("audio")).toBeNull();

    await user.click(songs[1]);
    const audio = document.querySelector("audio") as HTMLAudioElement;
    fireEvent.loadedMetadata(audio);
    expect(audio.currentTime).toBe(183.5);
  });

  it("offers the track list as a ZIP", async () => {
    seedBroadcasts(fakeBroadcast({ ...evening, id: "b1", track_count: 3 }));
    seedTracklist("b1", fakeTracklist());
    const { dialog } = await openList();
    expect(await within(dialog).findByRole("link", { name: "Download (ZIP)" })).toHaveAttribute(
      "href",
      "/api/stations/s1/broadcasts/b1/tracklist/zip?token=mock-token",
    );
  });

  it("tells an empty list from one that was not kept", async () => {
    seedBroadcasts(
      fakeBroadcast({ ...evening, streamer_name: "Not kept", track_count: null }),
      fakeBroadcast({ ...evening, id: "b1", streamer_name: "Empty", track_count: 0 }),
    );
    seedTracklist("b1", fakeTracklist({ tracks: {}, timeline: [] }));
    render(<RecordingsTab stationId="s1" />);
    const user = userEvent.setup();
    expect(within(await row("Not kept")).queryByRole("button", { name: "Track list" })).not.toBeInTheDocument();
    await user.click(within(await row("Empty")).getByRole("button", { name: "Track list" }));
    expect(await screen.findByText("The list is empty. No song was played in this show.")).toBeInTheDocument();
  });

  it("says that the list of a running show still grows, and plays nothing yet", async () => {
    const recording = {
      format: "mp3" as const,
      bytes: 1024,
      error: null,
      interrupted: false,
      available: false,
      duration_ms: null,
    };
    seedBroadcasts(fakeBroadcast({ ...evening, id: "b1", ended_at: null, recording, track_count: 3 }));
    const { show, ...tracklist } = fakeTracklist();
    seedTracklist("b1", { ...tracklist, show: { ...show, ended_at: null } });
    const { dialog } = await openList();
    expect(await within(dialog).findByText(/The show is still on air/)).toBeInTheDocument();
    expect(within(dialog).getByText("Second Song")).toBeInTheDocument();
    expect(within(dialog).queryByRole("button", { name: /Second Song/ })).not.toBeInTheDocument();
  });
});
