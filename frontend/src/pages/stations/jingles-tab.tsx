import Add from "@mui/icons-material/Add";
import Campaign from "@mui/icons-material/Campaign";
import Alert from "@mui/material/Alert";
import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import Skeleton from "@mui/material/Skeleton";
import Typography from "@mui/material/Typography";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { useJingleSets } from "@/hooks/use-jingles";
import { serverMessage } from "@/lib/is-http-error";
import type { Playlist } from "@/types";
import { JingleRules } from "./jingle-rules";
import { JingleSetCard } from "./jingle-set-card";
import { JingleSetDialog } from "./jingle-set-dialog";
import { TabCard } from "./tab-card";

export function JinglesTab({ stationId, playlists }: { stationId: string; playlists: Playlist[] }) {
  const { t } = useTranslation("jingles");
  const { data: sets, error } = useJingleSets(stationId);
  const [adding, setAdding] = useState(false);
  /** `undefined` until one is opened or closed by hand. */
  const [openId, setOpenId] = useState<string | null>();
  /** Only one jingle is heard at a time. */
  const [playingId, setPlayingId] = useState<string | null>(null);

  const isOpen = (id: string) => (openId === undefined ? sets?.length === 1 : openId === id);
  const addButton = (
    <Button size="small" variant="contained" startIcon={<Add />} onClick={() => setAdding(true)}>
      {t("set_add")}
    </Button>
  );

  return (
    <Box sx={{ display: "flex", flexDirection: "column", gap: 3 }}>
      <TabCard title={t("sets_title")} hint={t("sets_hint")} action={addButton}>
        {!sets ? (
          error ? (
            <Alert severity="error">{serverMessage(error)}</Alert>
          ) : (
            <Skeleton variant="rounded" height={120} />
          )
        ) : sets.length === 0 ? (
          <Box sx={{ py: 6, textAlign: "center", color: "text.secondary" }}>
            <Campaign sx={{ fontSize: 48, mb: 1, opacity: 0.3 }} />
            <Typography>{t("sets_empty")}</Typography>
            <Typography variant="body2" sx={{ maxWidth: 520, mx: "auto" }}>
              {t("sets_empty_hint")}
            </Typography>
          </Box>
        ) : (
          <Box
            component="ul"
            sx={{ display: "flex", flexDirection: "column", gap: 1.5, m: 0, p: 0, listStyle: "none" }}
          >
            {sets.map((set) => (
              <JingleSetCard
                key={set.id}
                set={set}
                sets={sets}
                open={isOpen(set.id)}
                onToggle={() => setOpenId(isOpen(set.id) ? null : set.id)}
                playingId={playingId}
                onPlay={setPlayingId}
              />
            ))}
          </Box>
        )}
      </TabCard>

      {sets && <JingleRules stationId={stationId} playlists={playlists} sets={sets} />}

      {adding && (
        <JingleSetDialog
          stationId={stationId}
          set={null}
          onSaved={(set) => {
            setAdding(false);
            setOpenId(set.id);
          }}
          onClose={() => setAdding(false)}
        />
      )}
    </Box>
  );
}
