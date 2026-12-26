import { useTranslation } from "react-i18next";
import { PageHeader } from "@/components/page-header";

export function AdminStereoToolPage() {
  const { t } = useTranslation("stereo-tool");
  return <PageHeader title={t("title")} />;
}
