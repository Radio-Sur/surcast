import Box from "@mui/material/Box";
import Skeleton from "@mui/material/Skeleton";
import { useTranslation } from "react-i18next";
import { Navigate } from "react-router-dom";
import { PageHeader } from "@/components/page-header";
import { useAuth } from "@/hooks/use-auth";
import { usePermissions } from "@/hooks/use-permissions";
import { useWebSettings } from "@/hooks/use-web-settings";
import { LoadError } from "@/pages/admin/tts/load-error";
import { AddressSection } from "./address-section";
import { CertificateSection } from "./certificate-section";
import { HttpsSection } from "./https-section";

export function AdminHttpsPage() {
  const { t } = useTranslation("https");
  const { user } = useAuth();
  const { can } = usePermissions();

  if (!user) return null;
  if (!can("system.settings")) return <Navigate to="/" replace />;

  return (
    <Box sx={{ display: "flex", flexDirection: "column", gap: 3, maxWidth: 900 }}>
      <PageHeader title={t("title")} subtitle={t("subtitle")} />
      <Sections />
    </Box>
  );
}

function Sections() {
  const { data, error, refetch } = useWebSettings();
  if (!data) {
    return error ? <LoadError error={error} onRetry={refetch} /> : <Skeleton variant="rounded" height={400} />;
  }
  return (
    <>
      <AddressSection settings={data} />
      <HttpsSection settings={data} />
      <CertificateSection settings={data} />
    </>
  );
}
