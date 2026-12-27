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
  arrayMove,
  SortableContext,
  sortableKeyboardCoordinates,
  verticalListSortingStrategy,
} from "@dnd-kit/sortable";
import Delete from "@mui/icons-material/Delete";
import Edit from "@mui/icons-material/Edit";
import ExpandLess from "@mui/icons-material/ExpandLess";
import ExpandMore from "@mui/icons-material/ExpandMore";
import Box from "@mui/material/Box";
import ButtonBase from "@mui/material/ButtonBase";
import Typography from "@mui/material/Typography";
import { useId, useState } from "react";
import { useTranslation } from "react-i18next";
import { RowActionsMenu } from "@/components/row-actions-menu";
import { useClocks } from "@/hooks/use-auto-dj";
import {
  useDeleteJingle,
  useDeleteJingleSet,
  useJingleRules,
  useOrderJingles,
  useUploadJingle,
} from "@/hooks/use-jingles";
import { reportHttpError } from "@/lib/report-error";
import { ConfirmDialog } from "@/pages/admin/tts/confirm-dialog";
import { useSnackbar } from "@/providers/snackbar-provider";
import type { Jingle, JingleSet } from "@/types/jingles";
import { JingleDialog } from "./jingle-dialog";
import { JingleRow } from "./jingle-row";
import { JingleSetDialog } from "./jingle-set-dialog";
import { UploadArea, useAudioUpload } from "./jingle-upload";

type Dialog = { kind: "edit-set" | "delete-set" } | { kind: "edit" | "delete"; jingle: Jingle };

export function JingleSetCard({
  set,
  sets,
  open,
  onToggle,
  playingId,
  onPlay,
}: {
  set: JingleSet;
  /** All sets of the station. */
  sets: JingleSet[];
  open: boolean;
  onToggle: () => void;
  playingId: string | null;
  onPlay: (jingleId: string | null) => void;
}) {
  const { t } = useTranslation(["jingles", "common"]);
  const { showError } = useSnackbar();
  const contentId = useId();
  const { station_id: stationId } = set;
  const { data: rules } = useJingleRules(stationId);
  const { data: clocks } = useClocks(stationId);
  const deleteSet = useDeleteJingleSet(stationId);
  const deleteJingle = useDeleteJingle(stationId);
  const orderJingles = useOrderJingles(stationId, set.id);
  const { mutateAsync: uploadJingle } = useUploadJingle(stationId);
  const upload = useAudioUpload((request) => uploadJingle({ setId: set.id, ...request }));
  const [dialog, setDialog] = useState<Dialog | null>(null);
  const close = () => setDialog(null);
  const sensors = useSensors(
    useSensor(PointerSensor, { activationConstraint: { distance: 5 } }),
    useSensor(KeyboardSensor, { coordinateGetter: sortableKeyboardCoordinates }),
  );

  const ordered = set.playback_order === "sequential";
  const pendingOrder = orderJingles.isPending ? orderJingles.variables : null;
  const jingles = pendingOrder
    ? pendingOrder.flatMap((id) => set.jingles.find((jingle) => jingle.id === id) ?? [])
    : set.jingles;
  const ruleCount = rules?.filter((rule) => rule.set_id === set.id).length ?? 0;
  const clockNames = clocks
    ?.filter((clock) => clock.items.some((item) => item.jingle_set_id === set.id))
    .map((clock) => clock.name)
    .join(", ");

  const move = (from: number, to: number) =>
    orderJingles.mutate(
      arrayMove(jingles, from, to).map((jingle) => jingle.id),
      { onError: (err) => reportHttpError(showError, err, "Failed to order the jingles") },
    );
  const moveTo = (from: number, to: number) =>
    orderJingles.isPending || to < 0 || to >= jingles.length ? null : () => move(from, to);

  const handleDragEnd = ({ active, over }: DragEndEvent) => {
    const from = jingles.findIndex((jingle) => jingle.id === active.id);
    const to = jingles.findIndex((jingle) => jingle.id === over?.id);
    if (from !== -1 && to !== -1 && from !== to) move(from, to);
  };

  const handleDeleteSet = () =>
    deleteSet.mutate(set.id, {
      onSuccess: close,
      onError: (err) => reportHttpError(showError, err, "Failed to delete the jingle set"),
    });

  const handleDeleteJingle = (jingle: Jingle) => {
    if (playingId === jingle.id) onPlay(null);
    deleteJingle.mutate(jingle.id, {
      onSuccess: close,
      onError: (err) => reportHttpError(showError, err, "Failed to delete the jingle"),
    });
  };

  return (
    <Box component="li" aria-label={set.name} sx={{ border: 1, borderColor: "divider", borderRadius: 2 }}>
      <Box sx={{ display: "flex", alignItems: "center", pr: 0.5 }}>
        <ButtonBase
          onClick={onToggle}
          aria-expanded={open}
          aria-controls={open ? contentId : undefined}
          sx={{
            flex: 1,
            minWidth: 0,
            justifyContent: "flex-start",
            textAlign: "left",
            gap: 1,
            px: { xs: 1, sm: 2 },
            py: 1.5,
            borderRadius: 2,
          }}
        >
          {open ? <ExpandLess fontSize="small" /> : <ExpandMore fontSize="small" />}
          <Box sx={{ minWidth: 0 }}>
            <Typography sx={{ fontWeight: 600, overflowWrap: "anywhere" }}>{set.name}</Typography>
            <Typography variant="body2" color="text.secondary">
              {[
                t("jingle_count", { count: set.jingles.length }),
                t(`order_${set.playback_order}`),
                t(set.show_title ? "title_shown" : "title_hidden"),
              ].join(" · ")}
            </Typography>
          </Box>
        </ButtonBase>
        <RowActionsMenu
          actions={[
            {
              label: t("common:edit"),
              icon: <Edit fontSize="small" />,
              onClick: () => setDialog({ kind: "edit-set" }),
            },
            {
              label: t("common:delete"),
              icon: <Delete fontSize="small" />,
              destructive: true,
              onClick: () => setDialog({ kind: "delete-set" }),
            },
          ]}
        />
      </Box>

      {open && (
        <Box id={contentId} sx={{ px: { xs: 1, sm: 2 }, pb: 2, display: "flex", flexDirection: "column", gap: 1.5 }}>
          {jingles.length === 0 ? (
            <Typography variant="body2" color="text.secondary">
              {t("set_empty")}
            </Typography>
          ) : (
            <DndContext sensors={sensors} collisionDetection={closestCenter} onDragEnd={handleDragEnd}>
              <SortableContext items={jingles.map((jingle) => jingle.id)} strategy={verticalListSortingStrategy}>
                <Box component="ul" sx={{ m: 0, p: 0, listStyle: "none" }}>
                  {jingles.map((jingle, index) => (
                    <JingleRow
                      key={jingle.id}
                      stationId={stationId}
                      jingle={jingle}
                      playing={playingId === jingle.id}
                      onPlay={onPlay}
                      onEdit={() => setDialog({ kind: "edit", jingle })}
                      onDelete={() => setDialog({ kind: "delete", jingle })}
                      onMove={ordered ? { up: moveTo(index, index - 1), down: moveTo(index, index + 1) } : undefined}
                    />
                  ))}
                </Box>
              </SortableContext>
            </DndContext>
          )}
          <UploadArea upload={upload} />
        </Box>
      )}

      {dialog?.kind === "edit-set" && (
        <JingleSetDialog stationId={stationId} set={set} onSaved={close} onClose={close} />
      )}
      {dialog?.kind === "delete-set" && (
        <ConfirmDialog
          title={t("set_delete_title")}
          message={[
            t("set_delete_message", { name: set.name, count: set.jingles.length }),
            ruleCount > 0 && t("set_delete_rules", { count: ruleCount }),
            clockNames && t("set_delete_clocks", { clocks: clockNames }),
          ]
            .filter(Boolean)
            .join(" ")}
          confirmLabel={t(deleteSet.isPending ? "common:deleting" : "common:delete")}
          pending={deleteSet.isPending}
          onConfirm={handleDeleteSet}
          onClose={close}
        />
      )}
      {dialog?.kind === "edit" && (
        <JingleDialog stationId={stationId} sets={sets} jingle={dialog.jingle} onClose={close} />
      )}
      {dialog?.kind === "delete" && (
        <ConfirmDialog
          title={t("jingle_delete_title")}
          message={t("jingle_delete_message", { name: dialog.jingle.name })}
          confirmLabel={t(deleteJingle.isPending ? "common:deleting" : "common:delete")}
          pending={deleteJingle.isPending}
          onConfirm={() => handleDeleteJingle(dialog.jingle)}
          onClose={close}
        />
      )}
    </Box>
  );
}
