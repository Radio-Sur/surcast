import { useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { playingTime, splitQueue } from "@/components/queue";
import { useElapsedTimer } from "@/hooks/use-elapsed-timer";
import { useDisconnectLive } from "@/hooks/use-live";
import { useMountUrl } from "@/hooks/use-mounts";
import { usePlaylists } from "@/hooks/use-playlists";
import { useRemoveStationSong, useStationSongs, useStationSongsAll } from "@/hooks/use-station-library";
import {
  useAddToQueue,
  useRemoveFromQueue,
  useRemovePlaylistFromQueue,
  useReorderQueue,
} from "@/hooks/use-station-queue";
import { useStation, useUpdateStation } from "@/hooks/use-stations";
import { useStreamPlay, useStreamRestart, useStreamSkip, useStreamStop } from "@/hooks/use-stream";
import { reportHttpError } from "@/lib/report-error";
import { useLiveStation, useLiveStatusUpdater } from "@/providers/live-provider";
import { useSnackbar } from "@/providers/snackbar-provider";
import type { StreamStatus } from "@/types";

export type StationTab =
  | "library"
  | "queue"
  | "schedule"
  | "tts"
  | "jingles"
  | "ads"
  | "live"
  | "recordings"
  | "listeners"
  | "mounts"
  | "webhooks"
  | "settings";

export type StreamConfirmAction = "stop" | "restart" | "disconnect";

export function useStationDetail(id: string | undefined) {
  const { t } = useTranslation();
  const { showSnackbar, showError } = useSnackbar();
  const safeId = id ?? "";

  const {
    data: station,
    isLoading: stationLoading,
    isError: stationError,
    error: stationLoadError,
  } = useStation(safeId);
  const [libraryPage, setLibraryPage] = useState(0);
  const [libraryPerPage, setLibraryPerPage] = useState(50);

  const {
    data: librarySongsData,
    isLoading: libraryLoading,
    isError: libraryError,
    error: libraryLoadError,
  } = useStationSongs(safeId, libraryPage + 1, libraryPerPage);
  const librarySongs = librarySongsData?.songs;
  const librarySongTotal = librarySongsData?.total ?? 0;
  const { data: libraryAllData } = useStationSongsAll(safeId);
  const librarySongsAll = libraryAllData?.songs;
  const { data: playlists } = usePlaylists();

  const removeStationSong = useRemoveStationSong(safeId);
  const addToQueue = useAddToQueue(safeId);
  const removeFromQueue = useRemoveFromQueue(safeId);
  const reorderQueue = useReorderQueue(safeId);
  const removePlaylistFromQueue = useRemovePlaylistFromQueue(safeId);
  const streamPlay = useStreamPlay(safeId);
  const streamStop = useStreamStop(safeId);
  const streamRestart = useStreamRestart(safeId);
  const disconnectLive = useDisconnectLive(safeId);
  const httpSkip = useStreamSkip(safeId);
  const updateStation = useUpdateStation();

  const [tab, setTab] = useState<StationTab>("library");
  const [queueAddOpen, setQueueAddOpen] = useState(false);
  const [confirmAction, setConfirmAction] = useState<StreamConfirmAction | null>(null);

  const { status: streamStatus, queue: wsQueue, connected, listeners: liveListeners } = useLiveStation(station?.id);
  const updateStatus = useLiveStatusUpdater();

  const mountUrl = useMountUrl();
  const streamUrl = station?.default_mount ? mountUrl(station.default_mount) : null;

  const elapsed = useElapsedTimer(streamStatus);

  const liveQueue = wsQueue;

  const live = streamStatus?.live ?? null;

  const queueSections = useMemo(() => {
    const queue = liveQueue ?? [];
    if (!streamStatus?.live) return splitQueue(queue, streamStatus);
    // Nothing of the queue is current while a DJ is on air: `song_index` is
    // the first row to play after the show.
    const next = streamStatus.song_index;
    return { played: queue.slice(0, next), nowPlaying: null, upcoming: queue.slice(next) };
  }, [liveQueue, streamStatus]);

  const queueEndEstimate = useMemo(() => {
    // Nobody knows when the show will end.
    if (live) return null;
    const upcomingTotal = playingTime(queueSections.upcoming);
    const currentRemaining = queueSections.nowPlaying ? queueSections.nowPlaying.duration : 0;
    const totalSec = upcomingTotal + currentRemaining;
    if (totalSec <= 0) return null;
    const now = new Date();
    now.setSeconds(now.getSeconds() + totalSec);
    const h = now.getHours().toString().padStart(2, "0");
    const m = now.getMinutes().toString().padStart(2, "0");
    return `${h}:${m}`;
  }, [queueSections, live]);

  const playing = streamStatus?.playing ?? false;
  const recovering = streamStatus?.recovering ?? false;
  const emergency = streamStatus?.emergency ?? null;
  const streamOperation: "starting" | "stopping" | "restarting" | null = streamPlay.isPending
    ? "starting"
    : streamStop.isPending
      ? "stopping"
      : streamRestart.isPending
        ? "restarting"
        : null;

  const handleMutationError = (err: unknown, label: string) => {
    reportHttpError(showError, err, `Failed to ${label}`);
  };

  const handleStreamPlaySuccess = (status: StreamStatus) => {
    if (station) updateStatus(station.id, status);
    showSnackbar(t("stations:stream_started"), "success");
  };

  const handleStreamStopSuccess = (status: StreamStatus) => {
    if (station) updateStatus(station.id, status);
    showSnackbar(t("stations:stream_stopped"), "success");
  };

  const handleStreamRestartSuccess = (status: StreamStatus) => {
    if (station) updateStatus(station.id, status);
    showSnackbar(t("stations:stream_restarted"), "success");
  };

  const handleAddToQueue = async (songIds: string[]) => {
    if (songIds.length === 0) return;
    try {
      await addToQueue.mutateAsync(songIds);
      setQueueAddOpen(false);
    } catch (err) {
      handleMutationError(err, "add songs to queue");
      throw err;
    }
  };

  const handleRemoveFromStation = (songId: string) => {
    removeStationSong.mutate(songId, {
      onError: (err) => handleMutationError(err, "remove song from station"),
    });
  };

  const handleRemoveFromQueue = (songId: string) => {
    removeFromQueue.mutate(songId, {
      onError: (err) => handleMutationError(err, "remove from queue"),
    });
  };

  const handleReAddToQueue = (songId: string) => {
    addToQueue.mutate([songId], {
      onError: (err) => handleMutationError(err, "add to queue"),
    });
  };

  return {
    id,
    station,
    stationLoading,
    stationError,
    stationLoadError,
    librarySongs,
    librarySongsAll,
    librarySongTotal,
    libraryPage,
    libraryPerPage,
    setLibraryPage,
    setLibraryPerPage,
    libraryLoading,
    libraryError,
    libraryLoadError,
    playlists,
    addToQueue,
    reorderQueue,
    removePlaylistFromQueue,
    streamPlay,
    streamStop,
    streamRestart,
    httpSkip,
    disconnectLive,
    updateStation,
    tab,
    setTab,
    queueAddOpen,
    setQueueAddOpen,
    confirmAction,
    setConfirmAction,
    streamStatus,
    live,
    playing,
    recovering,
    emergency,
    streamOperation,
    handleStreamPlaySuccess,
    handleStreamStopSuccess,
    handleStreamRestartSuccess,
    connected,
    liveListeners,
    streamUrl,
    elapsed,
    queueSections,
    queueEndEstimate,
    handleAddToQueue,
    handleRemoveFromStation,
    handleRemoveFromQueue,
    handleReAddToQueue,
    handleMutationError,
  };
}
