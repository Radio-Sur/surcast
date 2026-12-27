import Add from "@mui/icons-material/Add";
import Sell from "@mui/icons-material/Sell";
import Alert from "@mui/material/Alert";
import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import Skeleton from "@mui/material/Skeleton";
import Typography from "@mui/material/Typography";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { useAdBreaks, useCampaigns } from "@/hooks/use-campaigns";
import { serverMessage } from "@/lib/is-http-error";
import { AdBreaks } from "./ad-breaks";
import { CampaignCard } from "./campaign-card";
import { CampaignDialog } from "./campaign-dialog";
import { CampaignReports } from "./campaign-report";
import { TabCard } from "./tab-card";

function Campaigns({ stationId }: { stationId: string }) {
  const { t } = useTranslation("campaigns");
  const { data: campaigns, error } = useCampaigns(stationId);
  const { data: breaks } = useAdBreaks(stationId);
  const [adding, setAdding] = useState(false);
  /** `undefined` until one is opened or closed by hand. */
  const [openId, setOpenId] = useState<string | null>();
  /** Only one spot is heard at a time. */
  const [playingId, setPlayingId] = useState<string | null>(null);

  const isOpen = (id: string) => (openId === undefined ? campaigns?.length === 1 : openId === id);
  const silent = !!campaigns?.length && breaks !== undefined && !breaks.some((adBreak) => adBreak.enabled);

  return (
    <TabCard
      title={t("campaigns_title")}
      hint={t("campaigns_hint")}
      action={
        <Button size="small" variant="contained" startIcon={<Add />} onClick={() => setAdding(true)}>
          {t("campaign_add")}
        </Button>
      }
    >
      {silent && (
        <Alert severity="warning" sx={{ mb: 2 }}>
          {t("breaks_missing")}
        </Alert>
      )}
      {!campaigns ? (
        error ? (
          <Alert severity="error">{serverMessage(error)}</Alert>
        ) : (
          <Skeleton variant="rounded" height={120} />
        )
      ) : campaigns.length === 0 ? (
        <Box sx={{ py: 6, textAlign: "center", color: "text.secondary" }}>
          <Sell sx={{ fontSize: 48, mb: 1, opacity: 0.3 }} />
          <Typography>{t("campaigns_empty")}</Typography>
          <Typography variant="body2" sx={{ maxWidth: 520, mx: "auto" }}>
            {t("campaigns_empty_hint")}
          </Typography>
        </Box>
      ) : (
        <Box component="ul" sx={{ display: "flex", flexDirection: "column", gap: 1.5, m: 0, p: 0, listStyle: "none" }}>
          {campaigns.map((campaign) => (
            <CampaignCard
              key={campaign.id}
              campaign={campaign}
              open={isOpen(campaign.id)}
              onToggle={() => setOpenId(isOpen(campaign.id) ? null : campaign.id)}
              playingId={playingId}
              onPlay={setPlayingId}
            />
          ))}
        </Box>
      )}

      {adding && (
        <CampaignDialog
          stationId={stationId}
          campaign={null}
          onSaved={(campaign) => {
            setAdding(false);
            setOpenId(campaign.id);
          }}
          onClose={() => setAdding(false)}
        />
      )}
    </TabCard>
  );
}

/** Advertising of a station: campaigns with their spots, ad breaks and the report. */
export function CampaignsTab({
  stationId,
  canEdit,
  canReport,
}: {
  stationId: string;
  canEdit: boolean;
  canReport: boolean;
}) {
  return (
    <Box sx={{ display: "flex", flexDirection: "column", gap: 3 }}>
      {canEdit && (
        <>
          <Campaigns stationId={stationId} />
          <AdBreaks stationId={stationId} />
        </>
      )}
      {canReport && <CampaignReports stationId={stationId} />}
    </Box>
  );
}
