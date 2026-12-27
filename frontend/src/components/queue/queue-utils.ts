import { arrayMove } from "@dnd-kit/sortable";
import type { TFunction } from "i18next";
import { isPlaylistGroup, type PlaylistGroup, type QueueItem, type StreamStatus } from "@/types";
import type { QueueBlock } from "@/types/blocks";
import type { QueueJingle } from "@/types/jingles";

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

/** The speech or jingle of a row; `null` for songs. */
export function blockOf(item: QueueItem): QueueBlock | null {
  return item.tts ?? item.jingle;
}

/** Where a jingle comes from: its set, or the campaign of a spot. */
export function describeJingle(t: TFunction, jingle: QueueJingle | null) {
  return jingle?.campaign
    ? t("campaigns:queue_details", { advertiser: jingle.campaign.advertiser, campaign: jingle.set_name })
    : t("jingles:queue_details", { set: jingle?.set_name });
}

/** Overlays and bridges lie over other rows and take no turn of their own. */
export function isOverlay(item: QueueItem) {
  const mode = blockOf(item)?.mode;
  return mode === "overlay" || mode === "bridge";
}

/** How long the items play one after another, in seconds. The item behind a long bridge waits for it. */
export function playingTime(items: QueueItem[]) {
  return items.reduce((sum, item) => {
    if (!isOverlay(item)) return sum + item.duration;
    const block = blockOf(item);
    if (block?.mode !== "bridge") return sum;
    return sum + Math.max(Math.ceil(item.duration - (block.lead_in_ms + block.lead_out_ms) / 1000), 0);
  }, 0);
}

/**
 * The row an overlay lies over, following its anchor; `null` when it is not
 * among the items. Mirrors how the backend finds a block beside a song.
 */
export function rowBelow(overlay: QueueItem, items: QueueItem[]): QueueItem | null {
  const block = blockOf(overlay);
  const index = items.findIndex((item) => item.id === block?.anchor_item_id);
  if (!block || index === -1) return null;
  const anchor = items[index];
  if (isOverlay(anchor)) return rowBelow(anchor, items);
  if (block.mode === "overlay" && block.overlay_target === "block" && anchor.kind === "song") {
    const step = block.placement === "before" ? -1 : 1;
    for (let i = index + step; items[i] && items[i].kind !== "song"; i += step) {
      if (!isOverlay(items[i])) return items[i];
    }
  }
  return anchor;
}

/** The items as they are shown: every overlay directly below the row it lies over. */
export function displayOrder(items: QueueItem[]): QueueItem[] {
  const overlays = new Map<string, QueueItem[]>();
  const placed = new Set<string>();
  for (const item of items) {
    const below = isOverlay(item) ? rowBelow(item, items) : null;
    if (!below) continue;
    placed.add(item.id);
    overlays.set(below.id, [...(overlays.get(below.id) ?? []), item]);
  }
  if (placed.size === 0) return items;
  return items.flatMap((item) => (placed.has(item.id) ? [] : [item, ...(overlays.get(item.id) ?? [])]));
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
  const precedingUpcomingDuration = firstSongIdx >= 0 ? playingTime(upcoming.slice(0, firstSongIdx)) : 0;

  const isNowPlayingGroup = group.playlist_id === nowPlaying.origin_playlist_id && group.current_song_index != null;
  const startIdx = isNowPlayingGroup ? group.current_song_index! + 1 : 0;
  const groupRemainingDuration = playingTime(group.songs.slice(startIdx));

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
        total_duration: playingTime(groupSongs),
        current_song_index: 0,
      });
    } else {
      groups.push(item);
    }
    i++;
  }
  return groups;
}

/** Speech and jingles sit between songs but are not counted as songs. */
export function countSongs(items: QueueItem[]) {
  return items.reduce((count, item) => (item.kind === "song" ? count + 1 : count), 0);
}

/** Row numbers of a grouped queue; speech and jingles get `null`. */
export function rowNumbers(rows: (QueueItem | PlaylistGroup)[]): (number | null)[] {
  let last = 0;
  return rows.map((row) => {
    if (!isPlaylistGroup(row) && row.kind !== "song") return null;
    last++;
    return last;
  });
}

/**
 * The row a block of a rule, a row of an ad break or an overlay is glued to; `null` for songs and blocks added by hand.
 */
export function gluedTo(item: QueueItem): string | null {
  const block = blockOf(item);
  return block && (block.rule_id || block.mode === "overlay" || item.jingle?.ad_break) ? block.anchor_item_id : null;
}

/**
 * Whether a row cannot be moved by itself. An overlay without an anchor belongs to what is on air, and an ad break
 * keeps together.
 */
export function isAttached(item: QueueItem) {
  return gluedTo(item) !== null || isOverlay(item) || !!item.jingle?.ad_break;
}

/** A song or a block added by hand, moved together with the blocks glued to it. */
export interface QueueUnit {
  item: QueueItem;
  before: QueueItem[];
  after: QueueItem[];
}

/**
 * Splits items into units. An attached block whose row is not among them (it
 * is on air already) forms a unit of its own, which must stay where it is.
 */
export function queueUnits(items: QueueItem[]): QueueUnit[] {
  const byId = new Map(items.map((item) => [item.id, item]));
  const units = new Map<string, QueueUnit>();
  for (const item of items) {
    if (!isAttached(item)) units.set(item.id, { item, before: [], after: [] });
  }
  const result: QueueUnit[] = [];
  for (const item of items) {
    let root = item;
    let side = null;
    // An overlay may lie over a block that is glued to a song itself.
    for (let next = byId.get(gluedTo(root) ?? ""); next; next = byId.get(gluedTo(root) ?? "")) {
      side = blockOf(root)?.placement;
      root = next;
    }
    const unit = units.get(root.id);
    if (!unit) result.push({ item, before: [], after: [] });
    else if (root === item) result.push(unit);
    else if (side === "before") unit.before.push(item);
    else unit.after.push(item);
  }
  return result;
}

export function isPinned(unit: QueueUnit) {
  return isAttached(unit.item);
}

export function unitItems(unit: QueueUnit): QueueItem[] {
  return [...unit.before, unit.item, ...unit.after];
}

/** The rows to show above and below the item of a unit. */
export function rowsAround(unit: QueueUnit) {
  const rows = displayOrder(unitItems(unit));
  const index = rows.indexOf(unit.item);
  return { before: rows.slice(0, index), after: rows.slice(index + 1) };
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
