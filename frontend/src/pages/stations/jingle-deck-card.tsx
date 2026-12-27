import ExpandLess from "@mui/icons-material/ExpandLess";
import ExpandMore from "@mui/icons-material/ExpandMore";
import Alert from "@mui/material/Alert";
import Box from "@mui/material/Box";
import ButtonBase from "@mui/material/ButtonBase";
import Card from "@mui/material/Card";
import Skeleton from "@mui/material/Skeleton";
import Typography from "@mui/material/Typography";
import { useId, useState } from "react";
import { useTranslation } from "react-i18next";
import { JingleDeck } from "@/components/jingle-deck";
import { useJingleSets, usePlayJingle, useStopJingle } from "@/hooks/use-jingles";
import { serverMessage } from "@/lib/is-http-error";
import { reportHttpError } from "@/lib/report-error";
import { validityState } from "@/lib/validity";
import { useSnackbar } from "@/providers/snackbar-provider";

/** The jingle deck of a station, closed until it is needed: a DJ is on air, or somebody opens it. */
export function JingleDeckCard({ stationId, live, started }: { stationId: string; live: boolean; started: boolean }) {
  const { t } = useTranslation("jingles");
  const contentId = useId();
  /** `null` until it is opened or closed by hand. */
  const [chosen, setChosen] = useState<boolean | null>(null);
  const open = chosen ?? live;

  return (
    <Card variant="outlined" sx={{ borderRadius: 3 }}>
      <ButtonBase
        onClick={() => setChosen(!open)}
        aria-expanded={open}
        aria-controls={open ? contentId : undefined}
        sx={{ width: "100%", justifyContent: "flex-start", gap: 1, px: { xs: 1.5, sm: 4 }, py: 2 }}
      >
        {open ? <ExpandLess fontSize="small" /> : <ExpandMore fontSize="small" />}
        <Typography variant="h6" component="span">
          {t("deck_title")}
        </Typography>
      </ButtonBase>
      {open && (
        <Box id={contentId} sx={{ px: { xs: 1.5, sm: 4 }, pb: { xs: 1.5, sm: 4 } }}>
          <Deck stationId={stationId} started={started} />
        </Box>
      )}
    </Card>
  );
}

function Deck({ stationId, started }: { stationId: string; started: boolean }) {
  const { t } = useTranslation("jingles");
  const { showError } = useSnackbar();
  const { data: sets, error } = useJingleSets(stationId);
  const playJingle = usePlayJingle(stationId);
  const stopJingle = useStopJingle(stationId);

  const reported = (request: Promise<unknown>, title: string) =>
    request.catch((err: unknown) => {
      reportHttpError(showError, err, title);
      throw err;
    });

  if (!sets && error) return <Alert severity="error">{serverMessage(error)}</Alert>;
  if (!sets) return <Skeleton variant="rounded" height={120} />;

  // The server refuses the others.
  const playable = sets
    .map(({ id, name, jingles }) => ({
      id,
      name,
      jingles: jingles.filter((jingle) => jingle.enabled && validityState(jingle) === "valid"),
    }))
    .filter((set) => set.jingles.length > 0);

  return (
    <>
      {!started && playable.length > 0 && (
        <Alert severity="info" sx={{ mb: 2 }}>
          {t("deck_stopped")}
        </Alert>
      )}
      <JingleDeck
        sets={playable}
        onPlay={(id) => reported(playJingle.mutateAsync(id), "Failed to play the jingle")}
        onStop={() => reported(stopJingle.mutateAsync(), "Failed to stop the jingle")}
        disabled={!started}
      />
    </>
  );
}
