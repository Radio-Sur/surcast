import {
  closestCenter,
  DndContext,
  type DragEndEvent,
  KeyboardSensor,
  PointerSensor,
  useSensor,
  useSensors,
} from "@dnd-kit/core";
import {
  SortableContext,
  sortableKeyboardCoordinates,
  useSortable,
  verticalListSortingStrategy,
} from "@dnd-kit/sortable";
import { CSS } from "@dnd-kit/utilities";
import KeyboardArrowDown from "@mui/icons-material/KeyboardArrowDown";
import KeyboardArrowUp from "@mui/icons-material/KeyboardArrowUp";
import Box from "@mui/material/Box";
import IconButton from "@mui/material/IconButton";
import { type ReactNode, useEffect, useRef } from "react";
import { useTranslation } from "react-i18next";
import { GripDots } from "@/components/queue";

/** An ordered list of [`SortableRow`]s. */
export function SortableList({
  ids,
  label,
  onMove,
  children,
}: {
  ids: string[];
  label: string;
  onMove: (from: number, to: number) => void;
  children: ReactNode;
}) {
  const sensors = useSensors(
    useSensor(PointerSensor, { activationConstraint: { distance: 5 } }),
    useSensor(KeyboardSensor, { coordinateGetter: sortableKeyboardCoordinates }),
  );

  const handleDragEnd = ({ active, over }: DragEndEvent) => {
    if (over && active.id !== over.id) onMove(ids.indexOf(String(active.id)), ids.indexOf(String(over.id)));
  };

  return (
    <DndContext sensors={sensors} collisionDetection={closestCenter} onDragEnd={handleDragEnd}>
      <SortableContext items={ids} strategy={verticalListSortingStrategy}>
        <Box
          component="ol"
          aria-label={label}
          sx={{ listStyle: "none", m: 0, p: 0, display: "flex", flexDirection: "column", gap: 1 }}
        >
          {children}
        </Box>
      </SortableContext>
    </DndContext>
  );
}

/** Moved by its handle, or with the buttons, which are all a phone shows. */
export function SortableRow({
  id,
  index,
  count,
  name,
  onMove,
  children,
}: {
  id: string;
  index: number;
  count: number;
  name: string;
  onMove: (from: number, to: number) => void;
  children: ReactNode;
}) {
  const { t } = useTranslation("auto-dj");
  const { attributes, listeners, setNodeRef, setActivatorNodeRef, transform, transition, isDragging } = useSortable({
    id,
  });
  const up = useRef<HTMLButtonElement>(null);
  const down = useRef<HTMLButtonElement>(null);
  const pressed = useRef<typeof up>(null);

  // Moving the row in the page, or disabling the button at the end of the
  // list, takes the focus away. Without it the keyboard could move one step only.
  useEffect(() => {
    if (!pressed.current) return;
    const button = index === 0 ? down : index === count - 1 ? up : pressed.current;
    pressed.current = null;
    button.current?.focus();
  }, [index, count]);

  const move = (button: typeof up, to: number) => {
    pressed.current = button;
    onMove(index, to);
  };

  return (
    <Box
      ref={setNodeRef}
      component="li"
      style={{ transform: CSS.Translate.toString(transform), transition, opacity: isDragging ? 0.5 : 1 }}
      sx={{
        display: "flex",
        alignItems: "center",
        gap: { xs: 0.5, sm: 1 },
        pl: { xs: 0.5, sm: 1 },
        pr: 1.5,
        py: 1,
        border: 1,
        borderColor: "divider",
        borderRadius: 2,
        bgcolor: "background.paper",
        position: "relative",
        zIndex: isDragging ? 10 : undefined,
      }}
    >
      <IconButton
        ref={setActivatorNodeRef}
        {...attributes}
        {...listeners}
        size="small"
        aria-label={t("move_drag", { name })}
        sx={{ display: { xs: "none", sm: "inline-flex" }, touchAction: "none", cursor: "grab" }}
      >
        <GripDots />
      </IconButton>
      <Box sx={{ display: "flex", flexDirection: "column" }}>
        <IconButton
          ref={up}
          size="small"
          aria-label={t("move_up", { name })}
          disabled={index === 0}
          onClick={() => move(up, index - 1)}
        >
          <KeyboardArrowUp fontSize="small" />
        </IconButton>
        <IconButton
          ref={down}
          size="small"
          aria-label={t("move_down", { name })}
          disabled={index === count - 1}
          onClick={() => move(down, index + 1)}
        >
          <KeyboardArrowDown fontSize="small" />
        </IconButton>
      </Box>
      <Box sx={{ flex: 1, minWidth: 0 }}>{children}</Box>
    </Box>
  );
}
