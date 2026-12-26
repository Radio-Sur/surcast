import {
  isGroupId,
  isPinned,
  playlistIdFromGroupId,
  QUEUE_END,
  type QueueUnit,
  queueUnits,
  unitItems,
} from "@/components/queue";
import { UPCOMING_KEY_PREFIX } from "@/lib/constants";
import type { QueueItem } from "@/types";

export const UPCOMING_KEY = UPCOMING_KEY_PREFIX;

/**
 * Upcoming items after moving a song, a manual TTS block or a playlist group.
 * Glued blocks travel with their song, and blocks glued to the song on air
 * stay first. `findTarget` receives the remaining rows without glued blocks
 * and returns the index to insert at, or -1 to give up.
 */
export function moveInQueue(
  upcoming: QueueItem[],
  activeId: string,
  findTarget: (rest: QueueItem[]) => number,
): QueueItem[] | null {
  const playlistId = isGroupId(activeId) ? playlistIdFromGroupId(activeId) : null;
  const moving: QueueUnit[] = [];
  const rest: QueueUnit[] = [];
  let pinned = 0;
  for (const unit of queueUnits(upcoming)) {
    if (isPinned(unit)) {
      pinned++;
      rest.push(unit);
    } else if (playlistId ? unit.item.origin_playlist_id === playlistId : unit.item.id === activeId) {
      moving.push(unit);
    } else {
      rest.push(unit);
    }
  }
  if (moving.length === 0) return null;
  const target = findTarget(rest.map((unit) => unit.item));
  if (target === -1) return null;
  rest.splice(Math.max(target, pinned), 0, ...moving);
  return rest.flatMap(unitItems);
}

export function getDropTargetIndex(overId: string, items: QueueItem[], pointerY: number | null): number {
  if (overId === QUEUE_END) return items.length;
  if (isGroupId(overId)) {
    const gId = playlistIdFromGroupId(overId);
    const groupSongs = items.filter((s) => s.origin_playlist_id === gId);
    if (groupSongs.length === 0) return -1;
    const first = items.indexOf(groupSongs[0]);
    const last = items.indexOf(groupSongs[groupSongs.length - 1]);
    const el = document.querySelector(`[data-group-id="${gId}"]`);
    let before = true;
    if (pointerY !== null && el) {
      const r = el.getBoundingClientRect();
      before = pointerY <= r.top + r.height / 2;
    }
    return before ? first : last + 1;
  }
  const targetSong = items.find((s) => s.id === overId);
  if (!targetSong) return -1;
  if (targetSong.origin_playlist_id) {
    const groupSongs = items.filter((s) => s.origin_playlist_id === targetSong.origin_playlist_id);
    if (groupSongs.length > 0) {
      const el = document.querySelector(`[data-group-id="${targetSong.origin_playlist_id}"]`);
      let before = true;
      if (pointerY !== null && el) {
        const r = el.getBoundingClientRect();
        before = pointerY <= r.top + r.height / 2;
      }
      if (before) return items.indexOf(groupSongs[0]);
      return items.indexOf(groupSongs[groupSongs.length - 1]) + 1;
    }
  }
  return items.indexOf(targetSong);
}
