import Alert from "@mui/material/Alert";
import Skeleton from "@mui/material/Skeleton";
import Typography from "@mui/material/Typography";
import { useTranslation } from "react-i18next";
import { JingleDeck } from "@/components/jingle-deck";
import { serverMessage } from "@/lib/is-http-error";
import { reportHttpError } from "@/lib/report-error";
import { TabCard } from "@/pages/stations/tab-card";
import { useSnackbar } from "@/providers/snackbar-provider";
import { useDjJingles, usePlayDjJingle, useStopDjJingle } from "./hooks";

function Deck() {
  const { showError } = useSnackbar();
  const { data: sets, isError, error } = useDjJingles();
  const play = usePlayDjJingle();
  const stop = useStopDjJingle();

  if (!sets) {
    return isError ? (
      <Alert severity="error">{serverMessage(error)}</Alert>
    ) : (
      <Skeleton variant="rounded" height={120} />
    );
  }

  return (
    <JingleDeck
      sets={sets}
      onPlay={(jingleId) =>
        play.mutateAsync(jingleId, {
          onError: (err) => reportHttpError(showError, err, "Failed to play the jingle"),
        })
      }
      onStop={() =>
        stop.mutateAsync(undefined, {
          onError: (err) => reportHttpError(showError, err, "Failed to stop the jingle"),
        })
      }
    />
  );
}

/** Buttons for jingles, which work only while this DJ is on air. */
export function JinglesCard({ onAir }: { onAir: boolean }) {
  const { t } = useTranslation();
  return (
    <TabCard title={t("dj:jingles_title")}>
      {onAir ? (
        <Deck />
      ) : (
        <Typography variant="body2" color="text.secondary">
          {t("dj:jingles_off_air")}
        </Typography>
      )}
    </TabCard>
  );
}
