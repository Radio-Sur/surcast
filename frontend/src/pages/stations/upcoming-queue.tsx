import {
  closestCenter,
  DndContext,
  type DragEndEvent,
  KeyboardSensor,
  PointerSensor,
  useSensor,
  useSensors,
} from "@dnd-kit/core";
import { SortableContext, sortableKeyboardCoordinates, verticalListSortingStrategy } from "@dnd-kit/sortable";
import Delete from "@mui/icons-material/Delete";
import ExpandLess from "@mui/icons-material/ExpandLess";
import ExpandMore from "@mui/icons-material/ExpandMore";
import Box from "@mui/material/Box";
import Collapse from "@mui/material/Collapse";
import IconButton from "@mui/material/IconButton";
import Typography from "@mui/material/Typography";
import { useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import {
  computeGroupEndsAt,
  countSongs,
  fmt,
  gluedTo,
  groupId,
  groupItems,
  isPinned,
  QUEUE_END,
  queueUnits,
  rowNumbers,
} from "@/components/queue";
import { DraggablePlaylistGroup } from "@/components/queue/draggable-playlist-group";
import { PlaylistGroupCard } from "@/components/queue/playlist-group-card";
import { QueueCover } from "@/components/queue/queue-cover";
import { QueueEndSentinel } from "@/components/queue/queue-end-sentinel";
import { QueueRow } from "@/components/queue/queue-row";
import { SortableTtsBlockRow, TtsBlockRow } from "@/components/queue/tts-block-row";
import { isPlaylistGroup, type PlaylistGroup, type QueueItem } from "@/types";
import type { TtsPlacement } from "@/types/tts";
import { getDropTargetIndex, moveInQueue, UPCOMING_KEY } from "./queue-section-utils";

export function UpcomingQueue({
  stationId,
  queueSections,
  selectedIds,
  reordering,
  readOnly = false,
  onReorder,
  onInsertTts,
  removePlaylistFromQueue,
  handleRemoveFromQueue,
  handleMoveToTop,
  handleToggleSelect,
}: {
  stationId: string;
  queueSections: { played: QueueItem[]; nowPlaying: QueueItem | null; upcoming: QueueItem[] };
  selectedIds: Set<string>;
  reordering: boolean;
  readOnly?: boolean;
  onReorder: (upcoming: QueueItem[]) => void;
  onInsertTts?: (song: QueueItem, placement: TtsPlacement) => void;
  removePlaylistFromQueue: {
    isPending: boolean;
    mutate: (playlistId: string, options?: { onError?: (err: unknown) => void }) => void;
  };
  handleRemoveFromQueue: (itemId: string) => void;
  handleMoveToTop: (itemId: string) => void;
  handleToggleSelect: (id: string) => void;
}) {
  const { t } = useTranslation();
  const [upcomingOpen, setUpcomingOpen] = useState(
    () => localStorage.getItem(`${UPCOMING_KEY}${stationId}`) !== "false",
  );

  const upcoming = queueSections.upcoming;
  const fixed = reordering || readOnly;
  const upcomingGroups = useMemo(() => groupItems(upcoming), [upcoming]);
  const numbers = useMemo(() => rowNumbers(upcomingGroups), [upcomingGroups]);
  const units = useMemo(
    () =>
      new Map(
        queueUnits(upcomingGroups.filter((g): g is QueueItem => !isPlaylistGroup(g))).map((unit) => [
          unit.item.id,
          unit,
        ]),
      ),
    [upcomingGroups],
  );

  const dndItemIds = useMemo(() => {
    const ids = new Set<string>();
    for (const g of upcomingGroups) {
      if (isPlaylistGroup(g)) ids.add(groupId(g.playlist_id));
      else if (!gluedTo(g)) ids.add(g.id);
    }
    return [...ids, QUEUE_END];
  }, [upcomingGroups]);

  const sensors = useSensors(
    useSensor(PointerSensor, { activationConstraint: { distance: 5 } }),
    useSensor(KeyboardSensor, { coordinateGetter: sortableKeyboardCoordinates }),
  );

  const handleReorderInGroup = (group: PlaylistGroup, reordered: QueueItem[]) => {
    const ids = new Set(group.songs.map((s) => s.id));
    let next = 0;
    onReorder(upcoming.map((item) => (ids.has(item.id) ? reordered[next++] : item)));
  };

  const handleDragEnd = (event: DragEndEvent) => {
    const { active, over } = event;
    if (!over || active.id === over.id) return;
    const activeId = active.id as string;
    if (activeId === QUEUE_END) return;
    const pointerY = (() => {
      const ae = event.activatorEvent;
      if (ae instanceof MouseEvent) return ae.clientY;
      if (ae instanceof TouchEvent) return ae.changedTouches[0]?.clientY ?? null;
      return null;
    })();
    const reordered = moveInQueue(upcoming, activeId, (rest) => getDropTargetIndex(over.id as string, rest, pointerY));
    if (reordered) onReorder(reordered);
  };

  const renderGlued = (block: QueueItem) => (
    <TtsBlockRow key={block.id} block={block} glued onDelete={handleRemoveFromQueue} />
  );

  const renderItem = (g: PlaylistGroup | QueueItem, gi: number) => {
    if (isPlaylistGroup(g)) {
      const endsAt = computeGroupEndsAt(g, queueSections.nowPlaying, upcoming, 0);
      if (readOnly) {
        return (
          <PlaylistGroupCard
            key={g.playlist_id}
            group={g}
            readOnly
            endsAt={endsAt}
            playlistNumber={numbers[gi] ?? undefined}
          />
        );
      }
      return reordering ? (
        <PlaylistGroupCard
          key={g.playlist_id}
          group={g}
          endsAt={endsAt}
          playlistNumber={numbers[gi] ?? undefined}
          selectedSongIds={selectedIds}
          onToggleSelectSong={handleToggleSelect}
          onDeleteSong={handleRemoveFromQueue}
          onRemovePlaylist={() =>
            removePlaylistFromQueue.mutate(g.playlist_id, {
              onError: (err) => {
                console.error("Failed to remove playlist from queue", err);
              },
            })
          }
        />
      ) : (
        <DraggablePlaylistGroup
          key={g.playlist_id}
          group={g}
          id={groupId(g.playlist_id)}
          playlistNumber={numbers[gi] ?? undefined}
          selected={selectedIds.has(groupId(g.playlist_id))}
          onToggleSelect={() => handleToggleSelect(groupId(g.playlist_id))}
          selectedSongIds={selectedIds}
          onToggleSelectSong={handleToggleSelect}
          onDeleteSong={handleRemoveFromQueue}
          onReorderInGroup={(items) => handleReorderInGroup(g, items)}
          onInsertTts={onInsertTts}
          onRemovePlaylist={() =>
            removePlaylistFromQueue.mutate(g.playlist_id, {
              onError: (err) => {
                console.error("Failed to remove playlist from queue", err);
              },
            })
          }
          onMoveToTop={() => handleMoveToTop(groupId(g.playlist_id))}
          endsAt={endsAt}
        />
      );
    }
    const number = numbers[gi];
    if (fixed) {
      if (number === null) {
        return <TtsBlockRow key={g.id} block={g} onDelete={readOnly ? undefined : handleRemoveFromQueue} />;
      }
      return (
        <Box key={g.id} sx={{ display: "flex", alignItems: "center", gap: 1, p: "6px 10px", borderRadius: 2 }}>
          <Typography variant="body2" sx={{ minWidth: 24, textAlign: "right", color: "text.secondary" }}>
            {number}
          </Typography>
          <Box
            sx={{
              flex: 1,
              minWidth: 0,
              ml: { xs: 0, sm: 3 },
              display: "flex",
              alignItems: "center",
              gap: { xs: 0.75, sm: 1.5 },
            }}
          >
            <QueueCover item={g} />
            <Box sx={{ flex: 1, minWidth: 0 }}>
              <Typography variant="body2" noWrap sx={{ fontWeight: 500 }}>
                {g.title}
              </Typography>
              <Typography variant="caption" component="div" noWrap color="text.secondary">
                {g.artist || "Unknown artist"}
                {g.album ? ` · ${g.album}` : ""}
              </Typography>
            </Box>
          </Box>
          <Typography variant="caption" color="text.secondary" sx={{ flexShrink: 0 }}>
            {g.duration > 0 ? fmt(g.duration) : "--:--"}
          </Typography>
          {!readOnly && (
            <IconButton
              size="small"
              onClick={(e) => {
                e.stopPropagation();
                handleRemoveFromQueue(g.id);
              }}
              sx={{ color: "error.main" }}
            >
              <Delete fontSize="small" />
            </IconButton>
          )}
        </Box>
      );
    }
    const unit = units.get(g.id);
    // Rendered inside the row of the song it is glued to.
    if (!unit) return null;
    if (isPinned(unit)) return renderGlued(g);
    if (number === null) {
      return (
        <SortableTtsBlockRow
          key={g.id}
          block={g}
          selected={selectedIds.has(g.id)}
          onToggleSelect={() => handleToggleSelect(g.id)}
          onDelete={handleRemoveFromQueue}
        />
      );
    }
    return (
      <QueueRow
        key={g.id}
        song={g}
        index={number - 1}
        selected={selectedIds.has(g.id)}
        onToggleSelect={() => handleToggleSelect(g.id)}
        onDelete={() => handleRemoveFromQueue(g.id)}
        onMoveToTop={() => handleMoveToTop(g.id)}
        onInsertTts={onInsertTts}
        before={unit.before.map(renderGlued)}
        after={unit.after.map(renderGlued)}
      />
    );
  };

  const content = fixed ? (
    <Box sx={{ display: "flex", flexDirection: "column", gap: 0.5 }}>
      {upcomingGroups.map((g, gi) => renderItem(g, gi))}
    </Box>
  ) : (
    <DndContext sensors={sensors} collisionDetection={closestCenter} onDragEnd={handleDragEnd}>
      <SortableContext items={dndItemIds} strategy={verticalListSortingStrategy}>
        <Box sx={{ display: "flex", flexDirection: "column", gap: 0.5 }}>
          {upcomingGroups.map((g, gi) => renderItem(g, gi))}
          <QueueEndSentinel />
        </Box>
      </SortableContext>
    </DndContext>
  );
  return (
    <Box sx={{ mb: 2 }}>
      <Box
        onClick={() => setUpcomingOpen(!upcomingOpen)}
        sx={{ display: "flex", alignItems: "center", gap: 0.5, cursor: "pointer", px: 1, mb: 0.5 }}
      >
        {upcomingOpen ? <ExpandLess fontSize="small" /> : <ExpandMore fontSize="small" />}
        <Typography variant="caption" color="text.secondary" sx={{ fontWeight: 600 }}>
          {t("stations:queue_upcoming", { count: countSongs(upcoming) })}
        </Typography>
      </Box>
      <Collapse in={upcomingOpen}>{content}</Collapse>
    </Box>
  );
}
