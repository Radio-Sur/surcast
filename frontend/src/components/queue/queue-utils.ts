import { arrayMove } from "@dnd-kit/sortable";
import { isPlaylistGroup, type PlaylistGroup, type QueueItem, type StreamStatus } from "@/types";

const PLAYLIST_PREFIX = "playlist:";
const DURATION_UNKNOWN = "--:--";

export function fmtHms(sec: number) {
  if (sec <= 0) return DURATION_UNKNOWN;
  const h = Math.floor(sec / 3600);
  const m = Math.floor((sec % 3600) / 60);
  const s = sec % 60;
  return `${h}:${m.toString().padStart(2, "0")}:${s.toString().padStart(2, "0")}`;
}

export function fmt(sec: number) {
  if (sec <= 0) return DURATION_UNKNOWN;
  if (sec >= 3600) return fmtHms(sec);
  const m = Math.floor(sec / 60);
  const s = sec % 60;
  return `${m}:${s.toString().padStart(2, "0")}`;
}

export function durationBetween(start: string, end: string) {
  const [sh, sm] = start.split(":").map(Number);
  const [eh, em] = end.split(":").map(Number);
  const totalMin = eh * 60 + em - (sh * 60 + sm);
  if (totalMin <= 0) return "0:00";
  const h = Math.floor(totalMin / 60);
  const m = totalMin % 60;
  return `${h}:${m.toString().padStart(2, "0")}:00`;
}

/**
 * Splits the queue around the current row. Queue and status arrive in separate
 * messages, so `song_index` may still count rows that are gone.
 */
export function splitQueue(queue: QueueItem[], status: StreamStatus | null) {
  if (!status || queue.length === 0) return { played: [], nowPlaying: null, upcoming: queue };
  const index = queue.findIndex((item) => item.id === status.queue_item_id);
  const current = index >= 0 ? index : status.song_index % queue.length;
  return { played: queue.slice(0, current), nowPlaying: queue[current], upcoming: queue.slice(current + 1) };
}

export function computeGroupEndsAt(
  group: PlaylistGroup,
  nowPlaying: QueueItem | null,
  upcoming: QueueItem[],
  elapsed: number,
): string | null {
  if (!nowPlaying) return null;

  const remainingCurrent = Math.max(0, nowPlaying.duration - elapsed);

  const firstSongIdx = upcoming.findIndex((s) => s.origin_playlist_id === group.playlist_id);
  const precedingUpcomingDuration =
    firstSongIdx >= 0 ? upcoming.slice(0, firstSongIdx).reduce((sum, s) => sum + s.duration, 0) : 0;

  const isNowPlayingGroup = group.playlist_id === nowPlaying.origin_playlist_id && group.current_song_index != null;
  const startIdx = isNowPlayingGroup ? group.current_song_index! + 1 : 0;
  const groupRemainingDuration = group.songs.slice(startIdx).reduce((sum, s) => sum + s.duration, 0);

  const totalDuration = remainingCurrent + precedingUpcomingDuration + groupRemainingDuration;

  const now = new Date();
  now.setSeconds(now.getSeconds() + totalDuration);
  const h = now.getHours().toString().padStart(2, "0");
  const m = now.getMinutes().toString().padStart(2, "0");
  return `${h}:${m}`;
}

export function groupItems(items: QueueItem[]): (QueueItem | PlaylistGroup)[] {
  const groups: (QueueItem | PlaylistGroup)[] = [];
  let i = 0;
  while (i < items.length) {
    const item = items[i];
    if (item.origin_playlist_id) {
      const groupSongs: QueueItem[] = [item];
      while (i + 1 < items.length && items[i + 1].origin_playlist_id === item.origin_playlist_id) {
        groupSongs.push(items[i + 1]);
        i++;
      }
      // What follows the last song of a playlist outlives it in the queue.
      if (!groupSongs.some((s) => s.kind === "song")) {
        groups.push(...groupSongs);
        i++;
        continue;
      }
      groups.push({
        kind: "playlist_group",
        playlist_id: item.origin_playlist_id,
        playlist_name: item.playlist_name || "Unknown playlist",
        songs: groupSongs,
        total_duration: groupSongs.reduce((sum, s) => sum + s.duration, 0),
        current_song_index: 0,
      });
    } else {
      groups.push(item);
    }
    i++;
  }
  return groups;
}

/** TTS blocks sit between songs but are not counted as songs. */
export function countSongs(items: QueueItem[]) {
  return items.reduce((count, item) => (item.kind === "song" ? count + 1 : count), 0);
}

/** Row numbers of a grouped queue; TTS blocks get `null`. */
export function rowNumbers(rows: (QueueItem | PlaylistGroup)[]): (number | null)[] {
  let last = 0;
  return rows.map((row) => {
    if (!isPlaylistGroup(row) && row.kind === "tts") return null;
    last++;
    return last;
  });
}

/** The song an automatic block is glued to; `null` for songs and manual blocks. */
export function gluedTo(item: QueueItem): string | null {
  return item.tts?.rule_id ? item.tts.anchor_item_id : null;
}

/** A song or a manual block, moved together with the blocks glued to it. */
export interface QueueUnit {
  item: QueueItem;
  before: QueueItem[];
  after: QueueItem[];
}

/**
 * Splits items into units. A glued block whose song is not among them (it is
 * on air already) forms a unit of its own, which must stay where it is.
 */
export function queueUnits(items: QueueItem[]): QueueUnit[] {
  const units = new Map<string, QueueUnit>();
  for (const item of items) {
    if (!gluedTo(item)) units.set(item.id, { item, before: [], after: [] });
  }
  const result: QueueUnit[] = [];
  for (const item of items) {
    const anchor = gluedTo(item);
    const unit = units.get(anchor ?? item.id);
    if (!unit) result.push({ item, before: [], after: [] });
    else if (!anchor) result.push(unit);
    else if (item.tts?.placement === "before") unit.before.push(item);
    else unit.after.push(item);
  }
  return result;
}

export function isPinned(unit: QueueUnit) {
  return gluedTo(unit.item) !== null;
}

export function unitItems(unit: QueueUnit): QueueItem[] {
  return [...unit.before, unit.item, ...unit.after];
}

/** Item order after one row of a playlist group was dropped onto another. */
export function reorderInGroup(items: QueueItem[], activeId: string, overId: string): QueueItem[] | null {
  const units = queueUnits(items);
  const from = units.findIndex((unit) => unit.item.id === activeId);
  const to = units.findIndex((unit) => unit.item.id === overId);
  if (from === -1 || to === -1) return null;
  return arrayMove(units, from, to).flatMap(unitItems);
}

export function groupId(p: string) {
  return `${PLAYLIST_PREFIX}${p}`;
}

export function isGroupId(id: string) {
  return id.startsWith(PLAYLIST_PREFIX);
}

export function playlistIdFromGroupId(id: string) {
  return id.slice(PLAYLIST_PREFIX.length);
}
