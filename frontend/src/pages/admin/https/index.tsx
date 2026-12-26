import { useTranslation } from "react-i18next";
import { PageHeader } from "@/components/page-header";

export function AdminHttpsPage() {
  const { t } = useTranslation("https");
  return <PageHeader title={t("title")} />;
}
