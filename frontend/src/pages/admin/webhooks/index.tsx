import Box from "@mui/material/Box";
import { useTranslation } from "react-i18next";
import { PageHeader } from "@/components/page-header";
import { WebhookList } from "@/components/webhooks/webhook-list";

export function AdminWebhooksPage() {
  const { t } = useTranslation("webhooks");
  return (
    <Box sx={{ display: "flex", flexDirection: "column", gap: 3 }}>
      <PageHeader title={t("title")} />
      <WebhookList owner={null} />
    </Box>
  );
}
