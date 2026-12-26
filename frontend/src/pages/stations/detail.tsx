import LibraryMusic from "@mui/icons-material/LibraryMusic";
import PlaylistPlay from "@mui/icons-material/PlaylistPlay";
import Podcasts from "@mui/icons-material/Podcasts";
import RecordVoiceOver from "@mui/icons-material/RecordVoiceOver";
import ScheduleIcon from "@mui/icons-material/Schedule";
import SettingsIcon from "@mui/icons-material/Settings";
import Alert from "@mui/material/Alert";
import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import Card from "@mui/material/Card";
import CardContent from "@mui/material/CardContent";
import Skeleton from "@mui/material/Skeleton";
import Tab from "@mui/material/Tab";
import Tabs from "@mui/material/Tabs";
import Typography from "@mui/material/Typography";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { useNavigate, useParams } from "react-router-dom";
import { EditStationDialog } from "@/components/edit-station-dialog";
import { ErrorDetails } from "@/components/error-details";
import { countSongs } from "@/components/queue";
import { ScheduleSection } from "@/components/schedule/schedule-section";
import { useAuth } from "@/hooks/use-auth";
import { type StationTab, useStationDetail } from "@/hooks/use-station-detail";
import { isHttpError, serverMessage } from "@/lib/is-http-error";
import { AutoDJSection } from "./auto-dj-section";
import { LibraryTab } from "./library-tab";
import { ListenersTab } from "./listeners-tab";
import { QueueAddDialog } from "./queue-add-dialog";
import { QueueSection } from "./queue-section";
import { SettingsTab } from "./settings-tab";
import { StationHeader } from "./station-header";
import { StreamConfirmDialog } from "./stream-confirm-dialog";
import { TtsRulesTab } from "./tts-rules-tab";

export function StationDetailPage() {
  const { t } = useTranslation();
  const { id } = useParams<{ id: string }>();
  const navigate = useNavigate();
  const [editOpen, setEditOpen] = useState(false);

  const isDemo = useAuth().user?.role === "demo";
  const d = useStationDetail(id);

  if (!id) {
    return (
      <Box>
        <Typography variant="h4">{t("stations:not_found")}</Typography>
        <Button onClick={() => navigate("/stations")}>{t("common:go_back")}</Button>
      </Box>
    );
  }

  if (d.stationLoading) {
    return (
      <Box sx={{ display: "flex", flexDirection: "column", gap: 2 }}>
        <Skeleton variant="text" width={200} height={40} />
        <Skeleton variant="rounded" height={300} />
      </Box>
    );
  }

  if (d.stationError) {
    return (
      <Box sx={{ display: "flex", flexDirection: "column", gap: 2 }}>
        <Alert severity="error">
          {(() => {
            const info = isHttpError(d.stationLoadError);
            const server = serverMessage(d.stationLoadError);
            return (
              <ErrorDetails
                title={server ?? "Failed to load station details"}
                details={{ ...info, message: server ?? "Failed to load station details" }}
              />
            );
          })()}
        </Alert>
      </Box>
    );
  }

  if (!d.station) {
    return (
      <Box>
        <Typography variant="h4">{t("stations:not_found")}</Typography>
        <Button onClick={() => navigate("/stations")}>{t("common:go_back")}</Button>
      </Box>
    );
  }

  const station = d.station;

  return (
    <Box sx={{ display: "flex", flexDirection: "column", gap: 3 }}>
      <StationHeader
        station={station}
        playing={d.playing}
        operation={d.streamOperation}
        onBack={() => navigate("/stations")}
        onToggle={() => {
          if (d.streamOperation) return;
          if (d.playing) {
            d.setConfirmAction("stop");
          } else {
            d.streamPlay.mutate(undefined, {
              onSuccess: d.handleStreamPlaySuccess,
              onError: (err) => d.handleMutationError(err, "start stream"),
            });
          }
        }}
        onRestart={() => d.setConfirmAction("restart")}
        onEdit={() => setEditOpen(true)}
      />

      <Tabs
        value={d.tab}
        onChange={(_, value: StationTab) => d.setTab(value)}
        variant="scrollable"
        scrollButtons="auto"
        allowScrollButtonsMobile
        sx={{ borderBottom: 1, borderColor: "divider", minWidth: 0 }}
      >
        <Tab
          value="library"
          icon={<LibraryMusic />}
          iconPosition="start"
          label={t("stations:detail_tab_library", { count: d.librarySongTotal ?? d.librarySongs?.length ?? 0 })}
        />
        <Tab
          value="queue"
          icon={<PlaylistPlay />}
          iconPosition="start"
          label={t("stations:detail_tab_queue", { count: countSongs(d.queueSections.upcoming) })}
        />
        <Tab value="schedule" icon={<ScheduleIcon />} iconPosition="start" label={t("stations:detail_tab_schedule")} />
        {!isDemo && <Tab value="tts" icon={<RecordVoiceOver />} iconPosition="start" label={t("tts-rules:tab")} />}
        <Tab value="listeners" icon={<Podcasts />} iconPosition="start" label={t("stations:detail_tab_listeners")} />
        <Tab value="settings" icon={<SettingsIcon />} iconPosition="start" label={t("stations:detail_tab_settings")} />
      </Tabs>

      {d.tab === "library" &&
        (d.libraryError ? (
          <Alert severity="error">
            {(() => {
              const info = isHttpError(d.libraryLoadError);
              const server = serverMessage(d.libraryLoadError);
              return (
                <ErrorDetails
                  title={server ?? "Failed to load station library"}
                  details={{ ...info, message: server ?? "Failed to load station library" }}
                />
              );
            })()}
          </Alert>
        ) : (
          <LibraryTab
            librarySongs={d.librarySongs}
            librarySongTotal={d.librarySongTotal}
            libraryPage={d.libraryPage}
            libraryPerPage={d.libraryPerPage}
            onLibraryPageChange={d.setLibraryPage}
            onLibraryPerPageChange={d.setLibraryPerPage}
            libraryLoading={d.libraryLoading}
            onRemove={d.handleRemoveFromStation}
            stationId={station.id}
          />
        ))}

      {d.tab === "queue" && (
        <QueueSection
          stationId={station.id}
          queueSections={d.queueSections}
          streamStatus={d.streamStatus}
          playing={d.playing}
          connected={d.connected}
          elapsed={d.elapsed}
          listeners={d.liveListeners}
          httpSkip={d.httpSkip as { isPending: boolean; mutate: (...args: unknown[]) => void }}
          reorderQueue={
            d.reorderQueue as {
              isPending: boolean;
              mutate: (songIds: string[], options?: { onError?: (err: unknown) => void }) => void;
            }
          }
          removePlaylistFromQueue={
            d.removePlaylistFromQueue as {
              isPending: boolean;
              mutate: (playlistId: string, options?: { onError?: (err: unknown) => void }) => void;
            }
          }
          handleRemoveFromQueue={d.handleRemoveFromQueue}
          handleReAddToQueue={d.handleReAddToQueue}
          setQueueAddOpen={d.setQueueAddOpen}
        />
      )}

      {d.tab === "listeners" && <ListenersTab stationId={station.id} />}

      {d.tab === "settings" && (
        <SettingsTab
          prebufferBytes={station.prebuffer_bytes}
          playedLimit={station.played_limit}
          defaultFadeMs={station.default_fade_ms}
          transitionMode={station.transition_mode}
          autocueFadeMaxMs={station.autocue_fade_max_ms}
          streamUrl={d.streamUrl}
          updateStation={(data) =>
            d.updateStation.mutate(
              { id: station.id, data },
              { onError: (err) => d.handleMutationError(err, "update station") },
            )
          }
          updatePending={d.updateStation.isPending}
        />
      )}

      {d.tab === "tts" && !isDemo && <TtsRulesTab stationId={station.id} playlists={d.playlists || []} />}

      {d.tab === "schedule" && (
        <Card variant="outlined" sx={{ borderRadius: 3 }}>
          <CardContent sx={{ p: { xs: 2, sm: 4 }, "&:last-child": { pb: { xs: 2, sm: 4 } } }}>
            <ScheduleSection
              stationId={station.id}
              playlists={d.playlists || []}
              queueEndEstimate={d.queueEndEstimate}
            />
            <Box sx={{ mt: 4, pt: 4, borderTop: 1, borderColor: "divider" }}>
              <AutoDJSection stationId={station.id} playlists={d.playlists || []} />
            </Box>
          </CardContent>
        </Card>
      )}

      <QueueAddDialog
        open={d.queueAddOpen}
        librarySongs={d.librarySongsAll ?? []}
        isPending={d.addToQueue.isPending}
        onAdd={d.handleAddToQueue}
        onClose={() => d.setQueueAddOpen(false)}
      />

      <StreamConfirmDialog
        action={d.confirmAction}
        isPending={d.streamOperation !== null}
        onConfirm={() => {
          if (d.streamOperation) return;
          if (d.confirmAction === "stop") {
            d.streamStop.mutate(undefined, {
              onSuccess: (status) => {
                d.handleStreamStopSuccess(status);
                d.setConfirmAction(null);
              },
              onError: (err) => d.handleMutationError(err, "stop stream"),
            });
          } else {
            d.streamRestart.mutate(undefined, {
              onSuccess: (status) => {
                d.handleStreamRestartSuccess(status);
                d.setConfirmAction(null);
              },
              onError: (err) => d.handleMutationError(err, "restart stream"),
            });
          }
        }}
        onClose={() => {
          if (!d.streamOperation) d.setConfirmAction(null);
        }}
      />

      <EditStationDialog open={editOpen} station={station} onClose={() => setEditOpen(false)} />
    </Box>
  );
}
