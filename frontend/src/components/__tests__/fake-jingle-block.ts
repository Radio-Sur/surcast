import { fakeQueueItem, INSERTED } from "@/mocks/data";
import type { QueueItem } from "@/types";
import type { QueueJingle } from "@/types/jingles";

export function fakeJingleBlock(overrides: Partial<QueueItem> = {}, jingle: Partial<QueueJingle> = {}): QueueItem {
  return fakeQueueItem({
    kind: "jingle",
    song_id: null,
    title: "Station ident",
    artist: "",
    album: "",
    duration: 5,
    jingle: {
      ...INSERTED,
      jingle_id: "j1",
      set_id: "set-1",
      set_name: "Idents",
      rule_id: null,
      anchor_item_id: null,
      placement: "before",
      ad_break: false,
      campaign: null,
      ...jingle,
    },
    ...overrides,
  });
}
