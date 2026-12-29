import Campaign from "@mui/icons-material/Campaign";
import FiberManualRecord from "@mui/icons-material/FiberManualRecord";
import LibraryMusic from "@mui/icons-material/LibraryMusic";
import Mic from "@mui/icons-material/Mic";
import PlaylistPlay from "@mui/icons-material/PlaylistPlay";
import Podcasts from "@mui/icons-material/Podcasts";
import RecordVoiceOver from "@mui/icons-material/RecordVoiceOver";
import ScheduleIcon from "@mui/icons-material/Schedule";
import Sell from "@mui/icons-material/Sell";
import SettingsIcon from "@mui/icons-material/Settings";
import SpeakerGroup from "@mui/icons-material/SpeakerGroup";
import Webhook from "@mui/icons-material/Webhook";
import Alert from "@mui/material/Alert";
import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import Card from "@mui/material/Card";
import CardContent from "@mui/material/CardContent";
import Skeleton from "@mui/material/Skeleton";
import Tab from "@mui/material/Tab";
import Tabs from "@mui/material/Tabs";
import Typography from "@mui/material/Typography";
import { type ReactElement, useState } from "react";
import { useTranslation } from "react-i18next";
import { useNavigate, useParams } from "react-router-dom";
import { EditStationDialog } from "@/components/edit-station-dialog";
import { ErrorDetails } from "@/components/error-details";
import { countSongs } from "@/components/queue";
import { HolidaysCard } from "@/components/schedule/holidays-card";
import { ScheduleSection } from "@/components/schedule/schedule-section";
import { usePermissions } from "@/hooks/use-permissions";
import { type StationTab, useStationDetail } from "@/hooks/use-station-detail";
import { isHttpError, serverMessage } from "@/lib/is-http-error";
import type { StationPermission } from "@/types/accounts";
import { AutoDJSection } from "./auto-dj-section";
import { CampaignsTab } from "./campaigns-tab";
import { EmergencyCard } from "./emergency-card";
import { JingleDeckCard } from "./jingle-deck-card";
import { JinglesTab } from "./jingles-tab";
import { LibraryTab } from "./library-tab";
import { ListenersTab } from "./listeners-tab";
import { LiveTab } from "./live-tab";
import { LoudnessCard } from "./loudness-card";
import { MasterMeCard } from "./master-me-card";
import { MountsTab } from "./mounts-tab";
import { QueueAddDialog } from "./queue-add-dialog";
import { QueueSection } from "./queue-section";
import { RecordingsTab } from "./recordings-tab";
import { SettingsTab } from "./settings-tab";
import { StationHeader } from "./station-header";
import { StereoToolCard } from "./stereo-tool-card";
import { StreamConfirmDialog } from "./stream-confirm-dialog";
import { TtsRulesTab } from "./tts-rules-tab";
import { WebhooksTab } from "./webhooks-tab";

export function StationDetailPage() {
  const { t } = useTranslation();
  const { id } = useParams<{ id: string }>();
  const navigate = useNavigate();
  const [editOpen, setEditOpen] = useState(false);

  const { can, isDemo } = usePermissions();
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
  const allowed = (permission: StationPermission) => can(permission, station.id);
  // Demo accounts may not generate speech.
  const canUseTts = allowed("station.programming") && !isDemo;

  const tabs: { value: StationTab; icon: ReactElement; label: string; visible: boolean }[] = [
    {
      value: "library",
      icon: <LibraryMusic />,
      label: t("stations:detail_tab_library", { count: d.librarySongTotal ?? d.librarySongs?.length ?? 0 }),
      visible: true,
    },
    {
      value: "queue",
      icon: <PlaylistPlay />,
      label: t("stations:detail_tab_queue", { count: countSongs(d.queueSections.upcoming) }),
      visible: true,
    },
    {
      value: "schedule",
      icon: <ScheduleIcon />,
      label: t("stations:detail_tab_schedule"),
      visible: allowed("station.programming"),
    },
    { value: "tts", icon: <RecordVoiceOver />, label: t("tts-rules:tab"), visible: canUseTts },
    {
      value: "jingles",
      icon: <Campaign />,
      label: t("jingles:title"),
      visible: allowed("station.programming") && !isDemo,
    },
    {
      value: "ads",
      icon: <Sell />,
      label: t("campaigns:tab"),
      visible: (allowed("station.programming") || allowed("station.reports")) && !isDemo,
    },
    { value: "live", icon: <Mic />, label: t("live:tab"), visible: allowed("station.streamers") },
    {
      value: "recordings",
      icon: <FiberManualRecord />,
      label: t("live:recordings_tab"),
      visible: allowed("station.recordings"),
    },
    {
      value: "listeners",
      icon: <Podcasts />,
      label: t("stations:detail_tab_listeners"),
      visible: allowed("station.reports"),
    },
    // Anyone who sees the station may see its addresses.
    { value: "mounts", icon: <SpeakerGroup />, label: t("mounts:tab"), visible: true },
    {
      value: "webhooks",
      icon: <Webhook />,
      label: t("webhooks:title"),
      visible: allowed("station.webhooks") && !isDemo,
    },
    {
      value: "settings",
      icon: <SettingsIcon />,
      label: t("stations:detail_tab_settings"),
      visible: allowed("station.settings"),
    },
  ];
  const visibleTabs = tabs.filter((tab) => tab.visible);
  // Permissions can change while the page is open.
  const tab = visibleTabs.some(({ value }) => value === d.tab) ? d.tab : "library";

  return (
    <Box sx={{ display: "flex", flexDirection: "column", gap: 3 }}>
      <StationHeader
        station={station}
        playing={d.playing}
        live={d.live}
        elapsed={d.elapsed}
        recovering={d.recovering}
        emergency={d.emergency}
        operation={d.streamOperation}
        onBack={() => navigate("/stations")}
        onToggle={() => {
          if (d.streamOperation) return;
          if (d.playing || d.recovering || d.emergency) {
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
        value={tab}
        onChange={(_, value: StationTab) => d.setTab(value)}
        variant="scrollable"
        scrollButtons="auto"
        allowScrollButtonsMobile
        sx={{ borderBottom: 1, borderColor: "divider", minWidth: 0 }}
      >
        {visibleTabs.map(({ value, icon, label }) => (
          <Tab key={value} value={value} icon={icon} iconPosition="start" label={label} />
        ))}
      </Tabs>

      {tab === "library" &&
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
            readOnly={!allowed("station.programming")}
            canBrowseLibrary={can("library.view")}
          />
        ))}

      {tab === "queue" && allowed("station.queue") && !isDemo && (
        <JingleDeckCard
          stationId={station.id}
          live={d.live !== null}
          // A started station does not play while its queue is empty.
          started={station.is_started || d.playing || d.live !== null}
        />
      )}

      {tab === "queue" && (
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
          readOnly={!allowed("station.queue")}
          onDisconnectLive={allowed("station.streamers") ? () => d.setConfirmAction("disconnect") : undefined}
        />
      )}

      {tab === "live" && <LiveTab stationId={station.id} live={d.live} />}

      {tab === "recordings" && <RecordingsTab stationId={station.id} />}

      {tab === "mounts" && <MountsTab stationId={station.id} readOnly={!allowed("station.mounts")} />}

      {tab === "listeners" && <ListenersTab stationId={station.id} />}

      {tab === "settings" && (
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

      {tab === "settings" && !isDemo && (
        <>
          <LoudnessCard station={station} />
          <MasterMeCard station={station} />
          <StereoToolCard stationId={station.id} />
          <EmergencyCard stationId={station.id} playlists={d.playlists || []} />
        </>
      )}

      {tab === "jingles" && <JinglesTab stationId={station.id} playlists={d.playlists || []} />}

      {tab === "ads" && (
        <CampaignsTab
          stationId={station.id}
          canEdit={allowed("station.programming")}
          canReport={allowed("station.reports")}
        />
      )}

      {tab === "webhooks" && <WebhooksTab stationId={station.id} />}

      {tab === "tts" && <TtsRulesTab stationId={station.id} playlists={d.playlists || []} />}

      {tab === "schedule" && (
        <>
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
          {!isDemo && <HolidaysCard stationId={station.id} />}
        </>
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
        djName={d.live?.streamer_name ?? null}
        isPending={d.streamOperation !== null || d.disconnectLive.isPending}
        onConfirm={() => {
          if (d.streamOperation) return;
          if (d.confirmAction === "disconnect") {
            d.disconnectLive.mutate(undefined, {
              onError: (err) => d.handleMutationError(err, "disconnect the DJ"),
              // Also when the DJ left by themselves in the meantime.
              onSettled: () => d.setConfirmAction(null),
            });
          } else if (d.confirmAction === "stop") {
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
          if (!d.streamOperation && !d.disconnectLive.isPending) d.setConfirmAction(null);
        }}
      />

      <EditStationDialog open={editOpen} station={station} onClose={() => setEditOpen(false)} />
    </Box>
  );
}
