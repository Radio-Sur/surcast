import { fakeQueueItem, INSERTED } from "@/mocks/data";
import type { QueueItem } from "@/types";
import type { QueueTts } from "@/types/tts";

export function fakeTtsBlock(overrides: Partial<QueueItem> = {}, tts: Partial<QueueTts> = {}): QueueItem {
  return fakeQueueItem({
    kind: "tts",
    song_id: null,
    title: "Announcement",
    artist: "",
    album: "",
    duration: 10,
    tts: {
      ...INSERTED,
      template_id: "t1",
      rule_id: null,
      anchor_item_id: null,
      placement: "before",
      ad_break: false,
      status: "ready",
      text: "Coming up next",
      provider: "edge",
      error: null,
      ...tts,
    },
    ...overrides,
  });
}
