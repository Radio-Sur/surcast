import { useTranslation } from "react-i18next";
import { WebhookList } from "@/components/webhooks/webhook-list";
import { TabCard } from "./tab-card";

export function WebhooksTab({ stationId }: { stationId: string }) {
  const { t } = useTranslation("webhooks");
  return (
    <TabCard title={t("title")}>
      <WebhookList owner={stationId} />
    </TabCard>
  );
}
