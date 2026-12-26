import type { TtsPlacement } from "./tts";

/** Jingle part of a queue item (`kind: "jingle"`). */
export interface QueueJingle {
  jingle_id: string;
  set_id: string;
  set_name: string;
  rule_id: string | null;
  anchor_item_id: string | null;
  placement: TtsPlacement;
}
