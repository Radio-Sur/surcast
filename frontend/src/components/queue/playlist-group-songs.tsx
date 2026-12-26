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
import Box from "@mui/material/Box";
import Collapse from "@mui/material/Collapse";
import { useCallback, useMemo } from "react";
import type { PlaylistGroup, QueueItem } from "@/types";
import { BlockRow, SortableBlockRow } from "./block-row";
import type { InsertHandler } from "./insert-items";
import { NestedSongRow } from "./nested-song-row";
import { displayOrder, isPinned, queueUnits, reorderInGroup, rowNumbers, rowsAround } from "./queue-utils";
import { SimpleSongRow } from "./simple-song-row";

export function PlaylistGroupSongs({
  group,
  open,
  dimmed,
  selectedSongIds,
  onToggleSelectSong,
  onDeleteSong,
  onReorderInGroup,
  onInsert,
  onReAddSong,
}: {
  group: PlaylistGroup;
  open: boolean;
  dimmed?: boolean;
  selectedSongIds?: Set<string>;
  onToggleSelectSong?: (id: string) => void;
  onDeleteSong?: (itemId: string) => void;
  onReorderInGroup?: (items: QueueItem[]) => void;
  onInsert?: InsertHandler;
  onReAddSong?: (itemId: string) => void;
}) {
  const nestedSensors = useSensors(
    useSensor(PointerSensor, { activationConstraint: { distance: 5 } }),
    useSensor(KeyboardSensor, { coordinateGetter: sortableKeyboardCoordinates }),
  );

  const units = useMemo(() => queueUnits(group.songs), [group.songs]);
  const nestedItemIds = useMemo(() => units.filter((unit) => !isPinned(unit)).map((unit) => unit.item.id), [units]);

  const handleNestedDragEnd = useCallback(
    (event: DragEndEvent) => {
      const { active, over } = event;
      if (!over || active.id === over.id || !onReorderInGroup) return;

      const reordered = reorderInGroup(group.songs, active.id as string, over.id as string);
      if (reordered) onReorderInGroup(reordered);
    },
    [group.songs, onReorderInGroup],
  );

  const gluedRow = (block: QueueItem) => (
    <BlockRow key={block.id} block={block} glued onDelete={onDeleteSong} onInsert={onInsert} />
  );

  if (onReorderInGroup) {
    const numbers = rowNumbers(units.map((unit) => unit.item));
    return (
      <DndContext key="dnd" sensors={nestedSensors} collisionDetection={closestCenter} onDragEnd={handleNestedDragEnd}>
        <SortableContext items={nestedItemIds} strategy={verticalListSortingStrategy}>
          <Collapse in={open}>
            <Box sx={{ borderTop: 1, borderColor: "divider", bgcolor: "action.hover" }}>
              {units.map((unit, idx) => {
                const { item } = unit;
                if (isPinned(unit)) {
                  return (
                    <BlockRow key={item.id} block={item} glued onAir onDelete={onDeleteSong} onInsert={onInsert} />
                  );
                }
                const around = rowsAround(unit);
                const rows = { before: around.before.map(gluedRow), after: around.after.map(gluedRow) };
                const number = numbers[idx];
                const selection = {
                  selected: selectedSongIds?.has(item.id),
                  onToggleSelect: onToggleSelectSong ? () => onToggleSelectSong(item.id) : undefined,
                };
                if (number === null) {
                  return (
                    <SortableBlockRow
                      key={item.id}
                      block={item}
                      onDelete={onDeleteSong}
                      onInsert={onInsert}
                      {...rows}
                      {...selection}
                    />
                  );
                }
                return (
                  <NestedSongRow
                    key={item.id}
                    song={item}
                    index={number - 1}
                    onDelete={onDeleteSong}
                    onInsert={onInsert}
                    {...rows}
                    {...selection}
                  />
                );
              })}
            </Box>
          </Collapse>
        </SortableContext>
      </DndContext>
    );
  }

  const songs = displayOrder(group.songs);
  const numbers = rowNumbers(songs);
  return (
    <Collapse in={open}>
      <Box sx={{ borderTop: 1, borderColor: "divider", bgcolor: "action.hover" }}>
        {songs.map((song, idx) => {
          const number = numbers[idx];
          if (number === null) {
            return <BlockRow key={song.id} block={song} onDelete={!dimmed ? onDeleteSong : undefined} />;
          }
          return (
            <SimpleSongRow
              key={song.id}
              song={song}
              index={number - 1}
              dimmed={dimmed}
              selected={!dimmed && selectedSongIds?.has(song.id)}
              onToggleSelect={!dimmed && onToggleSelectSong ? () => onToggleSelectSong(song.id) : undefined}
              onDelete={!dimmed ? onDeleteSong : undefined}
              onReAdd={dimmed ? onReAddSong : undefined}
            />
          );
        })}
      </Box>
    </Collapse>
  );
}
