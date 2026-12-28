import { describe, expect, it } from "vitest";
import {
  countSongs,
  displayOrder,
  durationBetween,
  fmt,
  fmtHms,
  groupId,
  groupItems,
  isGroupId,
  isPinned,
  playingTime,
  playlistIdFromGroupId,
  queueUnits,
  reorderInGroup,
  rowNumbers,
  splitQueue,
} from "@/components/queue/queue-utils";
import { fakeQueueItem, fakeStreamStatus } from "@/mocks/data";
import type { PlaylistGroup } from "@/types";
import { fakeJingleBlock } from "./fake-jingle-block";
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
        artists: [],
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
        artists: [],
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
        artists: [],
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

describe("overlays", () => {
  const ids = (items: { id: string }[]) => items.map((item) => item.id);
  const over = (id: string, anchor: string | null, jingle: Parameters<typeof fakeJingleBlock>[1] = {}) =>
    fakeJingleBlock({ id }, { mode: "overlay", anchor_item_id: anchor, ...jingle });

  it("take no time and no number in the queue", () => {
    const items = [
      fakeQueueItem({ id: "a", duration: 100 }),
      over("o", "a"),
      fakeJingleBlock({ id: "j", duration: 5 }),
    ];
    expect(playingTime(items)).toBe(105);
    expect(rowNumbers(items)).toEqual([1, null, null]);
  });

  it("take only the time the next item waits when they lie over two items", () => {
    const leads = { mode: "bridge" as const, lead_in_ms: 5000, lead_out_ms: 10_000 };
    const bridge = (id: string, duration: number) =>
      fakeJingleBlock({ id, duration }, { ...leads, anchor_item_id: "a", placement: "after", overlay_target: "block" });
    const [a, b] = [fakeQueueItem({ id: "a", duration: 100 }), fakeQueueItem({ id: "b", duration: 50 })];
    const items = [a, bridge("long", 22), b];
    expect(playingTime(items)).toBe(157);
    expect(playingTime([a, bridge("short", 12), b])).toBe(150);
    expect(rowNumbers(items)).toEqual([1, null, 2]);
    expect(ids(displayOrder([items[1], a, b]))).toEqual(["a", "long", "b"]);
  });

  it("are shown below the row they lie over, wherever they are in the queue", () => {
    const items = [
      over("over-start", "a"),
      fakeQueueItem({ id: "a" }),
      over("over-end", "a", { placement: "after" }),
      fakeQueueItem({ id: "b" }),
    ];
    expect(ids(displayOrder(items))).toEqual(["a", "over-start", "over-end", "b"]);
  });

  it("find the block beside their song, or fall back to the song", () => {
    const target = { rule_id: "r", overlay_target: "block" as const };
    const items = [
      over("speech", "a", target),
      fakeJingleBlock({ id: "bed" }, { rule_id: "r2", anchor_item_id: "a" }),
      fakeQueueItem({ id: "a" }),
      over("alone", "a", { ...target, placement: "after" }),
      fakeQueueItem({ id: "b" }),
    ];
    expect(ids(displayOrder([items[1], items[0], ...items.slice(2)]))).toEqual(["bed", "speech", "a", "alone", "b"]);
  });

  it("an ad break moves with its song and is never split", () => {
    const place = (anchor: string) => ({ ad_break: true, anchor_item_id: anchor, placement: "after" as const });
    const [a, b] = [fakeQueueItem({ id: "a" }), fakeQueueItem({ id: "b" })];
    const items = [
      fakeTtsBlock({ id: "late" }, place("gone")),
      a,
      fakeJingleBlock({ id: "one" }, place("a")),
      fakeTtsBlock({ id: "two" }, place("a")),
      b,
    ];
    const pinned = queueUnits(items).filter(isPinned);
    expect(pinned.map((unit) => unit.item.id)).toEqual(["late"]);
    expect(ids(reorderInGroup(items, "b", "a") ?? [])).toEqual(["late", "b", "a", "one", "two"]);
    expect(ids(reorderInGroup(items, "a", "b") ?? [])).toEqual(["late", "b", "a", "one", "two"]);
  });

  it("move with a block that is glued to a song itself, but not without their row", () => {
    const items = [
      over("on-air", "current"),
      over("now", null),
      fakeQueueItem({ id: "a" }),
      fakeJingleBlock({ id: "bed" }, { rule_id: "r", anchor_item_id: "b" }),
      over("speech", "bed", { placement: "after" }),
      fakeQueueItem({ id: "b" }),
    ];
    const units = queueUnits(items);
    expect(units.filter(isPinned).map((unit) => unit.item.id)).toEqual(["on-air", "now"]);
    expect(ids(units[units.length - 1].before)).toEqual(["bed", "speech"]);
    expect(ids(reorderInGroup(items, "b", "a") ?? [])).toEqual(["on-air", "now", "bed", "speech", "b", "a"]);
  });
});
