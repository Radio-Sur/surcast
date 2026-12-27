import Box from "@mui/material/Box";
import Typography from "@mui/material/Typography";
import { useTranslation } from "react-i18next";
import { CopyField } from "@/components/copy-field";
import { FORMAT_NAMES } from "@/lib/audio-format";
import { TabCard } from "@/pages/stations/tab-card";
import type { DjStatus } from "@/types/dj";

export function ConnectionCard({ connection }: { connection: DjStatus["connection"] }) {
  const { t } = useTranslation();
  const { host, port, mount, username, formats } = connection;

  return (
    <TabCard title={t("live:connection_title")} hint={t("dj:connection_hint")}>
      <Box sx={{ display: "flex", flexWrap: "wrap", gap: 1.5, mb: 2 }}>
        {/* Without a public address it is the one this page was opened at. */}
        <CopyField label={t("live:host")} value={host ?? window.location.hostname} />
        <CopyField label={t("live:port")} value={String(port)} />
        <CopyField label={t("live:mount")} value={mount} />
        <CopyField label={t("live:username")} value={username} />
      </Box>
      <Typography variant="body2" color="text.secondary">
        {t("dj:formats", { formats: formats.map((format) => FORMAT_NAMES[format]).join(", ") })}
      </Typography>
    </TabCard>
  );
}
