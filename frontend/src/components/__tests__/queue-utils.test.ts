import { describe, expect, it } from "vitest";
import {
  countSongs,
  durationBetween,
  fmt,
  fmtHms,
  groupId,
  groupItems,
  isGroupId,
  playlistIdFromGroupId,
  reorderInGroup,
  rowNumbers,
  splitQueue,
} from "@/components/queue/queue-utils";
import { fakeQueueItem, fakeStreamStatus } from "@/mocks/data";
import type { PlaylistGroup } from "@/types";
import { fakeTtsBlock } from "./fake-tts-block";

describe("fmt", () => {
  it("formats seconds as m:ss", () => {
    expect(fmt(0)).toBe("--:--");
    expect(fmt(65)).toBe("1:05");
    expect(fmt(3661)).toBe("1:01:01");
  });
});

describe("splitQueue", () => {
  it("keeps the current song when a played TTS block before it disappears", () => {
    const [first, current, next] = ["first", "current", "next"].map((id) => fakeQueueItem({ id }));
    const status = fakeStreamStatus({ queue_item_id: "current", song_index: 2 });

    expect(splitQueue([first, current, next], status)).toEqual({
      played: [first],
      nowPlaying: current,
      upcoming: [next],
    });
  });

  it("falls back to the index when the current row is unknown", () => {
    const [first, second] = ["first", "second"].map((id) => fakeQueueItem({ id }));
    const status = fakeStreamStatus({ queue_item_id: null, song_index: 1 });
    expect(splitQueue([first, second], status).nowPlaying).toBe(second);
  });
});

describe("fmtHms", () => {
  it("formats seconds as h:mm:ss", () => {
    expect(fmtHms(0)).toBe("--:--");
    expect(fmtHms(3661)).toBe("1:01:01");
    expect(fmtHms(7322)).toBe("2:02:02");
  });
});

describe("durationBetween", () => {
  it("computes duration between two times", () => {
    expect(durationBetween("09:00", "10:00")).toBe("1:00:00");
    expect(durationBetween("09:00", "09:30")).toBe("0:30:00");
  });

  it("returns 0:00 when end <= start", () => {
    expect(durationBetween("10:00", "09:00")).toBe("0:00");
  });
});

describe("groupId", () => {
  it("wraps playlist id", () => {
    expect(groupId("abc")).toBe("playlist:abc");
  });
});

describe("isGroupId", () => {
  it("detects group IDs", () => {
    expect(isGroupId("playlist:abc")).toBe(true);
    expect(isGroupId("song-1")).toBe(false);
  });
});

describe("playlistIdFromGroupId", () => {
  it("extracts playlist id", () => {
    expect(playlistIdFromGroupId("playlist:abc")).toBe("abc");
  });
});

describe("groupItems", () => {
  it("groups consecutive songs from same playlist", () => {
    const items = [
      {
        id: "1",
        origin_playlist_id: "p1",
        playlist_name: "P1",
        duration: 100,
        song_id: "s1",
        title: "A",
        artist: "",
        album: "",
        has_cover: false,
        is_auto_dj: false,
        kind: "song" as const,
        tts: null,
        jingle: null,
      },
      {
        id: "2",
        origin_playlist_id: "p1",
        playlist_name: "P1",
        duration: 200,
        song_id: "s2",
        title: "B",
        artist: "",
        album: "",
        has_cover: false,
        is_auto_dj: false,
        kind: "song" as const,
        tts: null,
        jingle: null,
      },
      {
        id: "3",
        origin_playlist_id: null,
        playlist_name: null,
        duration: 150,
        song_id: "s3",
        title: "C",
        artist: "",
        album: "",
        has_cover: false,
        is_auto_dj: false,
        kind: "song" as const,
        tts: null,
        jingle: null,
      },
    ] as any;

    const result = groupItems(items);
    expect(result).toHaveLength(2);
    expect(result[0]).toHaveProperty("playlist_id", "p1");
    expect((result[0] as any).songs).toHaveLength(2);
    expect(result[1]).toHaveProperty("id", "3");
  });

  it("handles empty list", () => {
    expect(groupItems([])).toEqual([]);
  });
});

describe("TTS blocks", () => {
  const fromPlaylist = { origin_playlist_id: "p1", playlist_name: "P1" };

  it("stay in their playlist group, add to its duration and are not counted as songs", () => {
    const rows = groupItems([
      fakeQueueItem({ id: "a", duration: 100, ...fromPlaylist }),
      fakeTtsBlock({ id: "t", ...fromPlaylist }),
      fakeQueueItem({ id: "b", duration: 200, ...fromPlaylist }),
      fakeTtsBlock({ id: "between" }),
      fakeQueueItem({ id: "c" }),
    ]);

    expect(rows).toHaveLength(3);
    const group = rows[0] as PlaylistGroup;
    expect(group.songs.map((s) => s.id)).toEqual(["a", "t", "b"]);
    expect(group.total_duration).toBe(310);
    expect(countSongs(group.songs)).toBe(2);
    expect(rowNumbers(rows)).toEqual([1, null, 2]);
  });

  it("do not leave an empty playlist behind once its last song is on air", () => {
    const rows = groupItems([fakeTtsBlock({ id: "t", ...fromPlaylist }), fakeQueueItem({ id: "a" })]);
    expect(rows.map((row) => "id" in row && row.id)).toEqual(["t", "a"]);
  });

  it("travel with their song when it is dragged inside a group", () => {
    const items = [
      fakeTtsBlock({ id: "a-after" }, { rule_id: "r1", anchor_item_id: "on-air", placement: "after" }),
      fakeQueueItem({ id: "b" }),
      fakeTtsBlock({ id: "c-before" }, { rule_id: "r1", anchor_item_id: "c" }),
      fakeQueueItem({ id: "c" }),
    ];
    expect(reorderInGroup(items, "c", "b")?.map((s) => s.id)).toEqual(["a-after", "c-before", "c", "b"]);
  });
});
