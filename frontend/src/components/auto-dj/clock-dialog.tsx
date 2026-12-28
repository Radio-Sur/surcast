import { arrayMove } from "@dnd-kit/sortable";
import Add from "@mui/icons-material/Add";
import Delete from "@mui/icons-material/Delete";
import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import Dialog from "@mui/material/Dialog";
import DialogActions from "@mui/material/DialogActions";
import DialogContent from "@mui/material/DialogContent";
import DialogTitle from "@mui/material/DialogTitle";
import IconButton from "@mui/material/IconButton";
import MenuItem from "@mui/material/MenuItem";
import TextField from "@mui/material/TextField";
import Typography from "@mui/material/Typography";
import { useId, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { PlaylistSelect } from "@/components/playlist-select";
import { useSaveClock } from "@/hooks/use-auto-dj";
import { useIsMobile } from "@/hooks/use-is-mobile";
import { reportHttpError } from "@/lib/report-error";
import { isBetween } from "@/pages/stations/rule-form";
import { useSnackbar } from "@/providers/snackbar-provider";
import type { Playlist } from "@/types";
import type { ClockItem, ClockSource, SaveClockItem } from "@/types/auto-dj";
import type { JingleSet } from "@/types/jingles";
import { ClockRound, isLibrary } from "./clock-round";
import { OrderSelect } from "./order-select";
import { SortableList, SortableRow } from "./sortable-list";

const MAX_COUNT = 50;
const MAX_ITEMS = 100;
const SOURCES: ClockSource[] = ["playlist", "station_library", "global_library", "jingle_set"];

/** A clock to start from; its items may still have the names of their playlists. */
export interface ClockDraft {
  name: string;
  items: (SaveClockItem & Partial<Pick<ClockItem, "playlist_name">>)[];
}

interface DraftItem extends Omit<SaveClockItem, "count"> {
  key: string;
  /** As typed. */
  count: string;
}

const isComplete = (item: DraftItem) => isLibrary(item.source_type) || !!(item.playlist_id ?? item.jingle_set_id);

export function ClockDialog({
  stationId,
  playlists,
  jingleSets,
  id,
  initial,
  onClose,
}: {
  stationId: string;
  playlists: Playlist[];
  jingleSets: JingleSet[];
  /** Absent for a new clock. */
  id?: string;
  initial: ClockDraft;
  onClose: () => void;
}) {
  const { t } = useTranslation(["auto-dj", "common"]);
  const { showError } = useSnackbar();
  const fullScreen = useIsMobile("sm");
  const sequenceId = useId();
  const save = useSaveClock(stationId);
  const nextKey = useRef(initial.items.length);
  const [name, setName] = useState(initial.name);
  const [items, setItems] = useState<DraftItem[]>(() =>
    initial.items.map(({ source_type, playlist_id, jingle_set_id, count, mode }, index) => ({
      key: String(index),
      source_type,
      playlist_id,
      jingle_set_id,
      count: String(count),
      mode,
    })),
  );

  const change = (key: string, patch: Partial<DraftItem>) =>
    setItems((previous) => previous.map((item) => (item.key === key ? { ...item, ...patch } : item)));
  const move = (from: number, to: number) => setItems((previous) => arrayMove(previous, from, to));
  const add = (source_type: ClockSource) => {
    const key = String(nextKey.current++);
    // With a single choice there is nothing to ask.
    const only = <T extends { id: string }>(source: ClockSource, options: T[]) =>
      source === source_type && options.length === 1 ? options[0].id : null;
    setItems((previous) => [
      ...previous,
      {
        key,
        source_type,
        playlist_id: only("playlist", playlists),
        jingle_set_id: only("jingle_set", jingleSets),
        count: "1",
        mode: "shuffle",
      },
    ]);
  };

  const savedItem = ({ playlist_id }: DraftItem) => initial.items.find((saved) => saved.playlist_id === playlist_id);
  const itemName = (item: DraftItem) =>
    playlists.find((playlist) => playlist.id === item.playlist_id)?.name ??
    (item.playlist_id && savedItem(item)?.playlist_name) ??
    jingleSets.find((set) => set.id === item.jingle_set_id)?.name ??
    t(`item_${item.source_type}`);

  const countsValid = items.every((item) => isBetween(item.count, 1, MAX_COUNT));
  const problem =
    items.length === 0
      ? null
      : items.every((item) => item.source_type === "jingle_set")
        ? "clock_songs_required"
        : items.every(isComplete)
          ? null
          : "clock_choices_required";
  const valid = name.trim() !== "" && items.length > 0 && !problem && countsValid;

  const handleSave = () =>
    save.mutate(
      {
        id,
        data: {
          name: name.trim(),
          items: items.map(({ key: _, count, ...item }) => ({ ...item, count: Number(count) })),
        },
      },
      {
        onSuccess: onClose,
        onError: (error) => reportHttpError(showError, error, "Failed to save the clock"),
      },
    );

  const renderItem = (item: DraftItem, index: number) => {
    const jingles = item.source_type === "jingle_set";
    const countValid = isBetween(item.count, 1, MAX_COUNT);
    const label = itemName(item);
    return (
      <SortableRow
        key={item.key}
        id={item.key}
        index={index}
        count={items.length}
        name={t("item_position", { number: index + 1, name: label })}
        onMove={move}
      >
        <Box sx={{ display: "flex", alignItems: "center", mb: 1 }}>
          <Typography variant="body2" sx={{ flex: 1, minWidth: 0, fontWeight: 600 }}>
            {t("item_position", { number: index + 1, name: t(`item_${item.source_type}`) })}
          </Typography>
          <IconButton
            size="small"
            color="error"
            aria-label={t("item_remove", { number: index + 1, name: label })}
            onClick={() => setItems((previous) => previous.filter(({ key }) => key !== item.key))}
          >
            <Delete fontSize="small" />
          </IconButton>
        </Box>
        <Box
          sx={{
            display: "grid",
            gap: 1.5,
            alignItems: "start",
            gridTemplateColumns: { xs: "minmax(0, 1fr)", sm: "minmax(0, 1fr) 130px minmax(0, 1fr)" },
          }}
        >
          {item.source_type === "playlist" && (
            <PlaylistSelect
              size="small"
              label={t("item_playlist")}
              playlists={playlists}
              value={item.playlist_id}
              saved={savedItem(item)}
              onChange={(playlist_id) => change(item.key, { playlist_id })}
            />
          )}
          {jingles && (
            <TextField
              select
              size="small"
              label={t("item_jingle_set_select")}
              value={jingleSets.some((set) => set.id === item.jingle_set_id) ? item.jingle_set_id : ""}
              onChange={(e) => change(item.key, { jingle_set_id: e.target.value })}
            >
              {jingleSets.map((set) => (
                <MenuItem key={set.id} value={set.id}>
                  {set.name}
                </MenuItem>
              ))}
            </TextField>
          )}
          {(item.source_type === "station_library" || item.source_type === "global_library") && (
            <Typography variant="body2" color="text.secondary">
              {t(`source_${item.source_type}_hint`)}
            </Typography>
          )}
          <TextField
            type="number"
            size="small"
            label={t(jingles ? "item_jingles" : "item_songs")}
            value={item.count}
            onChange={(e) => change(item.key, { count: e.target.value })}
            error={!countValid}
            helperText={countValid ? undefined : t("item_count_range", { min: 1, max: MAX_COUNT })}
            slotProps={{ htmlInput: { min: 1, max: MAX_COUNT } }}
          />
          {jingles ? (
            <Typography variant="body2" color="text.secondary">
              {t("item_jingle_set_order")}
            </Typography>
          ) : (
            <OrderSelect
              value={item.mode}
              playlist={playlists.find((playlist) => playlist.id === item.playlist_id)}
              onChange={(mode) => change(item.key, { mode })}
            />
          )}
        </Box>
      </SortableRow>
    );
  };

  return (
    <Dialog open onClose={onClose} maxWidth="md" fullWidth fullScreen={fullScreen}>
      <DialogTitle>{t(id ? "clock_edit" : "clock_add")}</DialogTitle>
      <DialogContent>
        <Box sx={{ display: "flex", flexDirection: "column", gap: 2, mt: 1 }}>
          <TextField
            size="small"
            required
            label={t("clock_name")}
            value={name}
            onChange={(e) => setName(e.target.value)}
            helperText={name.trim() ? undefined : t("clock_name_required")}
            slotProps={{ htmlInput: { maxLength: 255 } }}
          />
          <Box>
            <Typography id={sequenceId} variant="subtitle2">
              {t("clock_items")}
            </Typography>
            <Typography variant="body2" color="text.secondary">
              {t("clock_items_hint")}
            </Typography>
          </Box>
          <ClockRound
            items={items.map((item) => ({
              ...item,
              count: isBetween(item.count, 1, MAX_COUNT) ? Number(item.count) : 0,
            }))}
            names={items.map(itemName)}
            playlists={playlists}
            jingleSets={jingleSets}
          />
          {items.length > 0 ? (
            <SortableList ids={items.map(({ key }) => key)} label={t("clock_items")} onMove={move}>
              {items.map(renderItem)}
            </SortableList>
          ) : (
            <Typography variant="body2">{t("clock_items_empty")}</Typography>
          )}
          <Box role="group" aria-label={t("clock_add_item")} sx={{ display: "flex", flexWrap: "wrap", gap: 1 }}>
            {SOURCES.map((source) => (
              <Button
                key={source}
                size="small"
                variant="outlined"
                startIcon={<Add />}
                disabled={
                  items.length >= MAX_ITEMS ||
                  (source === "playlist" && playlists.length === 0) ||
                  (source === "jingle_set" && jingleSets.length === 0)
                }
                onClick={() => add(source)}
              >
                {t(`item_${source}`)}
              </Button>
            ))}
          </Box>
          {jingleSets.length === 0 && (
            <Typography variant="caption" color="text.secondary">
              {t("clock_no_jingle_sets")}
            </Typography>
          )}
          {problem && (
            <Typography variant="body2" color="error" role="status">
              {t(problem)}
            </Typography>
          )}
        </Box>
      </DialogContent>
      <DialogActions>
        <Button onClick={onClose}>{t("common:cancel")}</Button>
        <Button variant="contained" disabled={!valid || save.isPending} onClick={handleSave}>
          {t(save.isPending ? "common:saving" : "common:save")}
        </Button>
      </DialogActions>
    </Dialog>
  );
}
