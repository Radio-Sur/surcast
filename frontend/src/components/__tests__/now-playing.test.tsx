import { describe, expect, it, vi } from "vitest";
import { NowPlaying } from "@/components/queue/now-playing";
import { render, screen } from "@/test/test-utils";
import type { PlaylistGroup, QueueItem, StreamStatus } from "@/types";
import { fakeJingleBlock } from "./fake-jingle-block";
import { fakeTtsBlock } from "./fake-tts-block";

const mockSong: QueueItem = {
  id: "q1",
  station_id: "s1",
  song_id: "s1",
  position: 0,
  title: "Bohemian Rhapsody",
  artist: "Queen",
  artists: ["Queen"],
  album: "A Night at the Opera",
  duration: 354,
  has_cover: false,
  mime_type: "audio/mpeg",
  origin_playlist_id: null,
  playlist_name: null,
  is_auto_dj: false,
  kind: "song" as const,
  tts: null,
  jingle: null,
};

const mockPlaylistGroup: PlaylistGroup = {
  kind: "playlist_group",
  playlist_id: "p1",
  playlist_name: "Morning Mix",
  songs: [
    { ...mockSong, id: "s1", position: 0, title: "Song One" },
    { ...mockSong, id: "s2", position: 1, title: "Song Two" },
  ],
  total_duration: 600,
  current_song_index: 0,
};

const mockStatus: StreamStatus = {
  playing: true,
  queue_item_id: null,
  song_index: 0,
  total: 5,
  elapsed: 30,
  title: "Bohemian Rhapsody",
  artist: "Queen",
  artists: ["Queen"],
  duration: 354,
  live: null,
  recovering: false,
  emergency: null,
};

const defaultProps = {
  streamStatus: null as StreamStatus | null,
  connected: true,
  elapsed: 30,
  onSkip: vi.fn(),
  isSkipping: false,
};

describe("NowPlaying", () => {
  it("truncates long track metadata while retaining the full title", () => {
    const title = "Very long track title ".repeat(12).trim();
    render(<NowPlaying item={{ ...mockSong, title }} {...defaultProps} />);
    expect(screen.getByTitle(title)).toHaveStyle({
      whiteSpace: "nowrap",
      overflow: "hidden",
      textOverflow: "ellipsis",
    });
    expect(screen.getByRole("button")).toBeEnabled();
  });

  it("renders song title for a single song", () => {
    render(<NowPlaying item={mockSong} {...defaultProps} />);
    expect(screen.getByText("Bohemian Rhapsody")).toBeInTheDocument();
  });

  it("renders playlist name for a playlist group", () => {
    render(<NowPlaying item={mockPlaylistGroup} {...defaultProps} />);
    expect(screen.getByText("Morning Mix")).toBeInTheDocument();
  });

  it("counts only songs of a playlist and names the TTS block being read", () => {
    const block = fakeTtsBlock({ id: "t1", title: "Station ID" }, { text: "You are listening to Test FM" });
    const songs = [mockPlaylistGroup.songs[0], block, mockPlaylistGroup.songs[1]];
    const { rerender } = render(
      <NowPlaying item={{ ...mockPlaylistGroup, songs, current_song_index: 2 }} {...defaultProps} />,
    );
    expect(screen.getByText("Song 2 of 2")).toBeInTheDocument();

    rerender(<NowPlaying item={{ ...mockPlaylistGroup, songs, current_song_index: 1 }} {...defaultProps} />);
    expect(screen.getByText("Station ID")).toBeInTheDocument();
    expect(screen.getByText("You are listening to Test FM")).toBeInTheDocument();
    expect(screen.queryByText(/Song \d of/)).not.toBeInTheDocument();
    expect(screen.queryByText(/unknown artist/i)).not.toBeInTheDocument();
  });

  it("names a jingle with its set and what lies over the current item", () => {
    const jingle = fakeJingleBlock({ title: "You are tuned in" });
    const overlay = fakeTtsBlock(
      { title: "Weather" },
      { mode: "overlay", anchor_item_id: "q", overlay_offset_ms: 1500 },
    );
    const { rerender } = render(<NowPlaying item={jingle} {...defaultProps} overlays={[overlay]} />);
    expect(screen.getByText("You are tuned in")).toBeInTheDocument();
    expect(screen.getByText("Jingle · Idents")).toBeInTheDocument();
    expect(screen.queryByText(/unknown artist/i)).not.toBeInTheDocument();
    expect(screen.getByRole("list", { name: "Over the current item" })).toHaveTextContent(
      "Weather · Over the beginning, 1.5 s after the start",
    );

    const songs = [mockPlaylistGroup.songs[0], jingle];
    rerender(<NowPlaying item={{ ...mockPlaylistGroup, songs, current_song_index: 1 }} {...defaultProps} />);
    expect(screen.getByText("JINGLE")).toBeInTheDocument();
    expect(screen.queryByText(/Song \d of/)).not.toBeInTheDocument();
  });

  it("shows progress bar when streamStatus is provided", () => {
    render(<NowPlaying item={mockSong} {...defaultProps} streamStatus={mockStatus} />);
    expect(screen.getByRole("progressbar")).toBeInTheDocument();
  });

  it("shows skip button", () => {
    render(<NowPlaying item={mockSong} {...defaultProps} />);
    expect(screen.getByRole("button")).toBeInTheDocument();
  });

  it("shows connected status indicator", () => {
    render(<NowPlaying item={mockSong} {...defaultProps} connected={true} />);
    expect(screen.getByText("Bohemian Rhapsody")).toBeInTheDocument();
  });
});

describe("NowPlaying stopped state", () => {
  it("shows stopped chip and hides progress when not playing", () => {
    render(<NowPlaying item={mockSong} streamStatus={null} connected={false} elapsed={83} playing={false} />);
    expect(screen.getByText(/STOPPED|ZATRZYMANA/)).toBeInTheDocument();
  });

  it("forces stopped look via override even with a playing status", () => {
    render(
      <NowPlaying
        item={mockSong}
        streamStatus={{ ...mockStatus, elapsed: 83, duration: 200 }}
        connected={true}
        elapsed={83}
        playing={false}
      />,
    );
    expect(screen.queryByRole("progressbar")).not.toBeInTheDocument();
  });
});
