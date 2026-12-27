import Add from "@mui/icons-material/Add";
import Campaign from "@mui/icons-material/Campaign";
import Delete from "@mui/icons-material/Delete";
import PlaylistPlay from "@mui/icons-material/PlaylistPlay";
import RecordVoiceOver from "@mui/icons-material/RecordVoiceOver";
import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import Card from "@mui/material/Card";
import CardContent from "@mui/material/CardContent";
import Dialog from "@mui/material/Dialog";
import DialogActions from "@mui/material/DialogActions";
import DialogContent from "@mui/material/DialogContent";
import DialogContentText from "@mui/material/DialogContentText";
import DialogTitle from "@mui/material/DialogTitle";
import Typography from "@mui/material/Typography";
import { useCallback, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { ErrorDetails } from "@/components/error-details";
import { isGroupId, isOverlay, playingTime, playlistIdFromGroupId, rowBelow } from "@/components/queue";
import { NowPlaying } from "@/components/queue/now-playing";
import { NowPlayingLive } from "@/components/queue/now-playing-live";
import { ScheduleInfoBanner } from "@/components/schedule/schedule-info-banner";
import { useAuth } from "@/hooks/use-auth";
import { useHolidays } from "@/hooks/use-holidays";
import { useSchedules } from "@/hooks/use-schedules";
import { useRemoveFromQueue, useRemovePlaylistFromQueue } from "@/hooks/use-station-queue";
import { isHttpError, serverMessage } from "@/lib/is-http-error";
import { reportHttpError } from "@/lib/report-error";
import { useSnackbar } from "@/providers/snackbar-provider";
import type { LiveListeners, PlaylistGroup, QueueItem, StreamStatus } from "@/types";
import { InsertDialog, type InsertTarget } from "./insert-dialog";
import { PlayedQueue } from "./played-queue";
import { moveInQueue } from "./queue-section-utils";
import { UpcomingQueue } from "./upcoming-queue";

interface QueueSectionProps {
  stationId: string;
  queueSections: { played: QueueItem[]; nowPlaying: QueueItem | null; upcoming: QueueItem[] };
  streamStatus: StreamStatus | null;
  playing: boolean;
  connected: boolean;
  elapsed: number;
  listeners?: LiveListeners | null;
  httpSkip: { isPending: boolean; mutate: (...args: unknown[]) => void };
  reorderQueue: {
    isPending: boolean;
    mutate: (songIds: string[], options?: { onError?: (err: unknown) => void }) => void;
  };
  removePlaylistFromQueue: {
    isPending: boolean;
    mutate: (playlistId: string, options?: { onError?: (err: unknown) => void }) => void;
  };
  handleRemoveFromQueue: (itemId: string) => void;
  handleReAddToQueue: (songId: string) => void;
  setQueueAddOpen: (open: boolean) => void;
  /** Shows the queue without any way to change it. */
  readOnly?: boolean;
  /** Missing when the account may not disconnect DJs. */
  onDisconnectLive?: () => void;
}

function useNowPlayingGroup(queueSections: {
  played: QueueItem[];
  nowPlaying: QueueItem | null;
  upcoming: QueueItem[];
}) {
  return useMemo(() => {
    const np = queueSections.nowPlaying;
    if (!np) return null;
    if (!np.origin_playlist_id) return np as QueueItem | PlaylistGroup;
    const allSongs = [
      ...queueSections.played,
      ...(queueSections.nowPlaying ? [queueSections.nowPlaying] : []),
      ...queueSections.upcoming,
    ];
    const npFlatIdx = allSongs.findIndex((s) => s.id === np.id);
    if (npFlatIdx < 0) return np;
    const groupSongs: QueueItem[] = [];
    let idx = npFlatIdx;
    while (idx >= 0 && allSongs[idx].origin_playlist_id === np.origin_playlist_id) {
      groupSongs.unshift(allSongs[idx]);
      idx--;
    }
    idx = npFlatIdx + 1;
    while (idx < allSongs.length && allSongs[idx].origin_playlist_id === np.origin_playlist_id) {
      groupSongs.push(allSongs[idx]);
      idx++;
    }
    const playingIdx = groupSongs.findIndex((s) => s.id === np.id);
    return {
      kind: "playlist_group" as const,
      playlist_id: np.origin_playlist_id,
      playlist_name: np.playlist_name || "Playlist",
      songs: groupSongs,
      total_duration: playingTime(groupSongs),
      current_song_index: playingIdx >= 0 ? playingIdx : undefined,
    };
  }, [queueSections]);
}

export function QueueSection(props: QueueSectionProps) {
  const { t } = useTranslation();
  const { showSnackbar, showError } = useSnackbar();
  const {
    stationId,
    queueSections,
    streamStatus,
    playing,
    connected,
    elapsed,
    listeners,
    httpSkip,
    reorderQueue,
    removePlaylistFromQueue,
    handleRemoveFromQueue,
    handleReAddToQueue,
    setQueueAddOpen,
    readOnly = false,
    onDisconnectLive,
  } = props;
  const live = streamStatus?.live;

  const {
    data: schedules,
    isLoading: schedulesLoading,
    isError: schedulesError,
    error: schedulesLoadError,
  } = useSchedules(stationId);
  const { data: holidays } = useHolidays(stationId);
  const [selectedIds, setSelectedIds] = useState<Set<string>>(new Set());
  // Demo accounts may neither generate speech nor use jingles.
  const canInsert = useAuth().user?.role !== "demo" && !readOnly;
  const [insertTarget, setInsertTarget] = useState<InsertTarget | null>(null);
  const [bulkDeleteOpen, setBulkDeleteOpen] = useState(false);
  const removeItem = useRemoveFromQueue(stationId);
  const removeGroup = useRemovePlaylistFromQueue(stationId);
  const [bulkDeleting, setBulkDeleting] = useState(false);

  const handleToggleSelect = useCallback((id: string) => {
    setSelectedIds((prev) => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  }, []);

  const handleBulkDelete = useCallback(async () => {
    setBulkDeleting(true);
    const failed = new Set<string>();
    for (const id of selectedIds) {
      try {
        if (isGroupId(id)) await removeGroup.mutateAsync(playlistIdFromGroupId(id));
        else await removeItem.mutateAsync(id);
      } catch {
        failed.add(id);
      }
    }

    if (failed.size > 0) {
      showSnackbar(t("errors:items_failed", { count: failed.size }), "error");
    }

    setSelectedIds(failed);
    setBulkDeleting(false);
    setBulkDeleteOpen(failed.size > 0);
  }, [selectedIds, removeGroup, removeItem, showSnackbar, t]);

  const nowPlayingGroup = useNowPlayingGroup(queueSections);

  const overlaysOnAir = useMemo(() => {
    const { played, nowPlaying, upcoming } = queueSections;
    if (!nowPlaying) return [];
    const all = [...played, nowPlaying, ...upcoming];
    return all.filter((item) => isOverlay(item) && rowBelow(item, all) === nowPlaying);
  }, [queueSections]);

  const handleReorder = (upcoming: QueueItem[]) => {
    const { played, nowPlaying } = queueSections;
    const full = [...played, ...(nowPlaying ? [nowPlaying] : []), ...upcoming];
    reorderQueue.mutate(
      full.map((s) => s.id),
      { onError: (err) => reportHttpError(showError, err, "Failed to reorder queue") },
    );
  };

  const handleMoveToTop = (itemId: string) => {
    const reordered = moveInQueue(queueSections.upcoming, itemId, () => 0);
    if (!reordered) return;
    handleReorder(reordered);
    setSelectedIds(new Set());
  };

  return (
    <Card variant="outlined" sx={{ borderRadius: 3 }}>
      <CardContent sx={{ p: { xs: 1.5, sm: 4 }, "&:last-child": { pb: { xs: 1.5, sm: 4 } } }}>
        <Box
          sx={{
            display: "flex",
            alignItems: "center",
            justifyContent: "space-between",
            mb: 2,
            flexWrap: "wrap",
            gap: 1.5,
          }}
        >
          <Typography variant="h6">{t("stations:queue_title")}</Typography>
          <Box sx={{ display: "flex", gap: 1, flexWrap: "wrap" }}>
            {canInsert && (
              <>
                <Button
                  size="small"
                  startIcon={<RecordVoiceOver />}
                  variant="outlined"
                  onClick={() => setInsertTarget({ kind: "tts", item: null, placement: "after" })}
                >
                  {t("tts-rules:insert")}
                </Button>
                <Button
                  size="small"
                  startIcon={<Campaign />}
                  variant="outlined"
                  onClick={() => setInsertTarget({ kind: "jingle", item: null, placement: "after" })}
                >
                  {t("jingles:insert")}
                </Button>
              </>
            )}
            {!readOnly && (
              <Button size="small" startIcon={<Add />} variant="contained" onClick={() => setQueueAddOpen(true)}>
                {t("stations:queue_add_library")}
              </Button>
            )}
          </Box>
        </Box>

        {live && (
          <>
            <NowPlayingLive live={live} elapsed={elapsed} listeners={listeners} onDisconnect={onDisconnectLive} />
            <Typography variant="body2" color="text.secondary" sx={{ mb: 2 }}>
              {t("live:queue_continues")}
            </Typography>
          </>
        )}

        {queueSections.nowPlaying || queueSections.upcoming.length > 0 || queueSections.played.length > 0 ? (
          <>
            {/* It counts down to the end of the queue, which waits while a DJ is on air. */}
            {live ? null : schedulesError ? (
              <Box sx={{ mb: 2 }}>
                {(() => {
                  const info = isHttpError(schedulesLoadError);
                  const server = serverMessage(schedulesLoadError);
                  const title = server ?? "Failed to load schedule data";
                  return <ErrorDetails title={title} details={{ ...info, message: title }} />;
                })()}
              </Box>
            ) : (
              <ScheduleInfoBanner
                schedules={schedules}
                holidays={holidays}
                isLoading={schedulesLoading}
                upcoming={queueSections.upcoming}
                nowPlaying={queueSections.nowPlaying}
                elapsed={elapsed}
              />
            )}

            {queueSections.nowPlaying && nowPlayingGroup && (
              <NowPlaying
                item={nowPlayingGroup}
                streamStatus={streamStatus}
                playing={playing}
                connected={connected}
                elapsed={elapsed}
                listeners={listeners}
                overlays={overlaysOnAir}
                onSkip={
                  readOnly
                    ? undefined
                    : () =>
                        httpSkip.mutate(undefined, {
                          onError: (err: unknown) => {
                            reportHttpError(showError, err, "Failed to skip track");
                          },
                        })
                }
                isSkipping={httpSkip.isPending}
              />
            )}

            <PlayedQueue
              stationId={stationId}
              // Those over the beginning of the current item come before it in the queue.
              played={queueSections.played.filter((item) => !overlaysOnAir.includes(item))}
              onReAddToQueue={readOnly ? undefined : handleReAddToQueue}
            />

            <UpcomingQueue
              stationId={stationId}
              queueSections={queueSections}
              selectedIds={selectedIds}
              reordering={reorderQueue.isPending}
              readOnly={readOnly}
              onReorder={handleReorder}
              onInsert={canInsert ? (item, kind, placement) => setInsertTarget({ item, kind, placement }) : undefined}
              removePlaylistFromQueue={removePlaylistFromQueue}
              handleRemoveFromQueue={handleRemoveFromQueue}
              handleMoveToTop={handleMoveToTop}
              handleToggleSelect={handleToggleSelect}
            />

            {selectedIds.size > 0 && (
              <Box sx={{ display: "flex", alignItems: "center", gap: 1, mb: 2, px: 1, flexWrap: "wrap" }}>
                <Typography variant="body2" color="text.secondary" sx={{ mr: 1 }}>
                  {t("stations:queue_selected", { count: selectedIds.size })}
                </Typography>
                <Button
                  size="small"
                  variant="outlined"
                  color="error"
                  disabled={bulkDeleting}
                  startIcon={<Delete />}
                  onClick={() => setBulkDeleteOpen(true)}
                >
                  {t("stations:queue_delete_selected")}
                </Button>
                <Button size="small" disabled={bulkDeleting} onClick={() => setSelectedIds(new Set())}>
                  {t("common:clear")}
                </Button>
                <Dialog open={bulkDeleteOpen} onClose={() => !bulkDeleting && setBulkDeleteOpen(false)}>
                  <DialogTitle>{t("stations:queue_delete_title", { count: selectedIds.size })}</DialogTitle>
                  <DialogContent>
                    <DialogContentText>
                      {t("stations:queue_delete_message", { count: selectedIds.size })}
                    </DialogContentText>
                  </DialogContent>
                  <DialogActions>
                    <Button disabled={bulkDeleting} onClick={() => setBulkDeleteOpen(false)}>
                      {t("common:cancel")}
                    </Button>
                    <Button disabled={bulkDeleting} onClick={handleBulkDelete} color="error">
                      {t("common:delete")}
                    </Button>
                  </DialogActions>
                </Dialog>
              </Box>
            )}
          </>
        ) : (
          <Box sx={{ py: 6, textAlign: "center", color: "text.secondary" }}>
            <PlaylistPlay sx={{ fontSize: 48, mb: 1, opacity: 0.3 }} />
            <Typography>{t("stations:queue_empty")}</Typography>
            <Typography variant="body2">{t("stations:queue_empty_hint")}</Typography>
          </Box>
        )}
        {insertTarget && (
          <InsertDialog stationId={stationId} target={insertTarget} onClose={() => setInsertTarget(null)} />
        )}
      </CardContent>
    </Card>
  );
}
