import { useTranslation } from "react-i18next";
import { PageHeader } from "@/components/page-header";

export function AdminBackupsPage() {
  const { t } = useTranslation("backups");
  return <PageHeader title={t("title")} />;
}
