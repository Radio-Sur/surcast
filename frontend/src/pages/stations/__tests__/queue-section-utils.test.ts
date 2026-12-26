import { describe, expect, it } from "vitest";
import { fakeTtsBlock } from "@/components/__tests__/fake-tts-block";
import { groupId } from "@/components/queue";
import { fakeQueueItem } from "@/mocks/data";
import { getDropTargetIndex, moveInQueue } from "@/pages/stations/queue-section-utils";
import type { QueueItem } from "@/types";

const song = (id: string, playlist: string | null = null) => fakeQueueItem({ id, origin_playlist_id: playlist });
const glued = (id: string, anchor: string, placement: "before" | "after", playlist: string | null = null) =>
  fakeTtsBlock({ id, origin_playlist_id: playlist }, { rule_id: "r1", anchor_item_id: anchor, placement });
const ids = (items: QueueItem[] | null) => items?.map((item) => item.id);
const dropOn = (overId: string) => (rest: QueueItem[]) => getDropTargetIndex(overId, rest, null);

describe("moveInQueue", () => {
  it("carries glued blocks with a dragged song and never splits another song from its blocks", () => {
    const upcoming = [
      glued("a-before", "a", "before"),
      song("a"),
      glued("a-after", "a", "after"),
      song("b"),
      glued("c-before", "c", "before"),
      song("c"),
      glued("c-after", "c", "after"),
    ];
    expect(ids(moveInQueue(upcoming, "c", dropOn("a")))).toEqual([
      "c-before",
      "c",
      "c-after",
      "a-before",
      "a",
      "a-after",
      "b",
    ]);
  });

  it("moves a manual block on its own", () => {
    const upcoming = [song("a"), song("b"), fakeTtsBlock({ id: "manual" })];
    expect(ids(moveInQueue(upcoming, "manual", dropOn("b")))).toEqual(["a", "manual", "b"]);
  });

  it("keeps blocks of the song on air first", () => {
    const upcoming = [glued("on-air-after", "on-air", "after"), song("a"), song("b")];
    expect(ids(moveInQueue(upcoming, "b", () => 0))).toEqual(["on-air-after", "b", "a"]);
  });

  it("moves a playlist group with all its blocks", () => {
    const upcoming = [song("a"), glued("p1-before", "p1", "before", "p"), song("p1", "p"), song("p2", "p")];
    expect(ids(moveInQueue(upcoming, groupId("p"), dropOn("a")))).toEqual(["p1-before", "p1", "p2", "a"]);
  });
});
